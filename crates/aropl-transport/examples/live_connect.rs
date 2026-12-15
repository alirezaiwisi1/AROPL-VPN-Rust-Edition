//! Ask a real Mozilla proxy for a tunnel with no pass, and print what it says.
//!
//! The one check the unit tests cannot make: the CONNECT on the wire, from
//! this TLS stack, to a real edge. A refusal naming the credential means the
//! request arrived and was understood; the shape is right and only the pass is
//! missing.
//!
//! Run with `cargo run -p aropl-transport --example live_connect -- host:port target`.

use aropl_transport::h2tunnel::H2Session;
use std::time::Duration;

fn main() {
    let mut args = std::env::args().skip(1);
    let proxy = args
        .next()
        .unwrap_or_else(|| "vpn.mozilla.org:443".to_string());
    let target = args
        .next()
        .unwrap_or_else(|| "example.com:443".to_string());
    let (host, port) = proxy.rsplit_once(':').unwrap();
    let io = match aropl_transport::tunnel_io(host, port.parse().unwrap()) {
        Ok(io) => io,
        Err(e) => {
            println!("{proxy}: TLS failed: {e}");
            return;
        }
    };
    let session = match H2Session::over(Box::new(io), &proxy, "not-a-real-pass", None) {
        Ok(s) => s,
        Err(e) => {
            println!("{proxy}: HTTP/2 failed: {e}");
            return;
        }
    };
    println!("{proxy}: HTTP/2 session open");
    match session.open(&target, Duration::from_secs(20)) {
        Ok(_) => println!("CONNECT {target}: opened (unexpected with no pass)"),
        Err(e) => println!("CONNECT {target}: {e}"),
    }
}
