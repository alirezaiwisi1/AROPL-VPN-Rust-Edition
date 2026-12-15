//! Ask a real Mozilla edge for an HTTP/1.1 tunnel with no pass.
//!
//! Run with `cargo run -p aropl-transport --example live_h1 -- host:port target`.

use aropl_transport::h1tunnel::H1Session;
use std::time::Duration;

fn main() {
    let mut args = std::env::args().skip(1);
    let proxy = args.next().unwrap_or_else(|| "vpn.mozilla.org:443".into());
    let target = args.next().unwrap_or_else(|| "example.com:443".into());
    let (host, port) = proxy.rsplit_once(':').unwrap();
    let mut session = H1Session::new(host, port.parse().unwrap(), "not-a-real-pass", Duration::from_secs(20));
    println!("{proxy}: HTTP/1.1 CONNECT {target}");
    match session.open(&target) {
        Ok(_) => println!("opened (unexpected with no pass)"),
        Err(e) => println!("{e}"),
    }
}
