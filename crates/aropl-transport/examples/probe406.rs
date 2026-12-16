//! Live check of the sign-in path without an account: an unknown email must
//! reach FxA's own answer (errno 102), past Fastly's 406; a fake token must
//! reach Guardian's own 401.
fn main() {
    match aropl_transport::fxa::login("nobody-aropl-probe@example.com", "not-a-password") {
        Ok(_) => println!("signed in (unexpected)"),
        Err(e) => println!("status={} errno={} {e}", e.status(), e.errno()),
    }
    // Guardian with a fake token must answer 401 itself, not Fastly's 406.
    match aropl_transport::guardian::proxy_pass("https://vpn.mozilla.org", "not-a-token") {
        Ok(_) => println!("pass (unexpected)"),
        Err(e) => println!("guardian status={} {e}", e.status()),
    }
}
