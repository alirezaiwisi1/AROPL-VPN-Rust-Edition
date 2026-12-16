//! Live check of the HTTP/2 CONNECT path to a Mozilla proxy with a fake pass:
//! the proxy must answer the CONNECT itself (an auth refusal), which proves
//! TLS, ALPN h2 and the request shape reach it.
fn main() {
    let server = std::env::args().nth(1).unwrap_or_else(|| "lime121.m1.fastly-masque.net:2499".into());
    let (host, port) = server.rsplit_once(':').unwrap();
    let io = aropl_transport::tunnel_io(host, port.parse().unwrap()).expect("tls");
    let s = aropl_transport::h2tunnel::H2Session::over(Box::new(io), &server, "not-a-pass", None).expect("h2");
    match s.open("example.com:443", std::time::Duration::from_secs(15)) {
        Ok(_) => println!("opened (unexpected)"),
        Err(e) => println!("refused as expected: status={} {e}", e.status()),
    }
}
