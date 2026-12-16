//! Live check of the daemon on a computer: the server list loads, and a
//! sign-in with an unknown email reaches Mozilla's own "no account" answer.
//! `cargo run -p aropl-mobile --example live_daemon`
use serde_json::{json, Value};
fn main() {
    let dir = std::env::temp_dir().join("aropl-live-daemon");
    aropl_mobile::start(dir.to_str().unwrap(), false).unwrap();
    let d = aropl_mobile::current().unwrap();
    let r = |m: &str, p: &str, b: Value| aropl_mobile::api::route(&d, m, p, "", &b).body;
    let locs = r("GET", "/api/locations", Value::Null);
    println!("locations: {}", locs["locations"].as_array().map_or(0, |a| a.len()));
    println!("recommended servers: {:?}", d.servers_for(""));
    let s = r("POST", "/api/signin", json!({"email": "nobody-aropl-probe@example.com", "password": "x"}));
    let id = s["id"].as_str().unwrap().to_string();
    for _ in 0..60 {
        let v = r("GET", &format!("/api/signin/{id}"), Value::Null);
        if v["step"] != "working" { println!("sign-in: {v}"); break; }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    d.connect();
    std::thread::sleep(std::time::Duration::from_secs(2));
    println!("status after connect: phase={} failure={} confirmed={}", r("GET", "/api/status", Value::Null)["state"]["phase"], r("GET", "/api/status", Value::Null)["connect_failure"], r("GET", "/api/status", Value::Null)["confirmed"]);
    aropl_mobile::stop();
}
