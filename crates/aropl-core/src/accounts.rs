//! Stored Firefox Accounts and the choice of which one supplies the
//! ProxyPass: one account is active at a time, and the next in priority
//! order takes over when the active one hits its quota threshold or can no
//! longer be used.
//!
//! The layout is the original's, so a data directory stays readable by
//! either program: `<data dir>/accounts/<id>/account.json` holds the
//! non-secret record and `credentials.json` the tokens, both owner-only.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const ACCOUNTS_DIR: &str = "accounts";
const ACCOUNT_FILE: &str = "account.json";
const CREDENTIALS_FILE: &str = "credentials.json";

/// A stored account's availability.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// May supply a ProxyPass.
    #[default]
    Ready,
    /// Reached the switch threshold or its quota; usable again at `retry_at`.
    Reserved,
    /// Needs a new sign-in.
    ReauthRequired,
    /// Rejected (not entitled, for one); retried at `retry_at`.
    Unavailable,
}

/// An account's last known quota.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "is_false")]
    pub unlimited: bool,
    #[serde(default)]
    pub limit_bytes: i64,
    #[serde(default)]
    pub remaining_bytes: i64,
    /// Unix seconds; absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<i64>,
    /// Unix seconds; absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<i64>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Usage {
    /// The consumed share of the limit.
    pub fn used_bytes(&self) -> i64 {
        if self.unlimited {
            0
        } else {
            self.limit_bytes - self.remaining_bytes
        }
    }

    /// The quota for people, as the original words it: "1.2 / 50.0 GiB
    /// used, resets 2026-01-31"; `None` is "unknown".
    pub fn describe(usage: Option<&Usage>) -> String {
        let Some(u) = usage else {
            return "unknown".to_string();
        };
        if u.unlimited {
            return "unlimited".to_string();
        }
        const GIB: f64 = (1u64 << 30) as f64;
        let mut text = format!(
            "{:.1} / {:.1} GiB used",
            u.used_bytes() as f64 / GIB,
            u.limit_bytes as f64 / GIB
        );
        if let Some(reset) = u.reset_at {
            text.push_str(&format!(", resets {}", civil_date(reset)));
        }
        text
    }
}

/// `YYYY-MM-DD` from Unix seconds, in UTC: the original formats the local
/// date, but a stored usage has no timezone to be shown in.
fn civil_date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let (mut y, mut d) = (1970i64, days);
    loop {
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let year = if leap { 366 } else { 365 };
        if d < year {
            break;
        }
        d -= year;
        y += 1;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let months = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut m = 0;
    for len in months {
        if d < len {
            break;
        }
        d -= len;
        m += 1;
    }
    format!("{y:04}-{:02}-{:02}", m + 1, d + 1)
}

/// The non-secret record of a stored account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Unix seconds.
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub status: Status,
    /// The status in operator terms, in English.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// The reason for the apps to put in their own words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason_code: String,
    /// The error behind `reason_code`, when there is one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason_detail: String,
    /// Unix seconds: when a reserved or unavailable account may be used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// The FxA device record ("Firefox's built-in VPN") of the account's
    /// refresh token, and a short fingerprint of that token, so a new
    /// sign-in registers a new record.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_token: String,
}

impl Account {
    /// The account as it stands at `now`: once its quota's reset has passed,
    /// the month it last read is over, so nothing of it counts and an account
    /// set aside for it is back.
    pub fn after_reset(&self, now: i64) -> Account {
        let Some(u) = &self.usage else {
            return self.clone();
        };
        let reset_passed = u.reset_at.is_some_and(|reset| now >= reset);
        if u.unlimited || !reset_passed {
            return self.clone();
        }
        if self.status == Status::Reserved && self.retry_at.is_some_and(|t| now < t) {
            return self.clone();
        }
        let mut account = self.clone();
        account.usage = Some(Usage {
            remaining_bytes: u.limit_bytes,
            reset_at: None,
            ..u.clone()
        });
        if account.status == Status::Reserved {
            account.status = Status::Ready;
            account.reason.clear();
            account.retry_at = None;
            account.reason_code.clear();
            account.reason_detail.clear();
        }
        account
    }

    /// The most readable identifier.
    pub fn name(&self) -> &str {
        if !self.label.is_empty() {
            &self.label
        } else if !self.email.is_empty() {
            &self.email
        } else {
            &self.id
        }
    }
}

/// Stored OAuth credentials.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedTokens {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub scope: String,
    /// Unix seconds.
    #[serde(default)]
    pub obtained_at: i64,
    #[serde(default)]
    pub expires_in: i64,
}

/// One directory per account under `<data dir>/accounts`.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Open (and create) the store inside `data_dir`.
    pub fn open(data_dir: &Path) -> std::io::Result<Store> {
        let dir = data_dir.join(ACCOUNTS_DIR);
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        Ok(Store { dir })
    }

    /// Every stored account, ordered by when it was added.
    ///
    /// A folder that is no account — a copy such as "abc - Copy", a damaged
    /// or empty file after a crash — is skipped rather than failing the
    /// listing: the other accounts keep working and the folder stays.
    pub fn list(&self) -> std::io::Result<Vec<Account>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let path = entry.path().join(ACCOUNT_FILE);
            match fs::read(&path) {
                Ok(data) => match serde_json::from_slice::<Account>(&data) {
                    Ok(account) => out.push(account),
                    Err(_) => continue,
                },
                Err(_) => continue,
            }
        }
        out.sort_by_key(|a| a.added_at);
        Ok(out)
    }

    /// One account record.
    pub fn get(&self, id: &str) -> std::io::Result<Account> {
        valid_id(id)?;
        let data = fs::read(self.dir.join(id).join(ACCOUNT_FILE))?;
        serde_json::from_slice(&data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Write an account record.
    pub fn save(&self, account: &Account) -> std::io::Result<()> {
        valid_id(&account.id)?;
        self.write_account(account)
    }

    /// Save the fields the manager owns (status, reason, retry time, usage)
    /// and keep the rest as it is on disk.
    ///
    /// The manager holds copies loaded at start; saving a whole copy would
    /// erase what others wrote since — such as the device record, which then
    /// made every start register a new "Firefox's built-in VPN" entry.
    pub fn save_state(&self, account: &Account) -> std::io::Result<()> {
        let mut current = self.get(&account.id)?;
        current.status = account.status;
        current.reason = account.reason.clone();
        current.reason_code = account.reason_code.clone();
        current.reason_detail = account.reason_detail.clone();
        current.retry_at = account.retry_at;
        current.usage = account.usage.clone();
        self.write_account(&current)
    }

    /// Store an account's device record, keeping the rest of the record.
    pub fn save_device(&self, id: &str, device_id: &str, device_token: &str) -> std::io::Result<()> {
        let mut current = self.get(id)?;
        current.device_id = device_id.to_string();
        current.device_token = device_token.to_string();
        self.write_account(&current)
    }

    /// Update an account's quota without replacing its other fields.
    pub fn save_usage(&self, id: &str, usage: Usage) -> std::io::Result<()> {
        let mut current = self.get(id)?;
        current.usage = Some(usage);
        self.write_account(&current)
    }

    /// An account's stored OAuth credentials.
    pub fn credentials(&self, id: &str) -> std::io::Result<SavedTokens> {
        valid_id(id)?;
        let data = fs::read(self.dir.join(id).join(CREDENTIALS_FILE))?;
        let tokens: SavedTokens = serde_json::from_slice(&data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if tokens.refresh_token.is_empty() && tokens.access_token.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("account {id} has no stored credentials"),
            ));
        }
        Ok(tokens)
    }

    /// Replace an account's stored credentials.
    pub fn save_credentials(&self, id: &str, tokens: &SavedTokens) -> std::io::Result<()> {
        valid_id(id)?;
        let data = serde_json::to_vec_pretty(tokens)?;
        super::config::write_private(&self.dir.join(id).join(CREDENTIALS_FILE), &data)
    }

    /// Store a newly signed-in account.
    ///
    /// When an account with the same email already exists its credentials are
    /// replaced, it becomes ready again, and `created` is false.
    pub fn add(
        &self,
        email: &str,
        tokens: &SavedTokens,
        now: i64,
    ) -> std::io::Result<(Account, bool)> {
        if tokens.refresh_token.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "a refresh token is required to store an account",
            ));
        }
        let email = email.trim();
        if !email.is_empty() {
            for mut candidate in self.list()? {
                if candidate.email.eq_ignore_ascii_case(email) {
                    candidate.status = Status::Ready;
                    candidate.reason.clear();
                    candidate.reason_code.clear();
                    candidate.reason_detail.clear();
                    candidate.retry_at = None;
                    self.save_credentials(&candidate.id, tokens)?;
                    self.write_account(&candidate)?;
                    return Ok((candidate, false));
                }
            }
        }
        let id = new_id()?;
        let account = Account {
            id: id.clone(),
            email: email.to_string(),
            added_at: now,
            status: Status::Ready,
            ..Account::default()
        };
        let dir = self.dir.join(&id);
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        self.save_credentials(&id, tokens)?;
        self.write_account(&account)?;
        Ok((account, true))
    }

    /// Delete an account and its credentials.
    pub fn remove(&self, id: &str) -> std::io::Result<()> {
        valid_id(id)?;
        fs::remove_dir_all(self.dir.join(id))
    }

    /// Where the store keeps its accounts.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn write_account(&self, account: &Account) -> std::io::Result<()> {
        fs::create_dir_all(self.dir.join(&account.id))?;
        let data = serde_json::to_vec_pretty(account)?;
        super::config::write_private(&self.dir.join(&account.id).join(ACCOUNT_FILE), &data)
    }
}

/// A folder name is an id the program made, never a path: this refuses
/// `..`, separators, and empty names, so a read or delete cannot escape the
/// store.
fn valid_id(id: &str) -> std::io::Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{id:?} is not an account id"),
        ))
    }
}

/// Eight random bytes, as the original's id: readable, not a secret.
fn new_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 8];
    // getrandom is the OS's own; std has no entropy source of its own.
    getrandom(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Fill `buf` from the kernel.
fn getrandom(buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    let path = Path::new("/dev/urandom");
    if path.exists() {
        let mut f = fs::File::open(path)?;
        f.read_exact(buf)?;
        return Ok(());
    }
    // No /dev/urandom on the platform: derived from the clock and the pid,
    // which is enough for a folder name and nothing else.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    let seed = now ^ (pid << 64);
    for (i, byte) in buf.iter_mut().enumerate() {
        *byte = (seed >> (i * 8 % 128)) as u8;
    }
    Ok(())
}

/// Why an account was set aside, for the apps to translate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Why {
    pub code: String,
    pub text: String,
    pub detail: String,
}

/// No stored account may supply a pass right now.
#[derive(Debug, Clone)]
pub struct NoUsableAccount {
    /// The status of every account, for the caller's message.
    pub reasons: Vec<String>,
}

impl fmt::Display for NoUsableAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.reasons.is_empty() {
            write!(f, "no account is available")
        } else {
            write!(f, "no account is available: {}", self.reasons.join("; "))
        }
    }
}

impl std::error::Error for NoUsableAccount {}

/// The quota threshold as a share of the limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Policy {
    /// Switch away at this share of the limit used.
    pub switch_threshold_percent: f64,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            switch_threshold_percent: 100.0,
        }
    }
}

impl Policy {
    /// Whether `usage` has reached the threshold to switch away.
    pub fn threshold_reached(&self, usage: Option<&Usage>) -> bool {
        let Some(u) = usage else {
            return false;
        };
        if u.unlimited || u.limit_bytes <= 0 {
            return false;
        }
        let used = u.used_bytes() as f64;
        let limit = u.limit_bytes as f64;
        used * 100.0 >= self.switch_threshold_percent * limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens() -> SavedTokens {
        SavedTokens {
            access_token: "access".into(),
            refresh_token: "refresh".into(),
            scope: "https://identity.mozilla.com/apps/vpn".into(),
            obtained_at: 1_700_000_000,
            expires_in: 21600,
        }
    }

    fn store() -> (tempdir::TempDir, Store) {
        let dir = tempdir::TempDir::new().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    /// The test's own temp directory: `tempfile` is not a dependency of the
    /// core, and this needs only a unique folder that is removed.
    mod tempdir {
        pub struct TempDir(std::path::PathBuf);
        impl TempDir {
            pub fn new() -> std::io::Result<TempDir> {
                let path = std::env::temp_dir().join(format!(
                    "aropl-accounts-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0)
                ));
                std::fs::create_dir_all(&path)?;
                Ok(TempDir(path))
            }
            pub fn path(&self) -> &std::path::Path {
                &self.0
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn an_account_round_trips_through_the_store() {
        let (_dir, store) = store();
        let (added, created) = store.add("Asra@example.com", &tokens(), 1_700_000_000).unwrap();
        assert!(created);
        assert_eq!(added.email, "Asra@example.com");
        assert_eq!(added.status, Status::Ready);
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, added.id);
        assert_eq!(store.credentials(&added.id).unwrap().refresh_token, "refresh");
    }

    /// Signing in again with the same email replaces the credentials instead
    /// of adding a second account: otherwise every sign-in would leave a
    /// stale entry behind.
    #[test]
    fn a_second_sign_in_with_the_same_email_replaces_it() {
        let (_dir, store) = store();
        let (first, created) = store.add("asra@example.com", &tokens(), 10).unwrap();
        assert!(created);
        let mut renewed = tokens();
        renewed.refresh_token = "refresh-2".into();
        let (second, created) = store.add("ASRA@example.com", &renewed, 20).unwrap();
        assert!(!created);
        assert_eq!(second.id, first.id);
        assert_eq!(store.list().unwrap().len(), 1);
        assert_eq!(store.credentials(&first.id).unwrap().refresh_token, "refresh-2");
    }

    /// A damaged folder is skipped, not fatal: the other accounts keep
    /// working and the folder stays for the user to look at.
    #[test]
    fn a_damaged_account_is_skipped() {
        let (_dir, store) = store();
        let (good, _) = store.add("good@example.com", &tokens(), 10).unwrap();
        let broken = store.dir().join("abc123");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join(ACCOUNT_FILE), b"{ not json").unwrap();
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, good.id);
        assert!(broken.exists());
    }

    /// An id is a folder name the program made: a path must never reach the
    /// filesystem from one.
    #[test]
    fn an_id_that_is_a_path_is_refused() {
        let (_dir, store) = store();
        for id in ["../escape", "a/b", "", "."] {
            assert!(store.get(id).is_err(), "{id:?} was accepted");
            assert!(store.remove(id).is_err(), "{id:?} was accepted");
        }
    }

    /// Saving state keeps the device record that another writer stored, which
    /// is what the original learned: a whole-record save re-registered the
    /// device on every start.
    #[test]
    fn saving_state_keeps_the_device_record() {
        let (_dir, store) = store();
        let (account, _) = store.add("a@example.com", &tokens(), 10).unwrap();
        store.save_device(&account.id, "device-1", "token-1").unwrap();
        let mut state = store.get(&account.id).unwrap();
        state.status = Status::Reserved;
        state.usage = Some(Usage {
            limit_bytes: 100,
            remaining_bytes: 0,
            ..Usage::default()
        });
        store.save_state(&state).unwrap();
        let saved = store.get(&account.id).unwrap();
        assert_eq!(saved.status, Status::Reserved);
        assert_eq!(saved.device_id, "device-1");
        assert_eq!(saved.usage.unwrap().remaining_bytes, 0);
    }

    #[test]
    fn the_switch_threshold_counts_used_bytes() {
        let policy = Policy {
            switch_threshold_percent: 80.0,
        };
        let usage = |used: i64| Usage {
            limit_bytes: 1000,
            remaining_bytes: 1000 - used,
            ..Usage::default()
        };
        assert!(!policy.threshold_reached(Some(&usage(799))));
        assert!(policy.threshold_reached(Some(&usage(800))));
        assert!(!policy.threshold_reached(None));
        assert!(!policy.threshold_reached(Some(&Usage {
            unlimited: true,
            ..Usage::default()
        })));
    }

    /// A quota whose month is over is back to full, and a reserved account
    /// with it; one whose reset is still ahead is untouched.
    #[test]
    fn a_reset_brings_an_account_back() {
        let account = Account {
            status: Status::Reserved,
            usage: Some(Usage {
                limit_bytes: 1000,
                remaining_bytes: 0,
                reset_at: Some(2000),
                ..Usage::default()
            }),
            retry_at: Some(2000),
            ..Account::default()
        };
        let before = account.after_reset(1999);
        assert_eq!(before.status, Status::Reserved);
        assert_eq!(before.usage.unwrap().remaining_bytes, 0);
        let after = account.after_reset(2001);
        assert_eq!(after.status, Status::Ready);
        let usage = after.usage.unwrap();
        assert_eq!(usage.remaining_bytes, 1000);
        assert!(usage.reset_at.is_none());
    }

    #[test]
    fn usage_reads_as_the_original_words_it() {
        let usage = Usage {
            limit_bytes: 50i64 << 30,
            remaining_bytes: 49i64 << 30,
            reset_at: Some(1_769_817_600),
            ..Usage::default()
        };
        assert_eq!(Usage::describe(Some(&usage)), "1.0 / 50.0 GiB used, resets 2026-01-31");
        assert_eq!(Usage::describe(None), "unknown");
        assert_eq!(
            Usage::describe(Some(&Usage {
                unlimited: true,
                ..Usage::default()
            })),
            "unlimited"
        );
    }

    #[test]
    fn dates_come_out_as_the_store_wrote_them() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(1_769_817_600), "2026-01-31");
        assert_eq!(civil_date(951_782_400), "2000-02-29");
    }
}
