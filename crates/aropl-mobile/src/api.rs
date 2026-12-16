//! The core's local HTTP API on loopback, which the Flutter app talks to
//! (app/lib/core/core_api.dart; the original's core/doc/DASHBOARD.md). Every
//! request carries the token from `local-api.token` in `X-Local-Token`.
//!
//! What Phase 1 has not ported answers 501 with "not ported yet", so the app
//! shows an error rather than a pretend success.

use crate::daemon::{account_json, Daemon};
use crate::{backup, signin, util};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

/// A backup upload is the largest body (base64 of a zip).
const MAX_BODY: usize = 64 << 20;

pub struct Reply {
    pub status: u16,
    pub body: Value,
}

fn ok(body: Value) -> Reply {
    Reply { status: 200, body }
}

fn err(status: u16, message: impl Into<String>) -> Reply {
    Reply { status, body: json!({ "error": message.into() }) }
}

fn not_ported(what: &str) -> Reply {
    err(501, format!("{what}: not ported yet to the Rust engine"))
}

/// Bind on loopback and serve on a thread; returns "127.0.0.1:port".
pub fn serve(d: Arc<Daemon>) -> std::io::Result<String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?.to_string();
    std::thread::Builder::new().name("api".into()).spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            if crate::current().map_or(true, |c| !Arc::ptr_eq(&c, &d)) {
                // This daemon was stopped: its API ends with it.
                break;
            }
            let d = d.clone();
            let _ = std::thread::Builder::new().name("api-conn".into()).spawn(move || {
                let _ = handle(&d, stream);
            });
        }
    })?;
    Ok(addr)
}

fn handle(d: &Arc<Daemon>, stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string());
    let (mut token, mut length, mut chunked) = (String::new(), 0usize, false);
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "x-local-token" => token = v.trim().to_string(),
                "content-length" => length = v.trim().parse().unwrap_or(0),
                // Dart's HttpClient sends a body without Content-Length chunked.
                "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                _ => {}
            }
        }
    }
    let body = if chunked {
        read_chunked(&mut reader)?
    } else if length <= MAX_BODY {
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body)?;
        Some(body)
    } else {
        None
    };
    let reply = if let Some(body) = body {
        if !constant_eq(token.as_bytes(), d.token.as_bytes()) {
            err(401, "missing or wrong local token")
        } else {
            let json: Value = if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap_or(Value::Null) };
            let (path, query) = target.split_once('?').unwrap_or((&target, ""));
            route(d, &method, path, query, &json)
        }
    } else {
        err(413, "the request is too large")
    };
    let text = reply.body.to_string();
    let mut out = stream;
    write!(
        out,
        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.status,
        text.len(),
        text
    )?;
    out.flush()
}

/// A chunked request body; None when it passes MAX_BODY.
fn read_chunked(r: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        r.read_line(&mut size)?;
        let size = usize::from_str_radix(size.trim().split(';').next().unwrap_or("0"), 16)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        if size == 0 {
            // Trailers end with an empty line.
            loop {
                let mut line = String::new();
                if r.read_line(&mut line)? == 0 || line.trim().is_empty() {
                    return Ok(Some(body));
                }
            }
        }
        if body.len() + size > MAX_BODY {
            return Ok(None);
        }
        let start = body.len();
        body.resize(start + size, 0);
        r.read_exact(&mut body[start..])?;
        let mut crlf = [0u8; 2];
        r.read_exact(&mut crlf)?;
    }
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn route(d: &Arc<Daemon>, method: &str, path: &str, query: &str, body: &Value) -> Reply {
    let seg: Vec<String> = path.trim_matches('/').split('/').map(percent_decode).collect();
    let seg: Vec<&str> = seg.iter().map(String::as_str).collect();
    match (method, seg.as_slice()) {
        ("GET", ["api", "status"]) => ok(status(d)),
        ("GET", ["api", "accounts"]) => ok(accounts(d)),
        ("POST", ["api", "accounts", "order"]) => {
            let ids: Vec<String> = body["ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
            done(d.set_order(&ids))
        }
        ("POST", ["api", "accounts", id, "activate"]) => done(d.activate(id)),
        ("POST", ["api", "accounts", id, "enabled"]) => done(d.set_enabled(id, body["enabled"].as_bool().unwrap_or(true))),
        ("POST", ["api", "accounts", _, "refresh"]) => not_ported("Refreshing an account's usage"),
        ("DELETE", ["api", "accounts", id]) => done(d.remove_account(id)),

        ("POST", ["api", "signin"]) => {
            if body["account_id"].is_string() {
                // The original signs in again with a stored password; this
                // engine stores none, so the person types it.
                return err(409, "no stored password for this account; sign in with the password");
            }
            let (email, password) = (body["email"].as_str().unwrap_or_default(), body["password"].as_str().unwrap_or_default());
            if email.trim().is_empty() || password.is_empty() {
                return err(400, "email and password are required");
            }
            ok(signin::start(d, email, password))
        }
        ("POST", ["api", "signin", "browser"]) => {
            let (email, token) = (body["email"].as_str().unwrap_or_default(), body["session_token"].as_str().unwrap_or_default());
            if token.is_empty() {
                return err(400, "session_token is required");
            }
            ok(signin::start_browser(d, email, token))
        }
        (_, ["api", "signin", "browser", "proxy"]) => not_ported("The browser sign-in's proxy"),
        ("GET", ["api", "signin", id]) => match d.signins.get(id) {
            Some(s) => ok(s.view()),
            None => err(404, "no such sign-in"),
        },
        ("POST", ["api", "signin", id]) => match d.signins.get(id) {
            Some(s) => match s.answer(body["value"].as_str().unwrap_or_default()) {
                Ok(()) => ok(s.view()),
                Err(e) => err(409, e),
            },
            None => err(404, "no such sign-in"),
        },
        ("DELETE", ["api", "signin", id]) => match d.signins.get(id) {
            Some(s) => {
                s.cancel();
                ok(json!({}))
            }
            None => err(404, "no such sign-in"),
        },

        ("GET", ["api", "settings"]) => ok(json!({ "config": d.raw_config() })),
        ("PUT", ["api", "settings"]) => {
            if !body["config"].is_object() {
                return err(400, "config must be an object");
            }
            // The accounts are the engine's, not the form's: a stale form
            // must not drop one.
            let mut cfg = body["config"].clone();
            cfg["accounts"]["order"] = d.raw_config()["accounts"]["order"].clone();
            done(d.save_raw_config(&cfg).and_then(|()| d.rebuild_engine()))
        }
        ("POST", ["api", "settings", "reset"]) => {
            let mut cfg = serde_json::to_value(aropl_core::config::Config::default()).unwrap_or(json!({}));
            let old = d.raw_config();
            cfg["accounts"] = old["accounts"].clone();
            cfg["proxy"]["country"] = old["proxy"]["country"].clone();
            done(d.save_raw_config(&cfg).and_then(|()| d.rebuild_engine()))
        }

        ("POST", ["api", "power"]) => {
            if body["on"].as_bool() == Some(true) {
                d.connect();
            } else {
                d.set_on(false);
            }
            ok(json!({}))
        }
        ("POST", ["api", "retry"]) => {
            d.connect();
            ok(json!({}))
        }
        ("POST", ["api", "test"]) => {
            if !d.st.lock().unwrap().on {
                return err(409, "the proxy is off");
            }
            let test = match d.test() {
                Ok(t) => t,
                Err((code, why)) => json!({ "at": util::rfc3339(util::now()), "ok": false, "error": why, "error_code": code }),
            };
            let mut st = d.st.lock().unwrap();
            st.confirmed = test["ok"] == true;
            st.last_test = Some(test.clone());
            ok(test)
        }

        ("GET", ["api", "locations"]) => {
            if d.countries().is_empty() {
                let _ = d.refresh_servers();
            }
            ok(locations(d))
        }
        ("POST", ["api", "location"]) => done(d.set_location(body["country"].as_str().unwrap_or_default())),
        ("POST", ["api", "locations", "ping"]) => not_ported("The delay test"),
        ("POST", ["api", "delay"]) => not_ported("The delay test"),

        ("GET", ["api", "logs"]) => {
            let after = query.split('&').find_map(|kv| kv.strip_prefix("after=")).and_then(|v| v.parse().ok()).unwrap_or(0);
            ok(util::log_after(after))
        }
        ("GET" | "DELETE", ["api", "usage"]) => ok(json!({ "days": [] })),
        ("GET", ["api", "warp"]) => ok(json!({ "available": false, "lines": ["WARP: not ported yet to the Rust engine (Phase 2)"] })),
        ("GET", ["api", "routing"]) => ok(json!({ "enabled": false, "error": "Routing: not ported yet to the Rust engine" })),
        ("GET", ["api", "connections"]) | ("DELETE", ["api", "connections"]) => ok(json!({ "connections": [] })),

        ("POST", ["api", "backup", "inspect"]) => match backup::read(d, body) {
            Ok(v) => ok(v),
            Err(e) => err(400, e),
        },
        ("POST", ["api", "backup", "import"]) => match backup::import(d, body) {
            Ok(v) => ok(v),
            Err(e) => err(400, e),
        },
        ("GET", ["api", "backup"]) => not_ported("Exporting a backup"),

        (_, ["api", ..]) => not_ported(&format!("{method} {path}")),
        _ => err(404, "not found"),
    }
}

fn done(r: Result<(), String>) -> Reply {
    match r {
        Ok(()) => ok(json!({})),
        Err(e) => err(400, e),
    }
}

fn accounts(d: &Daemon) -> Value {
    let active = d.engine().and_then(|e| e.active_account()).map(|a| a.id);
    let list: Vec<Value> = d
        .accounts()
        .iter()
        .enumerate()
        .map(|(i, (a, enabled))| account_json(a, *enabled, i + 1, active.as_deref() == Some(a.id.as_str())))
        .collect();
    json!({ "accounts": list, "switch_threshold_percent": aropl_core::config::DEFAULT_SWITCH_THRESHOLD_PERCENT })
}

fn country_name(d: &Daemon, code: &str) -> String {
    d.countries().iter().find(|c| c.code.eq_ignore_ascii_case(code)).map(|c| c.name.clone()).unwrap_or_default()
}

fn locations(d: &Daemon) -> Value {
    let list: Vec<Value> = d
        .countries()
        .iter()
        .map(|c| {
            let city = c.cities.first().map(|c| c.name.clone()).unwrap_or_default();
            json!({
                "code": c.code, "name": c.name, "city": city,
                "server": aropl_core::serverlist::endpoints(c).first().cloned().unwrap_or_default(),
                "recommended": c.code == aropl_core::serverlist::RECOMMENDED_COUNTRY_CODE,
            })
        })
        .collect();
    json!({ "locations": list, "pinged_at": null })
}

/// `GET /api/status` (models.dart, CoreStatus.fromJson).
fn status(d: &Daemon) -> Value {
    let list = d.accounts();
    let ready = list.iter().filter(|(a, e)| *e && a.status == aropl_core::accounts::Status::Ready).count();
    let engine = d.engine();
    let active = engine.as_ref().and_then(|e| e.active_account());
    let connected = engine.as_ref().and_then(|e| e.connected());
    let selection = d.selection();
    let st = d.st.lock().unwrap();
    let (phase, code, message) = if !st.on {
        ("off", "", "Off")
    } else if list.iter().all(|(_, e)| !e) {
        ("waiting", "no_accounts", "No Firefox account is signed in")
    } else if st.pending {
        ("starting", "", "Connecting to Mozilla")
    } else {
        ("running", "", "Running")
    };
    let proxy = connected.as_ref().filter(|_| st.on).map(|c| {
        json!({
            "listen": "", "upstream": c.server, "transport": c.transport,
            "country_code": selection, "country_name": country_name(d, &selection),
            "started_at": util::rfc3339(st.started_at), "login_required": false,
        })
    });
    json!({
        "state": { "phase": phase, "code": code, "message": message, "since": util::rfc3339(st.started_at.max(1)) },
        "proxy": proxy,
        "active_account": active.as_ref().map(|a| account_json(a, true, 1, true)),
        "exit": if st.confirmed { st.exit.clone().unwrap_or(Value::Null) } else { Value::Null },
        "last_test": st.last_test.clone(),
        "traffic": { "up": 0, "down": 0 },
        "pass": connected.as_ref().map(|c| json!({
            "proxy_pass_expires_at": util::rfc3339(c.expires_at),
            "seconds_until_expiry": (c.expires_at - util::now()).max(0),
        })),
        "notices": [],
        "accounts": { "total": list.len(), "ready": ready },
        "switch_threshold_percent": aropl_core::config::DEFAULT_SWITCH_THRESHOLD_PERCENT,
        "version": crate::VERSION,
        "can_exit": false,
        "system_proxy": "clear",
        "system_proxy_supported": false,
        "tun_supported": false,
        "connect_pending": st.pending,
        "connect_failure": st.failure,
        "selection": selection,
        "selection_name": if selection.is_empty() { "Recommended".to_string() } else { country_name(d, &selection) },
        "no_network": st.no_network,
        "network_changed_at": util::time_or_null(Some(st.network_changed_at)),
        "warp": { "available": false },
        "confirmed": st.confirmed,
        "data_dir": d.dir.to_string_lossy(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon() -> Arc<Daemon> {
        let dir = std::env::temp_dir().join(format!("aropl-api-{}-{}", std::process::id(), util::random_u32()));
        Daemon::new(&dir).unwrap()
    }

    #[test]
    fn status_off_and_waiting_for_an_account() {
        let d = daemon();
        let s = route(&d, "GET", "/api/status", "", &Value::Null).body;
        assert_eq!(s["state"]["phase"], "off");
        assert_eq!(s["confirmed"], false);
        d.set_on(true);
        let s = route(&d, "GET", "/api/status", "", &Value::Null).body;
        assert_eq!(s["state"]["code"], "no_accounts");
    }

    #[test]
    fn unported_features_say_so() {
        let d = daemon();
        let r = route(&d, "POST", "/api/warp/test", "", &json!({}));
        assert_eq!(r.status, 501);
        assert!(r.body["error"].as_str().unwrap().contains("not ported yet"));
    }

    #[test]
    fn settings_round_trip_keeps_the_accounts() {
        let d = daemon();
        d.add_account("a@example.com", "", "r", "", 0, 0).unwrap();
        let mut cfg = route(&d, "GET", "/api/settings", "", &Value::Null).body["config"].clone();
        cfg["accounts"]["order"] = json!([]);
        assert_eq!(route(&d, "PUT", "/api/settings", "", &json!({ "config": cfg })).status, 200);
        assert_eq!(d.accounts().len(), 1);
        assert_eq!(route(&d, "GET", "/api/accounts", "", &Value::Null).body["accounts"][0]["email"], "a@example.com");
    }

    #[test]
    fn chunked_bodies_are_read() {
        let mut r = std::io::Cursor::new(b"6\r\n{\"a\":1\r\n1\r\n}\r\n0\r\n\r\n".to_vec());
        assert_eq!(read_chunked(&mut r).unwrap().unwrap(), b"{\"a\":1}");
    }

    #[test]
    fn paths_are_percent_decoded() {
        assert_eq!(percent_decode("a%2Fb%20c"), "a/b c");
        assert_eq!(percent_decode("100%"), "100%");
    }
}
