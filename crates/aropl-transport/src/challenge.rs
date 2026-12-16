//! Fastly's client challenge, which guards Firefox Accounts: an API call
//! answered with HTTP 406 is repeated after this solves the challenge page
//! and earns its cookie. A port of the original's `fxa/challenge.go`.
//!
//! The page names a script whose `init([...], "token", "/_fs-ch-...")` call
//! lists the tasks: `pat` (a Private Access Token, which a non-browser
//! client declines with an empty answer), `pow` (a two-character SHA-256
//! proof of work), and `clientmetrics` (a benign metrics object). Answers go
//! to `fst-post-back`, which either says "success" or asks another round.
//! No JavaScript is evaluated: the init call's arguments are JSON.

use crate::http::{self, Request};
use crate::Error;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

const SITE: &str = "https://accounts.firefox.com";
const API: &str = "https://api.accounts.firefox.com";
const ROUNDS: usize = 8;
const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// A CAPTCHA round, which the original asks the person to answer. Not
/// ported yet: the sign-in fails with this text instead of pretending.
pub const CAPTCHA_NOT_PORTED: &str =
    "Mozilla asked for an image CAPTCHA, which the Rust engine does not support yet (not ported yet)";

/// Solve the challenge and keep its cookies for every firefox.com host.
pub fn solve() -> Result<(), Error> {
    let _one = SOLVING.lock().unwrap_or_else(|e| e.into_inner());
    let mut last = Error::ChallengeBlocked;
    // The API host usually serves no challenge page; the site's cookie is
    // issued for .firefox.com and covers it.
    for base in [API, SITE] {
        match solve_on(base) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

static SOLVING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A throw-away cookie jar: a client that already holds a valid cookie is
/// served the real page, not the challenge.
struct Jar(BTreeMap<String, String>);

impl Jar {
    fn send(&mut self, req: Request) -> Result<http::Response, Error> {
        let cookie = self
            .0
            .iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        // An explicit Cookie header (even empty) keeps the shared jar out.
        let resp = http::send(&req.header("Cookie", &cookie))?;
        for (_, n, v) in http::parse_set_cookies("", resp.header("set-cookie")) {
            self.0.insert(n, v);
        }
        Ok(resp)
    }
}

fn firefox(req: Request) -> Request {
    req.header("User-Agent", &crate::user_agent())
        .header("Accept-Language", "en-US,en;q=0.5")
        .timeout(Duration::from_secs(20))
}

fn page(jar: &mut Jar, url: &str) -> Result<(String, bool), Error> {
    let resp = jar.send(firefox(Request::get(url)).header(
        "Accept",
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    ))?;
    if resp.status != 200 {
        return Err(Error::Protocol(format!("GET {url} returned HTTP {}", resp.status)));
    }
    let text = resp.text();
    let challenge = text.contains("/_fs-ch-") && text.contains("Client Challenge");
    Ok((text, challenge))
}

fn solve_on(base: &str) -> Result<(), Error> {
    let mut jar = Jar(BTreeMap::new());
    let page_url = format!("{base}/");
    let (text, challenge) = page(&mut jar, &page_url)?;
    if !challenge {
        return Err(Error::Protocol(format!("{base} served no challenge page")));
    }
    let prefix = challenge_prefix(&text)
        .ok_or_else(|| Error::Protocol(format!("no challenge prefix on {base}")))?;
    let script = jar.send(firefox(Request::get(&format!("{base}{prefix}/script.js?reload=true"))))?;
    if script.status != 200 {
        return Err(Error::Protocol(format!("challenge script: HTTP {}", script.status)));
    }
    let (mut tasks, mut token) = parse_init(&script.text(), &prefix)
        .ok_or_else(|| Error::Protocol("no challenge init call in the script".into()))?;
    let prefix_url = format!("{base}{prefix}");
    for _ in 0..ROUNDS {
        let mut answers = Vec::new();
        for task in &tasks {
            answers.push(answer(&mut jar, &prefix_url, base, &token, task)?);
        }
        let body = serde_json::to_vec(&json!({ "token": token, "data": answers })).unwrap_or_default();
        let resp = jar.send(
            firefox(Request::post(&format!("{prefix_url}/fst-post-back"), body))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json")
                .header("Origin", base),
        )?;
        if resp.status != 200 {
            return Err(Error::Protocol(format!("challenge post-back: HTTP {}", resp.status)));
        }
        let reply: Value = serde_json::from_slice(&resp.body)
            .map_err(|e| Error::Protocol(format!("challenge post-back: {e}")))?;
        if reply["status"] == "success" {
            if page(&mut jar, &page_url)?.1 {
                return Err(Error::Protocol("the challenge cookie was not accepted".into()));
            }
            if jar.0.is_empty() {
                return Err(Error::Protocol("the challenge passed but issued no cookie".into()));
            }
            for (n, v) in &jar.0 {
                http::set_cookie("firefox.com", n, v);
            }
            return Ok(());
        }
        match (reply["ch"].as_array(), reply["tok"].as_str()) {
            (Some(ch), Some(tok)) if !ch.is_empty() && !tok.is_empty() => {
                tasks = ch.clone();
                token = tok.to_string();
            }
            _ => return Err(Error::Protocol("the challenge post-back named no next round".into())),
        }
    }
    Err(Error::Protocol(format!("the challenge did not finish in {ROUNDS} rounds")))
}

fn answer(jar: &mut Jar, prefix_url: &str, origin: &str, token: &str, task: &Value) -> Result<Value, Error> {
    let data = &task["data"];
    match task["ty"].as_str().unwrap_or_default() {
        "pow" => {
            let base = data["base"].as_str().unwrap_or_default();
            let found = solve_pow(base, data["hash"].as_str().unwrap_or_default())
                .ok_or_else(|| Error::Protocol(format!("no proof of work for {base:?}")))?;
            Ok(json!({ "ty": "pow", "base": base, "answer": found, "hmac": data["hmac"], "expires": data["expires"] }))
        }
        "pat" => {
            let url = format!("{prefix_url}/pat?token={}", query_escape(token));
            let resp = jar.send(
                firefox(Request::post(&url, Vec::new()))
                    .header("Accept", "text/plain")
                    .header("Content-Type", "application/json")
                    .header("Origin", origin),
            )?;
            // A client that cannot mint a PAT answers empty; Fastly then
            // falls back to a proof of work.
            let auth = if resp.status == 200 {
                serde_json::from_slice::<Value>(&resp.body).ok().and_then(|v| v["auth"].as_str().map(String::from)).unwrap_or_default()
            } else {
                String::new()
            };
            Ok(json!({ "ty": "pat", "auth": auth }))
        }
        "clientmetrics" => Ok(json!({
            "ty": "clientmetrics",
            "webdriver": false,
            "bot_detection_result": { "bot_detected": false, "bot_kind": null },
            "browser_metrics": { "client_data": "{}", "error_trace": null },
            "detector_results": {},
            "v": 2,
        })),
        "captcha" => Err(Error::Protocol(CAPTCHA_NOT_PORTED.into())),
        other => Err(Error::Protocol(format!("unsupported Fastly challenge {other:?}"))),
    }
}

fn query_escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `/_fs-ch-XXXX` as the page names it.
fn challenge_prefix(page: &str) -> Option<String> {
    let start = page.find("/_fs-ch-")?;
    let rest = &page[start + 8..];
    let len = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
    (len > 0).then(|| page[start..start + 8 + len].to_string())
}

/// The last `init([...], "token", "prefix")` whose prefix is `prefix`.
fn parse_init(script: &str, prefix: &str) -> Option<(Vec<Value>, String)> {
    let mut found = None;
    let mut from = 0;
    while let Some(i) = script[from..].find("init(") {
        let at = from + i;
        from = at + 5;
        // `init` as a word, not the end of another name.
        if at > 0 && script.as_bytes()[at - 1].is_ascii_alphanumeric() {
            continue;
        }
        let args = script[from..].trim_start();
        if !args.starts_with('[') {
            continue;
        }
        let mut stream = serde_json::Deserializer::from_str(args).into_iter::<Value>();
        let Some(Ok(Value::Array(tasks))) = stream.next() else { continue };
        let rest = args[stream.byte_offset()..].trim_start();
        let Some(rest) = rest.strip_prefix(',') else { continue };
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let Some(Ok(Value::String(token))) = stream.next() else { continue };
        let rest = rest[stream.byte_offset()..].trim_start();
        let Some(rest) = rest.strip_prefix(',') else { continue };
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let Some(Ok(Value::String(p))) = stream.next() else { continue };
        if p == prefix && !token.is_empty() && !tasks.is_empty() && tasks.iter().all(|t| t["ty"].is_string()) {
            found = Some((tasks, token));
        }
    }
    found
}

/// The two characters that make SHA-256(base + them) equal `target_hex`.
fn solve_pow(base: &str, target_hex: &str) -> Option<String> {
    let target = (0..target_hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(target_hex.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let mut buf = base.as_bytes().to_vec();
    buf.extend_from_slice(b"..");
    let n = buf.len();
    for &a in ALPHABET {
        for &b in ALPHABET {
            buf[n - 2] = a;
            buf[n - 1] = b;
            if ring::digest::digest(&ring::digest::SHA256, &buf).as_ref() == target.as_slice() {
                return Some(String::from_utf8_lossy(&buf[n - 2..]).into_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_of_work_finds_the_suffix() {
        let target = ring::digest::digest(&ring::digest::SHA256, b"abcXy");
        let hex: String = target.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(solve_pow("abc", &hex).as_deref(), Some("Xy"));
        assert_eq!(solve_pow("abc", "00"), None);
    }

    #[test]
    fn the_init_call_for_the_page_prefix_is_read() {
        let script = r#"x.init([1],"a","/other");foo();init([{"ty":"pat","data":{}}], "tok1", "/_fs-ch-AB12")"#;
        let (tasks, token) = parse_init(script, "/_fs-ch-AB12").unwrap();
        assert_eq!(token, "tok1");
        assert_eq!(tasks[0]["ty"], "pat");
        assert!(parse_init(script, "/_fs-ch-zz").is_none());
    }

    #[test]
    fn the_prefix_is_found_on_the_page() {
        assert_eq!(challenge_prefix("<script src=\"/_fs-ch-1T2b/script.js\">").as_deref(), Some("/_fs-ch-1T2b"));
        assert_eq!(challenge_prefix("nothing"), None);
    }
}
