//! Backup files from the original app (its data folder as a zip): the
//! accounts in `accounts/<id>/account.json` and `credentials.json`, at the
//! root or under one folder. The original's service/backup.go. Taking one in
//! adds each account with its refresh token; a stored password and the
//! settings in the file are not taken (not ported yet).

use crate::daemon::Daemon;
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read;

const MAX_FILE: u64 = 1 << 20;

/// An account found in a backup: its email and refresh/access tokens.
#[derive(Debug, Default, Clone)]
pub struct Found {
    pub email: String,
    pub refresh: String,
    pub access: String,
    pub scope: String,
}

fn decode(body: &Value) -> Result<Vec<u8>, String> {
    let data = body["data"].as_str().ok_or("the request has no backup data")?;
    base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(|_| "the backup data is not base64".to_string())
}

/// The account id of an `accounts/<id>/<file>` entry, at the root or under
/// one folder.
fn entry(name: &str) -> Option<(String, String)> {
    let name = name.trim_start_matches("./");
    let parts: Vec<&str> = name.split('/').collect();
    let at = parts.iter().position(|p| *p == "accounts")?;
    if at > 1 || parts.len() != at + 3 {
        return None;
    }
    let (id, file) = (parts[at + 1], parts[at + 2]);
    let id_ok = !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    (id_ok && matches!(file, "account.json" | "credentials.json")).then(|| (id.to_string(), file.to_string()))
}

pub fn parse(zip_bytes: &[u8]) -> Result<Vec<Found>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes))
        .map_err(|_| "this is not a backup file (not a zip file)".to_string())?;
    let mut by_id: BTreeMap<String, Found> = BTreeMap::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let Some((id, file)) = entry(f.name()) else { continue };
        if f.is_dir() || f.size() > MAX_FILE {
            continue;
        }
        let mut text = String::new();
        if (&mut f).take(MAX_FILE).read_to_string(&mut text).is_err() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        let found = by_id.entry(id).or_default();
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        if file == "account.json" {
            found.email = s("email");
        } else {
            found.refresh = s("refresh_token");
            found.access = s("access_token");
            found.scope = s("scope");
        }
    }
    let list: Vec<Found> = by_id.into_values().filter(|f| !f.refresh.is_empty()).collect();
    if list.is_empty() {
        return Err("there are no accounts in this file".into());
    }
    Ok(list)
}

/// `POST /api/backup/inspect`.
pub fn read(d: &Daemon, body: &Value) -> Result<Value, String> {
    let found = parse(&decode(body)?)?;
    let have = d.accounts();
    let accounts: Vec<Value> = found
        .iter()
        .map(|f| {
            let exists = !f.email.is_empty() && have.iter().any(|(a, _)| a.email.eq_ignore_ascii_case(&f.email));
            json!({ "email": f.email, "has_password": false, "exists": exists })
        })
        .collect();
    Ok(json!({ "accounts": accounts }))
}

/// `POST /api/backup/import`.
pub fn import(d: &Daemon, body: &Value) -> Result<Value, String> {
    let (mut added, mut updated) = (0, 0);
    for f in parse(&decode(body)?)? {
        // obtained_at 0: the access token's age is unknown, so the first use
        // renews it with the refresh token.
        let (_, created) = d.add_account(&f.email, &f.access, &f.refresh, &f.scope, 0, 0)?;
        if created { added += 1 } else { updated += 1 }
    }
    crate::util::info(format!("backup taken in: {added} added, {updated} updated"));
    Ok(json!({ "added": added, "updated": updated }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let mut w = zip::ZipWriter::new(&mut out);
        for (name, text) in files {
            w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        out.into_inner()
    }

    #[test]
    fn the_originals_backup_layout_is_read() {
        // The original writes RFC 3339 times; only the tokens matter here.
        let z = zip_of(&[
            ("backup.json", r#"{"app":"AROPL VPN"}"#),
            ("accounts/abc123/account.json", r#"{"id":"abc123","email":"a@example.com","added_at":"2026-01-01T00:00:00Z"}"#),
            ("accounts/abc123/credentials.json", r#"{"access_token":"x","refresh_token":"r","obtained_at":"2026-01-01T00:00:00Z","expires_in":3600}"#),
            ("user-data/accounts/def/credentials.json", r#"{"refresh_token":""}"#),
            ("config.json", "{}"),
        ]);
        let found = parse(&z).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].email.as_str(), found[0].refresh.as_str()), ("a@example.com", "r"));
    }

    #[test]
    fn a_file_without_accounts_is_refused() {
        assert!(parse(b"not a zip").is_err());
        assert!(parse(&zip_of(&[("config.json", "{}")])).is_err());
        assert_eq!(entry("x/y/accounts/id/account.json"), None);
        assert_eq!(entry("data/accounts/id/credentials.json"), Some(("id".into(), "credentials.json".into())));
    }
}
