//! The account manager: which stored account supplies the ProxyPass.
//!
//! One account is active at a time. It stays active until it becomes
//! unusable — never merely because a higher-priority account became usable
//! again — so a working connection is not dropped for a tidier order. When it
//! reaches the switch threshold with another account able to take over, it is
//! set aside until its quota resets; with no other account, it runs to the end
//! of its quota, because the threshold exists to switch in time, not to stop
//! early.

use crate::accounts::{Account, NoUsableAccount, Policy, Status, Store, Usage, Why};
use std::path::{Path, PathBuf};

/// How long an account whose quota reset time is unknown (or already past)
/// stays reserved before it is checked again.
const UNKNOWN_RESET_RETRY: i64 = 3_600;

/// The account reached the switch threshold, with quota left, while another
/// account could take over.
pub const REASON_QUOTA_THRESHOLD: &str = "quota_threshold";
/// Mozilla says the month's data is used up (no quota left, or HTTP 429).
pub const REASON_QUOTA_EXHAUSTED: &str = "quota_exhausted";
/// The account must be signed in again.
pub const REASON_SIGN_IN_REQUIRED: &str = "signin_required";
/// Guardian refused the account.
pub const REASON_NOT_ENTITLED: &str = "not_entitled";

/// The persisted active account, in the manager's own file beside the store.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct ManagerState {
    #[serde(default)]
    active_account: String,
}

/// The enabled accounts, in priority order, and the active one.
pub struct Manager {
    store: Store,
    policy: Policy,
    order: Vec<String>,
    accounts: std::collections::HashMap<String, Account>,
    active: String,
    state_path: PathBuf,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
}

impl Manager {
    /// Load the accounts named in `order` (highest priority first) and the
    /// persisted active account from `state_path`.
    pub fn new(
        store: Store,
        order: &[String],
        policy: Policy,
        state_path: &Path,
    ) -> Result<Manager, String> {
        let mut accounts = std::collections::HashMap::with_capacity(order.len());
        for id in order {
            let account = store
                .get(id)
                .map_err(|e| format!("loading account {id}: {e}"))?;
            accounts.insert(id.clone(), account);
        }
        let active = std::fs::read(state_path)
            .ok()
            .and_then(|data| serde_json::from_slice::<ManagerState>(&data).ok())
            .filter(|state| accounts.contains_key(&state.active_account))
            .map(|state| state.active_account)
            .unwrap_or_default();
        Ok(Manager {
            store,
            policy,
            order: order.to_vec(),
            accounts,
            active,
            state_path: state_path.to_path_buf(),
            now: Box::new(now_secs),
        })
    }

    /// Replace the clock, for tests.
    pub fn with_clock(mut self, now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        self.now = Box::new(now);
        self
    }

    /// The switching policy.
    pub fn policy(&self) -> Policy {
        self.policy
    }

    /// Replace the switching policy for future usage observations.
    pub fn set_policy(&mut self, policy: Policy) {
        self.policy = policy;
    }

    /// Replace the enabled accounts with `order`, re-reading their records.
    /// The active account stays active while it is still enabled.
    pub fn reload(&mut self, order: &[String]) -> Result<(), String> {
        let mut loaded = std::collections::HashMap::with_capacity(order.len());
        for id in order {
            let account = self
                .store
                .get(id)
                .map_err(|e| format!("loading account {id}: {e}"))?;
            loaded.insert(id.clone(), account);
        }
        self.order = order.to_vec();
        self.accounts = loaded;
        if !self.accounts.contains_key(&self.active) {
            self.active.clear();
        }
        Ok(())
    }

    /// How many accounts are enabled.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The enabled accounts, in priority order.
    pub fn accounts(&self) -> Vec<Account> {
        self.order
            .iter()
            .filter_map(|id| self.accounts.get(id).cloned())
            .collect()
    }

    /// The active account, if one was activated.
    pub fn active(&self) -> Option<&Account> {
        self.accounts.get(&self.active)
    }

    /// The account to try next, skipping ids already tried.
    ///
    /// The active account is preferred while it is usable; otherwise the
    /// first usable one in priority order. When none is ready, the last share
    /// of an account set aside at the switch threshold is offered, so no
    /// quota is left unused.
    pub fn candidate(&self, tried: &[&str]) -> Result<Account, NoUsableAccount> {
        let now = (self.now)();
        if let Some(account) = self.accounts.get(&self.active) {
            if !tried.contains(&self.active.as_str()) && self.usable(account, now) {
                return Ok(account.clone());
            }
        }
        for id in &self.order {
            let Some(account) = self.accounts.get(id) else {
                continue;
            };
            if !tried.contains(&id.as_str()) && self.usable(account, now) {
                return Ok(account.clone());
            }
        }
        for id in &self.order {
            let Some(account) = self.accounts.get(id) else {
                continue;
            };
            if !tried.contains(&id.as_str()) && left_at_threshold(account) {
                return Ok(account.clone());
            }
        }
        Err(self.no_usable())
    }

    /// Make `id` the active account and mark it ready.
    pub fn activate(&mut self, id: &str) -> Result<(), String> {
        let mut account = self
            .accounts
            .get(id)
            .cloned()
            .ok_or_else(|| format!("unknown account {id}"))?;
        self.activate_account(&mut account)
    }

    /// Make `id` active again after it was set aside at the switch threshold
    /// with quota left, for when no other account could take over after all.
    /// Any other account is left as it is, so a spent or failing account never
    /// looks usable.
    pub fn resume(&mut self, id: &str) -> Result<bool, String> {
        let Some(account) = self.accounts.get(id).cloned() else {
            return Ok(false);
        };
        if !left_at_threshold(&account) {
            return Ok(false);
        }
        let mut account = account;
        self.activate_account(&mut account)?;
        Ok(true)
    }

    /// Record an account's quota.
    ///
    /// When the quota is spent, or the usage reached the switch threshold and
    /// another account can take over, the account is reserved until its reset
    /// and `true` is returned. A reserved account whose reading has room again
    /// is ready again.
    pub fn observe_usage(&mut self, id: &str, mut usage: Usage) -> Result<bool, String> {
        let mut account = self
            .accounts
            .get(id)
            .cloned()
            .ok_or_else(|| format!("unknown account {id}"))?;
        if usage.checked_at.is_none() {
            usage.checked_at = Some((self.now)());
        }
        account.usage = Some(usage.clone());
        let mut reached = false;
        if !usage.unlimited && usage.limit_bytes > 0 && usage.remaining_bytes <= 0 {
            self.reserve_account(
                &mut account,
                Why {
                    code: REASON_QUOTA_EXHAUSTED.into(),
                    text: "monthly quota exhausted".into(),
                    detail: String::new(),
                },
                usage.reset_at,
            );
            reached = true;
        } else if self.policy.threshold_reached(Some(&usage)) && self.other_usable(id) {
            let text = format!(
                "used {} of {} (switch threshold {}%)",
                format_bytes(usage.used_bytes()),
                format_bytes(usage.limit_bytes),
                trim_percent(self.policy.switch_threshold_percent)
            );
            self.reserve_account(
                &mut account,
                Why {
                    code: REASON_QUOTA_THRESHOLD.into(),
                    text,
                    detail: String::new(),
                },
                usage.reset_at,
            );
            reached = true;
        } else if account.status == Status::Reserved && !self.policy.threshold_reached(Some(&usage)) {
            account.status = Status::Ready;
            account.reason.clear();
            account.reason_code.clear();
            account.reason_detail.clear();
            account.retry_at = None;
        }
        self.store
            .save_state(&account)
            .map_err(|e| format!("saving account {id}: {e}"))?;
        self.accounts.insert(id.to_string(), account);
        Ok(reached)
    }

    /// Mark `id` out of quota until `reset_at`, or a later re-check when the
    /// reset time is unknown.
    pub fn reserve(&mut self, id: &str, why: Why, reset_at: Option<i64>) -> Result<(), String> {
        let mut account = self
            .accounts
            .get(id)
            .cloned()
            .ok_or_else(|| format!("unknown account {id}"))?;
        self.reserve_account(&mut account, why, reset_at);
        self.store
            .save_state(&account)
            .map_err(|e| format!("saving account {id}: {e}"))?;
        self.accounts.insert(id.to_string(), account);
        Ok(())
    }

    /// Take `id` out of rotation until it is signed in again.
    pub fn mark_reauth_required(&mut self, id: &str, why: Why) -> Result<(), String> {
        self.mark(id, Status::ReauthRequired, why, None)
    }

    /// Take `id` out of rotation until `retry_at`.
    pub fn mark_unavailable(
        &mut self,
        id: &str,
        why: Why,
        retry_at: Option<i64>,
    ) -> Result<(), String> {
        self.mark(id, Status::Unavailable, why, retry_at)
    }

    fn mark(
        &mut self,
        id: &str,
        status: Status,
        why: Why,
        retry_at: Option<i64>,
    ) -> Result<(), String> {
        let mut account = self
            .accounts
            .get(id)
            .cloned()
            .ok_or_else(|| format!("unknown account {id}"))?;
        account.status = status;
        account.reason = why.text;
        account.reason_code = why.code;
        account.reason_detail = why.detail;
        account.retry_at = retry_at;
        self.persist(&account)
    }

    fn activate_account(&mut self, account: &mut Account) -> Result<(), String> {
        if account.status != Status::Ready
            || !account.reason.is_empty()
            || account.retry_at.is_some()
        {
            account.status = Status::Ready;
            account.reason.clear();
            account.reason_code.clear();
            account.reason_detail.clear();
            account.retry_at = None;
            self.store
                .save_state(account)
                .map_err(|e| format!("saving account {}: {e}", account.id))?;
        }
        self.accounts.insert(account.id.clone(), account.clone());
        if self.active == account.id {
            return Ok(());
        }
        self.active = account.id.clone();
        let state = serde_json::to_vec_pretty(&ManagerState {
            active_account: self.active.clone(),
        })
        .map_err(|e| e.to_string())?;
        crate::config::write_private(&self.state_path, &state).map_err(|e| e.to_string())
    }

    fn persist(&mut self, account: &Account) -> Result<(), String> {
        self.store
            .save_state(account)
            .map_err(|e| format!("saving account {}: {e}", account.id))?;
        self.accounts.insert(account.id.clone(), account.clone());
        Ok(())
    }

    fn reserve_account(&self, account: &mut Account, why: Why, reset_at: Option<i64>) {
        let now = (self.now)();
        let retry_at = match reset_at {
            Some(at) if at > now => at,
            _ => now + UNKNOWN_RESET_RETRY,
        };
        account.status = Status::Reserved;
        account.reason = why.text;
        account.reason_code = why.code;
        account.reason_detail = why.detail;
        account.retry_at = Some(retry_at);
    }

    /// Whether `id` is usable now: ready, or set aside with its retry time
    /// reached.
    fn usable(&self, account: &Account, now: i64) -> bool {
        match account.status {
            Status::Ready => true,
            Status::Reserved | Status::Unavailable => account.retry_at.is_some_and(|at| now >= at),
            Status::ReauthRequired => false,
        }
    }

    fn other_usable(&self, id: &str) -> bool {
        let now = (self.now)();
        self.order.iter().any(|other| {
            other != id
                && self
                    .accounts
                    .get(other)
                    .is_some_and(|account| self.usable(account, now))
        })
    }

    fn no_usable(&self) -> NoUsableAccount {
        let mut reasons = Vec::new();
        if self.order.is_empty() {
            reasons.push("no enabled accounts".to_string());
            return NoUsableAccount { reasons };
        }
        let mut counts = [0usize; 4];
        for id in &self.order {
            let Some(account) = self.accounts.get(id) else {
                continue;
            };
            counts[match account.status {
                Status::Ready => 0,
                Status::Reserved => 1,
                Status::ReauthRequired => 2,
                Status::Unavailable => 3,
            }] += 1;
        }
        for (count, name) in counts
            .iter()
            .zip(["ready", "reserved", "reauth_required", "unavailable"])
        {
            if *count > 0 {
                reasons.push(format!("{count} {name}"));
            }
        }
        NoUsableAccount { reasons }
    }
}

/// Whether `account` was set aside at the switch threshold with quota left.
fn left_at_threshold(account: &Account) -> bool {
    account.status == Status::Reserved
        && account.reason_code == REASON_QUOTA_THRESHOLD
        && account
            .usage
            .as_ref()
            .is_some_and(|u| !u.unlimited && u.remaining_bytes > 0)
}

/// `1.0 GiB`, the original's shape.
fn format_bytes(n: i64) -> String {
    format!("{:.1} GiB", n as f64 / (1u64 << 30) as f64)
}

/// `%g`, as the original's format string asks: no trailing zeros.
fn trim_percent(p: f64) -> String {
    if p.fract() == 0.0 {
        format!("{}", p as i64)
    } else {
        format!("{p}")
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
    use crate::accounts::SavedTokens;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    struct Fixture {
        dir: std::path::PathBuf,
        store: Store,
        clock: Arc<AtomicI64>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn fixture() -> Fixture {
        // A counter, not the clock: tests in one process start in the same
        // second and would otherwise share a directory.
        static NEXT: AtomicI64 = AtomicI64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aropl-manager-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir).unwrap();
        Fixture {
            dir,
            store,
            clock: Arc::new(AtomicI64::new(1_000)),
        }
    }

    fn tokens() -> SavedTokens {
        SavedTokens {
            access_token: "a".into(),
            refresh_token: "r".into(),
            ..SavedTokens::default()
        }
    }

    fn manager(f: &Fixture, order: &[String]) -> Manager {
        let clock = f.clock.clone();
        Manager::new(
            Store::open(&f.dir).unwrap(),
            order,
            Policy {
                switch_threshold_percent: 80.0,
            },
            &f.dir.join("accounts-state.json"),
        )
        .unwrap()
        .with_clock(move || clock.load(Ordering::Relaxed))
    }

    /// Two accounts, the first added first.
    fn two_accounts(f: &Fixture) -> (String, String) {
        let (a, _) = f.store.add("a@example.com", &tokens(), 10).unwrap();
        let (b, _) = f.store.add("b@example.com", &tokens(), 20).unwrap();
        (a.id, b.id)
    }

    fn one_account(f: &Fixture) -> String {
        f.store
            .add("a@example.com", &tokens(), 10)
            .unwrap()
            .0
            .id
    }

    #[test]
    fn the_first_account_in_order_is_the_candidate() {
        let f = fixture();
        let (a, b) = two_accounts(&f);
        let m = manager(&f, &[a.clone(), b.clone()]);
        assert_eq!(m.candidate(&[]).unwrap().id, a);
        assert_eq!(m.candidate(&[a.as_str()]).unwrap().id, b);
        assert!(m.candidate(&[a.as_str(), b.as_str()]).is_err());
    }

    /// The active account keeps the pass even when the account above it
    /// becomes usable again: dropping a working connection to tidy the order
    /// is worse than an order that lags.
    #[test]
    fn the_active_account_stays_active() {
        let f = fixture();
        let (a, b) = two_accounts(&f);
        let mut m = manager(&f, &[a.clone(), b.clone()]);
        m.activate(&b).unwrap();
        assert_eq!(m.active().unwrap().id, b);
        assert_eq!(m.candidate(&[]).unwrap().id, b);
        // ...and the choice survives a restart.
        drop(m);
        let m = manager(&f, &[a, b.clone()]);
        assert_eq!(m.active().unwrap().id, b);
    }

    /// Reaching the threshold with another account ready sets the account
    /// aside until its reset — and no earlier.
    #[test]
    fn the_threshold_hands_over_when_another_account_can_take_over() {
        let f = fixture();
        let (a, b) = two_accounts(&f);
        let mut m = manager(&f, &[a.clone(), b.clone()]);
        m.activate(&a).unwrap();
        let reached = m
            .observe_usage(
                &a,
                Usage {
                    limit_bytes: 1000,
                    remaining_bytes: 100,
                    reset_at: Some(5_000),
                    ..Usage::default()
                },
            )
            .unwrap();
        assert!(reached);
        assert_eq!(m.accounts()[0].status, Status::Reserved);
        assert_eq!(m.accounts()[0].reason_code, REASON_QUOTA_THRESHOLD);
        assert_eq!(m.candidate(&[]).unwrap().id, b);
        f.clock.store(5_001, Ordering::Relaxed);
        let m = manager(&f, &[a.clone(), b.clone()]);
        assert_eq!(m.candidate(&[]).unwrap().id, a);
    }

    /// With no other account, the threshold does not stop it: the quota is
    /// there to be spent, and stopping early wastes it.
    #[test]
    fn the_threshold_does_not_stop_the_last_account() {
        let f = fixture();
        let a = one_account(&f);
        let mut m = manager(&f, &[a.clone()]);
        m.activate(&a).unwrap();
        let reached = m
            .observe_usage(
                &a,
                Usage {
                    limit_bytes: 1000,
                    remaining_bytes: 100,
                    reset_at: Some(5_000),
                    ..Usage::default()
                },
            )
            .unwrap();
        assert!(!reached);
        assert_eq!(m.candidate(&[]).unwrap().id, a);
    }

    /// A spent quota is set aside whatever the threshold says.
    #[test]
    fn an_exhausted_quota_is_reserved() {
        let f = fixture();
        let a = one_account(&f);
        let mut m = manager(&f, &[a.clone()]);
        m.activate(&a).unwrap();
        assert!(m
            .observe_usage(
                &a,
                Usage {
                    limit_bytes: 1000,
                    remaining_bytes: 0,
                    ..Usage::default()
                },
            )
            .unwrap());
        assert_eq!(m.accounts()[0].reason_code, REASON_QUOTA_EXHAUSTED);
        // An unknown reset means a retry in an hour, not forever.
        assert_eq!(m.accounts()[0].retry_at, Some(1_000 + UNKNOWN_RESET_RETRY));
    }

    /// An account set aside at the threshold with quota left may be resumed,
    /// but a spent one may not: resuming it would only fail again.
    #[test]
    fn only_a_threshold_account_may_be_resumed() {
        let f = fixture();
        let (a, b) = two_accounts(&f);
        let mut m = manager(&f, &[a.clone(), b.clone()]);
        m.activate(&a).unwrap();
        m.observe_usage(
            &a,
            Usage {
                limit_bytes: 1000,
                remaining_bytes: 100,
                reset_at: Some(5_000),
                ..Usage::default()
            },
        )
        .unwrap();
        assert!(m.resume(&a).unwrap());
        m.observe_usage(
            &a,
            Usage {
                limit_bytes: 1000,
                remaining_bytes: 0,
                reset_at: Some(5_000),
                ..Usage::default()
            },
        )
        .unwrap();
        assert!(!m.resume(&a).unwrap());
    }

    #[test]
    fn a_sign_in_required_account_is_never_a_candidate() {
        let f = fixture();
        let a = one_account(&f);
        let mut m = manager(&f, &[a.clone()]);
        m.mark_reauth_required(
            &a,
            Why {
                code: REASON_SIGN_IN_REQUIRED.into(),
                text: "the sign-in expired".into(),
                detail: String::new(),
            },
        )
        .unwrap();
        let err = m.candidate(&[]).unwrap_err();
        assert_eq!(err.reasons, ["1 reauth_required"]);
        // Even after any retry time, a new sign-in is the only way back.
        f.clock.store(999_999, Ordering::Relaxed);
        assert!(m.candidate(&[]).is_err());
    }

    #[test]
    fn an_unavailable_account_comes_back_at_its_retry_time() {
        let f = fixture();
        let a = one_account(&f);
        let mut m = manager(&f, &[a.clone()]);
        m.mark_unavailable(
            &a,
            Why {
                code: REASON_NOT_ENTITLED.into(),
                text: "not entitled".into(),
                detail: String::new(),
            },
            Some(2_000),
        )
        .unwrap();
        assert!(m.candidate(&[]).is_err());
        f.clock.store(2_000, Ordering::Relaxed);
        assert_eq!(m.candidate(&[]).unwrap().id, a);
    }

    #[test]
    fn an_empty_order_says_so() {
        let f = fixture();
        let m = manager(&f, &[]);
        let err = m.candidate(&[]).unwrap_err();
        assert_eq!(err.reasons, ["no enabled accounts"]);
        assert_eq!(err.to_string(), "no account is available: no enabled accounts");
    }

    #[test]
    fn bytes_and_percent_read_as_the_original_wrote_them() {
        assert_eq!(format_bytes(1 << 30), "1.0 GiB");
        assert_eq!(format_bytes(3 << 29), "1.5 GiB");
        assert_eq!(trim_percent(80.0), "80");
        assert_eq!(trim_percent(82.5), "82.5");
    }
}
