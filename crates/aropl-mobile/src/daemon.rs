//! The daemon the app starts: its settings, accounts, the engine, the
//! connect logic and the VPN's SOCKS5 way in. The original's
//! `internal/service` Daemon, reduced to what Phase 1 ports.
//!
//! "Connected" is the core's one rule (`confirmed`): set only after a real
//! request went through Mozilla's proxy and came back, never before.

use crate::util::{self, now};
use aropl_core::accounts::{Account, SavedTokens, Status, Store};
use aropl_core::config::{AccountRef, Config};
use aropl_core::serverlist::{self, Country, Preference};
use aropl_transport::engine::Engine;
use aropl_transport::socks5::{Halves, OpenFn, Serve, Socks5};
use aropl_transport::{http, Error, Request};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const CONFIG_FILE: &str = "config.json";
pub const TOKEN_FILE: &str = "local-api.token";
const SERVERLIST_FILE: &str = "serverlist.json";
const TUN_CONFIG_FILE: &str = "tun2socks.yml";
/// Where the connection test goes: Cloudflare's trace names the IP and the
/// country the request came from.
const TEST_HOST: &str = "www.cloudflare.com";
const TEST_PATH: &str = "/cdn-cgi/trace";
/// How long a connect keeps trying, as the original's Connect does.
const CONNECT_BUDGET: Duration = Duration::from_secs(60);

/// What changes while the daemon runs.
#[derive(Default)]
pub struct State {
    pub on: bool,
    pub pending: bool,
    pub failure: String,
    pub confirmed: bool,
    pub last_test: Option<Value>,
    pub exit: Option<Value>,
    pub started_at: i64,
    pub no_network: bool,
    pub network_changed_at: i64,
    pub last_error: String,
}

pub struct Daemon {
    pub dir: PathBuf,
    pub token: String,
    pub api_addr: Mutex<String>,
    pub st: Mutex<State>,
    engine: Mutex<Option<Arc<Engine>>>,
    socks: Mutex<Option<Serve>>,
    countries: Mutex<Vec<Country>>,
    /// Bumped by every on/off, so a connect left over from before stops.
    generation: AtomicU64,
    pub signins: crate::signin::Registry,
}

impl Daemon {
    pub fn new(dir: &Path) -> Result<Arc<Daemon>, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let d = Arc::new(Daemon {
            dir: dir.to_path_buf(),
            token: util::random_token(24),
            api_addr: Mutex::new(String::new()),
            st: Mutex::new(State::default()),
            engine: Mutex::new(None),
            socks: Mutex::new(None),
            countries: Mutex::new(Vec::new()),
            generation: AtomicU64::new(0),
            signins: Default::default(),
        });
        if let Ok(body) = std::fs::read(dir.join(SERVERLIST_FILE)) {
            if let Ok(list) = serverlist::parse(&body) {
                *d.countries.lock().unwrap() = list;
            }
        }
        d.rebuild_engine()?;
        Ok(d)
    }

    // ---- settings -------------------------------------------------------

    /// config.json as JSON: the file, or the defaults when there is none.
    pub fn raw_config(&self) -> Value {
        std::fs::read(self.dir.join(CONFIG_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| serde_json::to_value(Config::default()).unwrap_or_else(|_| json!({})))
    }

    pub fn save_raw_config(&self, cfg: &Value) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(cfg).map_err(|e| e.to_string())?;
        aropl_core::config::write_private(&self.dir.join(CONFIG_FILE), &data).map_err(|e| e.to_string())
    }

    /// The typed settings. A file the typed schema refuses (a field it does
    /// not know) still gives its account order and location.
    fn config(&self) -> Config {
        let raw = self.raw_config();
        serde_json::from_value::<Config>(raw.clone()).unwrap_or_else(|_| {
            let mut cfg = Config::default();
            cfg.accounts.order = order_of(&raw);
            cfg.proxy.country = raw["proxy"]["country"].as_str().unwrap_or_default().to_string();
            cfg
        })
    }

    pub fn selection(&self) -> String {
        self.raw_config()["proxy"]["country"].as_str().unwrap_or_default().to_string()
    }

    pub fn edit_config(&self, f: impl FnOnce(&mut Value)) -> Result<(), String> {
        let mut raw = self.raw_config();
        f(&mut raw);
        self.save_raw_config(&raw)
    }

    // ---- accounts -------------------------------------------------------

    pub fn store(&self) -> Result<Store, String> {
        Store::open(&self.dir).map_err(|e| e.to_string())
    }

    /// The accounts in their order, with whether each is enabled.
    pub fn accounts(&self) -> Vec<(Account, bool)> {
        let Ok(store) = self.store() else { return Vec::new() };
        let stored = store.list().unwrap_or_default();
        let known: Vec<Account> = self.engine().map(|e| e.accounts()).unwrap_or_default();
        let mut out = Vec::new();
        for r in order_of(&self.raw_config()) {
            if let Some(a) = stored.iter().find(|a| a.id == r.id) {
                // The manager's copy has the live status and usage.
                let live = known.iter().find(|k| k.id == a.id).cloned().unwrap_or_else(|| a.clone());
                out.push((live, r.enabled));
            }
        }
        // An account on disk the order forgot still shows (enabled).
        for a in stored {
            if !out.iter().any(|(o, _)| o.id == a.id) {
                out.push((a, true));
            }
        }
        out
    }

    /// Store a signed-in (or imported) account and use it. Returns its id
    /// and whether it is new.
    pub fn add_account(&self, email: &str, access: &str, refresh: &str, scope: &str, expires_in: i64, obtained_at: i64) -> Result<(String, bool), String> {
        let tokens = SavedTokens {
            access_token: access.into(),
            refresh_token: refresh.into(),
            scope: scope.into(),
            obtained_at,
            expires_in,
        };
        let (account, created) = self.store()?.add(email, &tokens, now()).map_err(|e| e.to_string())?;
        self.edit_config(|raw| {
            let mut order = order_of(raw);
            if !order.iter().any(|r| r.id == account.id) {
                order.push(AccountRef { id: account.id.clone(), enabled: true });
            }
            set_order(raw, &order);
        })?;
        self.rebuild_engine()?;
        util::info(format!("account {} {}", account.id, if created { "added" } else { "signed in again" }));
        Ok((account.id, created))
    }

    pub fn remove_account(&self, id: &str) -> Result<(), String> {
        self.store()?.remove(id).map_err(|e| e.to_string())?;
        self.edit_config(|raw| {
            let order: Vec<_> = order_of(raw).into_iter().filter(|r| r.id != id).collect();
            set_order(raw, &order);
        })?;
        self.rebuild_engine()
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        self.edit_config(|raw| {
            let mut order = order_of(raw);
            match order.iter_mut().find(|r| r.id == id) {
                Some(r) => r.enabled = enabled,
                None => order.push(AccountRef { id: id.into(), enabled }),
            }
            set_order(raw, &order);
        })?;
        self.rebuild_engine()
    }

    pub fn set_order(&self, ids: &[String]) -> Result<(), String> {
        self.edit_config(|raw| {
            let old = order_of(raw);
            let mut order: Vec<AccountRef> = ids
                .iter()
                .map(|id| AccountRef { id: id.clone(), enabled: old.iter().find(|r| &r.id == id).map_or(true, |r| r.enabled) })
                .collect();
            order.extend(old.into_iter().filter(|r| !ids.contains(&r.id)));
            set_order(raw, &order);
        })?;
        self.rebuild_engine()
    }

    pub fn activate(&self, id: &str) -> Result<(), String> {
        self.engine().ok_or("the engine is not running")?.activate(id)?;
        self.reconnect_if_on();
        Ok(())
    }

    // ---- engine and servers -----------------------------------------------

    pub fn engine(&self) -> Option<Arc<Engine>> {
        self.engine.lock().ok().and_then(|e| e.clone())
    }

    /// A new engine over the current settings and accounts (disabled ones
    /// left out), on the chosen location's servers.
    pub fn rebuild_engine(&self) -> Result<(), String> {
        let mut cfg = self.config();
        cfg.accounts.order.retain(|r| r.enabled);
        let engine = Arc::new(Engine::new(&cfg, &self.dir)?);
        engine.set_servers(self.servers_for(&cfg.proxy.country));
        if let Ok(mut e) = self.engine.lock() {
            if let Some(old) = e.replace(engine) {
                old.stop();
            }
        }
        Ok(())
    }

    pub fn countries(&self) -> Vec<Country> {
        self.countries.lock().map(|c| c.clone()).unwrap_or_default()
    }

    /// Fetch Mozilla's server list (Remote Settings) and keep a copy.
    pub fn refresh_servers(&self) -> Result<(), String> {
        let resp = http::send(
            &Request::get(serverlist::REMOTE_SETTINGS_URL)
                .header("User-Agent", &aropl_transport::user_agent())
                .header("Accept", "application/json")
                .timeout(Duration::from_secs(20)),
        )
        .map_err(|e| e.to_string())?;
        if !resp.ok() {
            return Err(format!("the server list answered HTTP {}", resp.status));
        }
        let list = serverlist::parse(&resp.body)?;
        let env = serverlist::Environment {
            firefox_version: serverlist::DEFAULT_FIREFOX_VERSION.into(),
            country: String::new(),
        };
        let (kept, _) = serverlist::filter(list.clone(), &env);
        let list = if kept.is_empty() { list } else { kept };
        let _ = std::fs::write(self.dir.join(SERVERLIST_FILE), &resp.body);
        *self.countries.lock().map_err(|_| "poisoned")? = list;
        if let Some(e) = self.engine() {
            e.set_servers(self.servers_for(&self.selection()));
        }
        util::info(format!("server list: {} locations", self.countries().len()));
        Ok(())
    }

    /// The proxies of a location: "" the recommended one, a country code;
    /// "fastest" is not measured yet and takes the recommended one.
    pub fn servers_for(&self, selection: &str) -> Vec<String> {
        let countries = self.countries();
        let pref = match Preference::parse(selection) {
            // shortcut: no delay test yet, so "fastest" is the recommended
            // (anycast) location; port the ping test to choose for real.
            Preference::Fastest => Preference::Recommended,
            p => p,
        };
        serverlist::find_country(&countries, &pref)
            .or_else(|| serverlist::find_country(&countries, &Preference::Recommended))
            .map(serverlist::endpoints)
            .unwrap_or_default()
    }

    pub fn set_location(&self, country: &str) -> Result<(), String> {
        self.edit_config(|raw| {
            if !raw["proxy"].is_object() {
                raw["proxy"] = json!({});
            }
            raw["proxy"]["country"] = country.into();
        })?;
        if let Some(e) = self.engine() {
            e.set_servers(self.servers_for(country));
        }
        self.reconnect_if_on();
        Ok(())
    }

    // ---- on, off and connect ----------------------------------------------

    pub fn set_on(&self, on: bool) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let mut st = self.st.lock().unwrap();
        st.on = on;
        st.confirmed = false;
        st.pending = false;
        if on {
            st.failure.clear();
            st.started_at = now();
        } else {
            drop(st);
            if let Some(e) = self.engine() {
                e.stop();
            }
        }
    }

    fn reconnect_if_on(self: &Self) {
        let on = self.st.lock().map(|s| s.on).unwrap_or(false);
        if on {
            if let Some(d) = crate::current() {
                d.connect();
            }
        }
    }

    /// Turn on and try to carry a real request through Mozilla within a
    /// minute; give up (off, with the reason) otherwise.
    pub fn connect(self: &Arc<Self>) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut st = self.st.lock().unwrap();
            st.on = true;
            st.pending = true;
            st.confirmed = false;
            st.failure.clear();
            st.started_at = now();
        }
        let d = self.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut failure;
            loop {
                if d.generation.load(Ordering::SeqCst) != generation {
                    return;
                }
                if d.countries().is_empty() {
                    if let Err(e) = d.refresh_servers() {
                        util::warn(format!("server list: {e}"));
                    }
                }
                match d.test() {
                    Ok(test) => {
                        if d.generation.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        let mut st = d.st.lock().unwrap();
                        st.pending = false;
                        st.confirmed = true;
                        st.exit = Some(json!({
                            "ipv4": test["exit_ipv4"], "country_code": test["exit_country"],
                            "country_name": test["exit_country"],
                        }));
                        st.last_test = Some(test);
                        util::info("connected: a request went through Mozilla's proxy");
                        return;
                    }
                    Err((code, why)) => {
                        util::warn(format!("connect: {why}"));
                        failure = (code, why);
                        let fatal = matches!(failure.0, "no_account" | "sign_in" | "quota" | "not_entitled");
                        if fatal || start.elapsed() > CONNECT_BUDGET {
                            break;
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(3));
            }
            if d.generation.load(Ordering::SeqCst) != generation {
                return;
            }
            let mut st = d.st.lock().unwrap();
            st.on = false;
            st.pending = false;
            st.confirmed = false;
            st.failure = failure.0.to_string();
            st.last_error = failure.1;
        });
    }

    /// One request through the tunnel: the connection test. Ok is the test's
    /// JSON (`POST /api/test`); Err is a Failure code and why.
    pub fn test(&self) -> Result<Value, (&'static str, String)> {
        let started = Instant::now();
        let engine = self.engine().ok_or(("other", "the engine is not running".to_string()))?;
        if engine.accounts().is_empty() {
            return Err(("no_account", "no Firefox account is signed in".into()));
        }
        let tunnel = engine.open(&format!("{TEST_HOST}:443")).map_err(classify)?;
        let tunnel_ms = started.elapsed().as_millis() as u64;
        let resp = http::get_over(tunnel, TEST_HOST, TEST_PATH).map_err(|e| ("unreachable", e.to_string()))?;
        if !resp.ok() {
            return Err(("test_site", format!("the test site answered HTTP {}", resp.status)));
        }
        let text = resp.text();
        let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or_default().to_string();
        let ip = field("ip");
        Ok(json!({
            "at": util::rfc3339(now()), "ok": true, "target": format!("https://{TEST_HOST}{TEST_PATH}"),
            "http_status": resp.status, "tunnel_ms": tunnel_ms,
            "total_ms": started.elapsed().as_millis() as u64,
            "exit_ipv4": if ip.contains(':') { String::new() } else { ip.clone() },
            "exit_ipv6": if ip.contains(':') { ip } else { String::new() },
            "exit_country": field("loc"),
        }))
    }

    pub fn exit_country(&self) -> String {
        let st = self.st.lock().unwrap();
        if !st.confirmed {
            return String::new();
        }
        st.exit.as_ref().and_then(|e| e["country_code"].as_str()).unwrap_or_default().to_string()
    }

    // ---- the VPN's way in -------------------------------------------------

    /// Open the SOCKS5 listener hev-socks5-tunnel connects to and write its
    /// configuration; the path is what the app runs the library with.
    pub fn tun_config(self: &Arc<Self>, mtu: i32) -> Result<String, String> {
        let password = util::random_token(24);
        let d = self.clone();
        let open: OpenFn = Arc::new(move |target: &str| -> Result<Halves, String> {
            let engine = d.engine().ok_or("the engine is not running")?;
            engine.open(target).map(|t| t.split()).map_err(|e| e.to_string())
        });
        let serve = Socks5::new(open, Some(("tun".into(), password.clone())), 3000)
            .serve(0)
            .map_err(|e| format!("the VPN's listener: {e}"))?;
        let port = serve.addr().port();
        *self.socks.lock().unwrap() = Some(serve);
        let config = hev_config(mtu, port, &password, util::random_u32());
        let path = self.dir.join(TUN_CONFIG_FILE);
        aropl_core::config::write_private(&path, config.as_bytes()).map_err(|e| e.to_string())?;
        Ok(path.to_string_lossy().into_owned())
    }

    pub fn stop_tun(&self) {
        self.socks.lock().unwrap().take();
        let _ = std::fs::remove_file(self.dir.join(TUN_CONFIG_FILE));
    }

    pub fn shutdown(&self) {
        self.set_on(false);
        self.stop_tun();
        self.signins.cancel_all();
    }
}

/// A transport error as the original's Failure code.
fn classify(e: Error) -> (&'static str, String) {
    let text = e.to_string();
    let code = if e.needs_sign_in() {
        "sign_in"
    } else if text.contains("no enabled accounts") || text.contains("no usable") {
        "no_account"
    } else if e.status() == 429 || text.contains("quota") {
        "quota"
    } else if e.status() == 403 {
        "not_entitled"
    } else if e.status() >= 500 {
        "server"
    } else if e.status() >= 400 {
        "refused"
    } else {
        "unreachable"
    };
    (code, text)
}

/// `accounts.order` of a raw config.
pub fn order_of(raw: &Value) -> Vec<AccountRef> {
    raw["accounts"]["order"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some(AccountRef {
                        id: r["id"].as_str()?.to_string(),
                        enabled: r["enabled"].as_bool().unwrap_or(true),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn set_order(raw: &mut Value, order: &[AccountRef]) {
    if !raw["accounts"].is_object() {
        raw["accounts"] = json!({});
    }
    raw["accounts"]["order"] = order.iter().map(|r| json!({ "id": r.id, "enabled": r.enabled })).collect();
}

/// The account as the app reads it (models.dart, Account.fromJson).
pub fn account_json(a: &Account, enabled: bool, position: usize, active: bool) -> Value {
    let status = match a.status {
        Status::Ready => "ready",
        Status::Reserved => "reserved",
        Status::ReauthRequired => "reauth_required",
        Status::Unavailable => "unavailable",
    };
    let usage = a.usage.as_ref().map(|u| {
        json!({
            "unlimited": u.unlimited, "limit_bytes": u.limit_bytes, "remaining_bytes": u.remaining_bytes,
            "reset_at": util::time_or_null(u.reset_at), "checked_at": util::time_or_null(u.checked_at),
        })
    });
    let used = a.usage.as_ref().filter(|u| !u.unlimited && u.limit_bytes > 0)
        .map_or(0.0, |u| (u.limit_bytes - u.remaining_bytes) as f64 * 100.0 / u.limit_bytes as f64);
    json!({
        "id": a.id, "name": a.name(), "email": a.email, "position": position, "enabled": enabled,
        "active": active, "status": status, "reason": a.reason, "reason_code": a.reason_code,
        "reason_detail": a.reason_detail, "retry_at": util::time_or_null(a.retry_at),
        "usage": usage, "used_percent": used, "has_password": false,
    })
}

/// hev-socks5-tunnel's configuration, as the original's tun2socksConfig
/// writes it: DNS answered with fake addresses out of a slice of the range
/// the core knows, each connection a SOCKS5 CONNECT with the name.
pub fn hev_config(mtu: i32, port: u16, password: &str, slice: u32) -> String {
    let (network, netmask) = aropl_core::tun::fake_slice(slice);
    format!(
        "tunnel:\n  mtu: {mtu}\nsocks5:\n  address: '127.0.0.1'\n  port: {port}\n  udp: udp\n  pipeline: true\n  username: 'tun'\n  password: '{password}'\nmapdns:\n  address: {}\n  port: 53\n  network: {network}\n  netmask: {netmask}\n  cache-size: 10000\nmisc:\n  connect-timeout: 60000\n  tcp-read-write-timeout: 86400000\n  udp-read-write-timeout: 120000\n  max-session-count: 3000\n",
        aropl_core::tun::VPN_DNS
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!("aropl-mobile-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_tunnel_config_names_the_listener_and_the_vpn_dns() {
        let c = hev_config(1500, 4321, "pw", 3);
        assert!(c.contains("port: 4321") && c.contains("password: 'pw'") && c.contains("address: 172.19.0.2"));
        assert!(c.contains("mtu: 1500"));
    }

    #[test]
    fn accounts_keep_the_order_and_enabled_flag() {
        let d = Daemon::new(&dir()).unwrap();
        let (a, created) = d.add_account("a@example.com", "", "r1", "", 0, 0).unwrap();
        let (b, _) = d.add_account("b@example.com", "", "r2", "", 0, 0).unwrap();
        assert!(created);
        d.set_order(&[b.clone(), a.clone()]).unwrap();
        d.set_enabled(&a, false).unwrap();
        let list = d.accounts();
        assert_eq!(list[0].0.id, b);
        assert_eq!((list[1].0.id.as_str(), list[1].1), (a.as_str(), false));
        d.remove_account(&b).unwrap();
        assert_eq!(d.accounts().len(), 1);
    }

    #[test]
    fn without_an_account_the_test_says_so_and_nothing_is_confirmed() {
        let d = Daemon::new(&dir()).unwrap();
        assert_eq!(d.test().unwrap_err().0, "no_account");
        assert!(!d.st.lock().unwrap().confirmed);
    }

    #[test]
    fn a_location_is_kept_in_the_settings() {
        let d = Daemon::new(&dir()).unwrap();
        d.set_location("DE").unwrap();
        assert_eq!(d.selection(), "DE");
    }

    #[test]
    fn errors_map_to_the_apps_failure_codes() {
        assert_eq!(classify(Error::ReauthRequired).0, "sign_in");
        assert_eq!(classify(Error::Network("x".into())).0, "unreachable");
    }
}
