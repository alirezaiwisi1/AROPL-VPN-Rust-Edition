//! The engine: what turns an account into working tunnels.
//!
//! It holds the pieces the original's service and controller hold — the
//! account store and manager, the Guardian endpoint, the transport choice —
//! and answers the one question the interface asks: open a tunnel to
//! `host:port`, or say why not.
//!
//! The order is the original's. A stored account is picked by the manager;
//! its refresh token is exchanged for an access token when the one on disk is
//! near expiry; Guardian answers with a ProxyPass and its quota; a session is
//! opened over the chosen transport, and strikes against it move to the next
//! transport before the next server.

use crate::guardian::{self, ProxyPass, Quota};
use crate::h1tunnel::H1Session;
use crate::h2tunnel::H2Session;
use crate::{fxa, Error};
use aropl_core::accounts::{Account, Policy, Store, Usage};
use aropl_core::accounts_manager::{self, Manager};
use aropl_core::config::Config;
use aropl_core::transport::{self, TransportState};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

/// How long a control-plane call may take.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(25);
/// A pass is renewed this many seconds before it expires.
const PASS_RENEW_SKEW: i64 = 60;
/// An access token is renewed this many seconds before it expires.
const TOKEN_RENEW_SKEW: i64 = 300;
/// How long opening one tunnel may take.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

/// A session open over one transport.
enum Session {
    H2(H2Session),
    H1(H1Session),
}

impl Session {
    fn alive(&self) -> bool {
        match self {
            Session::H2(session) => session.alive(),
            // An HTTP/1.1 tunnel is its own connection: it lives exactly as
            // long as the tunnel does, so a session that still exists is one
            // that can be asked for another.
            Session::H1(_) => true,
        }
    }

    fn open(&mut self, target: &str) -> Result<Tunnel, Error> {
        match self {
            Session::H2(session) => session.open(target, OPEN_TIMEOUT).map(Tunnel::H2),
            Session::H1(session) => session.open(target).map(Tunnel::H1),
        }
    }
}

/// An open tunnel.
pub enum Tunnel {
    H2(crate::h2tunnel::Tunnel),
    H1(crate::h1tunnel::H1Tunnel),
}

impl Tunnel {
    /// Split into a reader and a writer, for the SOCKS5 listener's pump.
    pub fn split(self) -> crate::socks5::Halves {
        match self {
            // The HTTP/2 tunnel is channels in front of a task, so its two
            // ends are already independent.
            Tunnel::H2(t) => {
                let (reader, writer) = t.split();
                crate::socks5::Halves { reader, writer }
            }
            Tunnel::H1(t) => {
                let (reader, writer) = t.split();
                crate::socks5::Halves { reader, writer }
            }
        }
    }
}

impl std::io::Read for Tunnel {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Tunnel::H2(t) => t.read(buf),
            Tunnel::H1(t) => t.read(buf),
        }
    }
}

impl std::io::Write for Tunnel {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Tunnel::H2(t) => t.write(buf),
            Tunnel::H1(t) => t.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Tunnel::H2(t) => t.flush(),
            Tunnel::H1(t) => t.flush(),
        }
    }
}

/// What a connected engine knows: the server it is on, the pass it holds, and
/// the account behind it.
#[derive(Clone, Debug)]
pub struct Connected {
    /// `host:port` of the proxy the tunnels go to.
    pub server: String,
    /// The pass's identity, which is the account's uid.
    pub uid: String,
    /// When the pass expires, in Unix seconds.
    pub expires_at: i64,
    /// The transport carrying the tunnels.
    pub transport: String,
    /// The account supplying the pass.
    pub account: String,
}

/// The engine's mutable half, behind one lock: a tunnel request and a pass
/// renewal must not race each other.
struct Inner {
    session: Option<Session>,
    connected: Option<Connected>,
    transports: TransportState,
    /// The account whose pass is in use.
    account: Option<Account>,
    pass: Option<ProxyPass>,
}

/// Accounts, Guardian and the tunnels, as one thing the interface can drive.
pub struct Engine {
    endpoint: String,
    /// The chosen location's proxies, `host:port`, first tried first
    /// (`set_servers`); a failed one moves to the back.
    servers: Mutex<Vec<String>>,
    store: Store,
    manager: Mutex<Manager>,
    inner: Mutex<Inner>,
    state_path: std::path::PathBuf,
}

impl Engine {
    /// An engine over `cfg`, with its account store in `data_dir`.
    pub fn new(cfg: &Config, data_dir: &Path) -> Result<Engine, String> {
        let store = Store::open(data_dir).map_err(|e| format!("opening the account store: {e}"))?;
        let order: Vec<String> = cfg.accounts.order.iter().map(|a| a.id.clone()).collect();
        let policy = Policy {
            switch_threshold_percent: cfg.accounts.switch_threshold_percent,
        };
        let state_path = data_dir.join("accounts-state.json");
        let manager = Manager::new(store_open(data_dir)?, &order, policy, &state_path)?;
        Ok(Engine {
            endpoint: cfg.network.guardian_endpoint.clone(),
            servers: Mutex::new(Vec::new()),
            store,
            manager: Mutex::new(manager),
            inner: Mutex::new(Inner {
                session: None,
                connected: None,
                transports: TransportState::new(&transport::transport_order(&cfg.proxy.transport)),
                account: None,
                pass: None,
            }),
            state_path,
        })
    }

    /// The proxies of the chosen location, from Mozilla's server list. The
    /// open session, if any, is closed so the next tunnel uses them.
    pub fn set_servers(&self, servers: Vec<String>) {
        if let Ok(mut s) = self.servers.lock() {
            *s = servers;
        }
        self.stop();
    }

    /// The connected server and pass, if a session is open.
    pub fn connected(&self) -> Option<Connected> {
        self.inner.lock().ok().and_then(|i| i.connected.clone())
    }

    /// The transport in use, or the one that would be tried first.
    pub fn transport(&self) -> String {
        self.inner
            .lock()
            .map(|i| i.transports.current().to_string())
            .unwrap_or_default()
    }

    /// Add a signed-in account and make it the one to use.
    pub fn add_account(
        &self,
        email: &str,
        tokens: &aropl_core::accounts::SavedTokens,
    ) -> Result<Account, String> {
        let now = now_secs();
        let (account, _created) = self
            .store
            .add(email, tokens, now)
            .map_err(|e| format!("storing the account: {e}"))?;
        let mut manager = self.manager.lock().map_err(|_| "the manager is poisoned")?;
        // The new account joins the order and becomes active: a sign-in is a
        // request to use it.
        let mut order: Vec<String> = manager.accounts().into_iter().map(|a| a.id).collect();
        if !order.contains(&account.id) {
            order.push(account.id.clone());
        }
        manager.reload(&order)?;
        manager.activate(&account.id)?;
        Ok(account)
    }

    /// Open a session for the active account, if none is open or the open one
    /// has died.
    fn ensure_session(&self) -> Result<(), Error> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| Error::Network("the engine is poisoned".into()))?;
        if inner.session.as_ref().is_some_and(Session::alive) {
            return Ok(());
        }
        // A dead session is not reused; its account and pass are kept, since
        // a pass outlives the session that failed.
        inner.session = None;
        inner.connected = None;

        let (account, pass) = self.pass_for(&mut inner)?;
        let server = self
            .servers
            .lock()
            .ok()
            .and_then(|s| s.first().cloned())
            .ok_or_else(|| Error::Network("no proxy server for the chosen location yet (the server list is not loaded)".into()))?;
        let transport = inner.transports.current().to_string();
        let session = match dial(&transport, &server, &pass) {
            Ok(session) => session,
            Err(e) => {
                // The next attempt tries the location's next server.
                if let Ok(mut s) = self.servers.lock() {
                    if s.len() > 1 {
                        s.rotate_left(1);
                    }
                }
                return Err(e);
            }
        };
        inner.connected = Some(Connected {
            server,
            uid: pass.uid.clone(),
            expires_at: pass.expires_at,
            transport: transport.clone(),
            account: account.id.clone(),
        });
        inner.account = Some(account);
        inner.pass = Some(pass);
        inner.session = Some(session);
        inner.transports.worked();
        Ok(())
    }

    /// The account's pass, renewed when it is near expiry.
    ///
    /// A refresh token that no longer works takes the account out of rotation
    /// until the user signs in again — the one failure the program cannot
    /// repair by itself.
    fn pass_for(&self, inner: &mut Inner) -> Result<(Account, ProxyPass), Error> {
        if let (Some(account), Some(pass)) = (&inner.account, &inner.pass) {
            if !pass.expired(PASS_RENEW_SKEW) {
                return Ok((account.clone(), pass.clone()));
            }
        }
        let account = {
            let manager = self
                .manager
                .lock()
                .map_err(|_| Error::Network("the manager is poisoned".into()))?;
            manager
                .candidate(&[])
                .map_err(|e| Error::Network(e.to_string()))?
        };
        let tokens = self
            .store
            .credentials(&account.id)
            .map_err(|e| Error::Network(format!("reading the account's credentials: {e}")))?;
        let access = self.access_token(&account, &tokens)?;
        let pass = guardian::proxy_pass(&self.endpoint, &access)?;
        if let Some(quota) = &pass.quota {
            self.note_quota(&account, quota);
        }
        Ok((account, pass))
    }

    /// An access token for `account`, renewed by the refresh token when the
    /// stored one is empty or near expiry.
    fn access_token(
        &self,
        account: &Account,
        tokens: &aropl_core::accounts::SavedTokens,
    ) -> Result<String, Error> {
        let fresh = !tokens.access_token.is_empty()
            && now_secs() < tokens.obtained_at + tokens.expires_in - TOKEN_RENEW_SKEW;
        if fresh {
            return Ok(tokens.access_token.clone());
        }
        let renewed = match fxa::refresh(&tokens.refresh_token) {
            Ok(renewed) => renewed,
            Err(Error::ReauthRequired) => {
                self.note_reauth(account);
                return Err(Error::ReauthRequired);
            }
            Err(e) => return Err(e),
        };
        let saved = aropl_core::accounts::SavedTokens {
            access_token: renewed.access_token.clone(),
            refresh_token: renewed.refresh_token.clone(),
            scope: renewed.scope.clone(),
            obtained_at: if renewed.obtained_at > 0 {
                renewed.obtained_at
            } else {
                now_secs()
            },
            expires_in: renewed.expires_in,
        };
        // A failed write costs the next start a renewal, not this session.
        let _ = self.store.save_credentials(&account.id, &saved);
        Ok(renewed.access_token)
    }

    /// Record what Guardian said about the account's quota.
    fn note_quota(&self, account: &Account, quota: &Quota) {
        let Ok(mut manager) = self.manager.lock() else {
            return;
        };
        let usage = match quota {
            Quota::Unlimited => Usage {
                unlimited: true,
                ..Usage::default()
            },
            Quota::Limited {
                limit,
                remaining,
                reset,
            } => Usage {
                limit_bytes: *limit,
                remaining_bytes: *remaining,
                reset_at: *reset,
                ..Usage::default()
            },
        };
        let _ = manager.observe_usage(&account.id, usage);
    }

    /// Take the account out of rotation until it is signed in again.
    fn note_reauth(&self, account: &Account) {
        if let Ok(mut manager) = self.manager.lock() {
            let _ = manager.mark_reauth_required(
                &account.id,
                aropl_core::accounts::Why {
                    code: accounts_manager::REASON_SIGN_IN_REQUIRED.into(),
                    text: "the sign-in expired; sign in again".into(),
                    detail: String::new(),
                },
            );
        }
    }

    /// Open one tunnel to `host:port`.
    pub fn open(&self, target: &str) -> Result<Tunnel, Error> {
        self.ensure_session()?;
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| Error::Network("the engine is poisoned".into()))?;
        let Some(session) = inner.session.as_mut() else {
            return Err(Error::Network("no session".into()));
        };
        let result = session.open(target);
        match &result {
            Ok(_) => inner.transports.worked(),
            Err(Error::Http { status, .. }) if *status == 401 || *status == 403 => {
                // The pass or the account, not the path: a strike against the
                // transport would move to one that would refuse it the same
                // way.
            }
            Err(e) => {
                // A failure on the path counts against the transport first.
                inner.transports.strike(&e.to_string());
                inner.session = None;
                inner.connected = None;
            }
        }
        result
    }

    /// The account the manager would use now.
    pub fn active_account(&self) -> Option<Account> {
        self.manager
            .lock()
            .ok()
            .and_then(|m| m.active().cloned().or_else(|| m.candidate(&[]).ok()))
    }

    /// Every account the manager knows, with its status and usage.
    pub fn accounts(&self) -> Vec<Account> {
        self.manager.lock().map(|m| m.accounts()).unwrap_or_default()
    }

    /// Use `id` from now on; the open session closes.
    pub fn activate(&self, id: &str) -> Result<(), String> {
        self.manager.lock().map_err(|_| "the manager is poisoned".to_string())?.activate(id)?;
        if let Ok(mut inner) = self.inner.lock() {
            inner.account = None;
            inner.pass = None;
        }
        self.stop();
        Ok(())
    }

    /// Close the session, leaving the accounts as they are.
    pub fn stop(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.session = None;
            inner.connected = None;
        }
    }

    /// Where the account store lives.
    pub fn state_path(&self) -> &Path {
        &self.state_path
    }
}

/// A fresh store inside `data_dir`, since the manager owns the one it is
/// given and the engine needs its own handle for credentials.
fn store_open(data_dir: &Path) -> Result<Store, String> {
    Store::open(data_dir).map_err(|e| format!("opening the account store: {e}"))
}

/// Open a session over `transport` to `server` with `pass`.
fn dial(transport: &str, server: &str, pass: &ProxyPass) -> Result<Session, Error> {
    let (host, port) = match server.rsplit_once(':') {
        Some((host, port)) => (
            host.trim_matches(['[', ']']),
            port.parse::<u16>().unwrap_or(443),
        ),
        None => (server, 443),
    };
    match transport {
        transport::TRANSPORT_H1 => Ok(Session::H1(H1Session::new(
            host,
            port,
            &pass.token,
            CONTROL_TIMEOUT,
        ))),
        // HTTP/3 is not written yet: the honest answer is HTTP/2, which the
        // same path carries, rather than a session that cannot exist.
        _ => {
            let io = crate::tunnel_io(host, port)?;
            let session = H2Session::over(Box::new(io), server, &pass.token, None)?;
            Ok(Session::H2(session))
        }
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::default()
    }

    fn account_ref(id: &str) -> aropl_core::config::AccountRef {
        aropl_core::config::AccountRef {
            id: id.to_string(),
            enabled: true,
        }
    }

    /// An engine over an empty store has no account, and says so rather than
    /// opening a session with nothing to authorise it.
    #[test]
    fn an_engine_with_no_account_refuses_to_connect() {
        let dir = test_dir();
        let engine = Engine::new(&config(), &dir).unwrap();
        let err = engine.open("example.com:443").err().unwrap();
        assert!(
            err.to_string().contains("no enabled accounts"),
            "{err}"
        );
        assert!(engine.connected().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stored account is what the engine picks up, and its credentials are
    /// read from the store rather than held in memory only.
    #[test]
    fn a_stored_account_is_found() {
        let dir = test_dir();
        let mut cfg = config();
        let store = Store::open(&dir).unwrap();
        let (account, _) = store
            .add(
                "a@example.com",
                &aropl_core::accounts::SavedTokens {
                    access_token: "a".into(),
                    refresh_token: "r".into(),
                    obtained_at: now_secs(),
                    expires_in: 3600,
                    ..Default::default()
                },
                10,
            )
            .unwrap();
        cfg.accounts.order = vec![account_ref(&account.id)];
        let engine = Engine::new(&cfg, &dir).unwrap();
        // The candidate exists, so the failure is Guardian's, not "no
        // account": this machine has no network for a real pass.
        let err = engine.open("example.com:443").err().unwrap();
        assert!(!err.to_string().contains("no enabled accounts"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_dir() -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aropl-engine-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
