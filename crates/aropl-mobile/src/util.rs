//! Small things the daemon needs: time in RFC 3339, random tokens, the log.

use std::collections::VecDeque;
use std::sync::Mutex;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unix seconds as RFC 3339 in UTC, the form the app's parsers read.
pub fn rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// An optional time: absent and zero are JSON null.
pub fn time_or_null(secs: Option<i64>) -> serde_json::Value {
    match secs {
        Some(s) if s > 0 => rfc3339(s).into(),
        _ => serde_json::Value::Null,
    }
}

/// `n` random bytes as URL-safe base64.
pub fn random_token(n: usize) -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = vec![0u8; n];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the platform has no randomness");
    aropl_transport::base64_url(&bytes)
}

pub fn random_u32() -> u32 {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = [0u8; 4];
    SystemRandom::new().fill(&mut b).expect("the platform has no randomness");
    u32::from_le_bytes(b)
}

struct Log {
    next: u64,
    lines: VecDeque<(u64, i64, &'static str, String)>,
}

static LOG: Mutex<Log> = Mutex::new(Log { next: 1, lines: VecDeque::new() });

pub fn log(level: &'static str, message: impl Into<String>) {
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let id = log.next;
    log.next += 1;
    log.lines.push_back((id, now(), level, message.into()));
    if log.lines.len() > 1000 {
        log.lines.pop_front();
    }
}

pub fn info(message: impl Into<String>) {
    log("info", message)
}

pub fn warn(message: impl Into<String>) {
    log("warn", message)
}

/// `GET /api/logs?after=` entries.
pub fn log_after(after: u64) -> serde_json::Value {
    let log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let entries: Vec<_> = log
        .lines
        .iter()
        .filter(|l| l.0 > after)
        .map(|(id, t, level, message)| {
            serde_json::json!({ "id": id, "time": rfc3339(*t), "level": level, "message": message })
        })
        .collect();
    serde_json::json!({ "entries": entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_matches_known_dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_797_420_000), "2026-12-16T11:20:00Z");
    }

    #[test]
    fn logs_are_read_after_an_id() {
        info("first");
        let all = log_after(0)["entries"].as_array().unwrap().len();
        let last = log_after(0)["entries"][all - 1]["id"].as_u64().unwrap();
        info("second");
        let newer = log_after(last);
        assert_eq!(newer["entries"].as_array().unwrap().len(), 1);
        assert_eq!(newer["entries"][0]["message"], "second");
    }
}
