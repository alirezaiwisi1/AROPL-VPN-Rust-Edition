//! Resolving the names the program connects to itself: DNS over HTTPS, DNS
//! over TLS, or plain DNS, queried at the same time with the first answer
//! winning, then the system resolver if every server fails.
//!
//! The transports that need TLS (DoH, DoT) are injected: this crate stays
//! free of a TLS stack so it builds and tests anywhere, and the networking
//! crate supplies the connection.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// The port DNS over TLS listens on.
pub const DOT_PORT: u16 = 853;
/// The port plain DNS listens on.
pub const DNS_PORT: u16 = 53;
/// The path a DoH URL without one gets.
pub const DOH_PATH: &str = "/dns-query";

const QUERY_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, PartialEq)]
pub enum ServerSpec {
    /// `https://host/dns-query`.
    Doh { url: String, host: String },
    /// `tls://host[:port]`.
    Dot { host: String, port: u16 },
    /// `udp://ip[:port]`, `tcp://ip[:port]`, or a bare `ip[:port]`.
    Plain { tcp: bool, host: String, port: u16 },
}

/// Split "host", "host:port", "[v6]", or "[v6]:port".
fn host_port(s: &str, default_port: u16) -> Result<(String, u16), String> {
    let s = s.trim().trim_end_matches('/');
    if s.is_empty() {
        return Err("empty address".into());
    }
    if let Some((host, port)) = super::config::split_host_port(s) {
        return Ok((host, port));
    }
    let bare = s.trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<IpAddr>().is_ok() {
        return Ok((bare.to_string(), default_port));
    }
    if s.contains(':') {
        return Err("bad host:port".into());
    }
    Ok((s.to_string(), default_port))
}

/// Read one server specification.
pub fn parse_server(spec: &str) -> Result<ServerSpec, String> {
    let lower = spec.to_lowercase();
    if lower.starts_with("https://") {
        let rest = &spec["https://".len()..];
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let host = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
        let host = host.split(':').next().unwrap_or("");
        if host.is_empty() {
            return Err(format!("invalid DNS-over-HTTPS URL {spec:?}"));
        }
        let path = if path.is_empty() || path == "/" {
            DOH_PATH
        } else {
            path
        };
        return Ok(ServerSpec::Doh {
            url: format!("https://{authority}{path}"),
            host: host.to_string(),
        });
    }
    if let Some(rest) = lower.strip_prefix("tls://") {
        let (host, port) = host_port(rest, DOT_PORT)
            .map_err(|e| format!("invalid DNS-over-TLS server {spec:?}: {e}"))?;
        return Ok(ServerSpec::Dot { host, port });
    }
    for (prefix, tcp) in [("udp://", false), ("tcp://", true)] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let (host, port) = host_port(rest, DNS_PORT)
                .map_err(|e| format!("invalid DNS server {spec:?}: {e}"))?;
            if host.parse::<IpAddr>().is_err() {
                return Err(format!("DNS server {spec:?} must be an IP address"));
            }
            return Ok(ServerSpec::Plain { tcp, host, port });
        }
    }
    if spec.contains("://") {
        return Err(format!(
            "unsupported DNS server {spec:?} (use https://, tls://, udp://, or an IP address)"
        ));
    }
    let (host, port) =
        host_port(spec, DNS_PORT).map_err(|e| format!("invalid DNS server {spec:?}: {e}"))?;
    if host.parse::<IpAddr>().is_err() {
        return Err(format!("DNS server {spec:?} must be an IP address or a URL"));
    }
    Ok(ServerSpec::Plain {
        tcp: false,
        host,
        port,
    })
}

/// Report the first server specification that cannot be read.
pub fn validate_servers(specs: &[String]) -> Result<(), String> {
    for s in specs {
        parse_server(s)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- DNS wire

const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;
const CLASS_IN: u16 = 1;

/// Encode a query for A (or AAAA) records; the ID is 0, as RFC 8484 wants.
pub fn encode_query(name: &str, want_v6: bool) -> Result<Vec<u8>, String> {
    let name = name.trim().trim_end_matches('.');
    if name.is_empty() || name.len() > 253 {
        return Err(format!("{name:?} is not a DNS name"));
    }
    let mut out = Vec::with_capacity(32 + name.len());
    out.extend_from_slice(&[0, 0]); // ID
    out.extend_from_slice(&[0x01, 0x00]); // RD
    out.extend_from_slice(&[0, 1]); // QDCOUNT
    out.extend_from_slice(&[0, 0]); // ANCOUNT
    out.extend_from_slice(&[0, 0]); // NSCOUNT
    out.extend_from_slice(&[0, 0]); // ARCOUNT
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(format!("{name:?} is not a DNS name"));
        }
        if !label.bytes().all(|b| b.is_ascii()) {
            return Err(format!("{name:?} is not a DNS name"));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&(if want_v6 { TYPE_AAAA } else { TYPE_A }).to_be_bytes());
    out.extend_from_slice(&CLASS_IN.to_be_bytes());
    Ok(out)
}

fn read_name(msg: &[u8], mut pos: usize) -> Result<(String, usize), String> {
    let mut name = String::new();
    let mut jumped = false;
    let mut end = pos;
    let mut hops = 0;
    loop {
        if hops > 32 {
            return Err("name compression loop".into());
        }
        hops += 1;
        let len = *msg.get(pos).ok_or("truncated name")? as usize;
        if len == 0 {
            pos += 1;
            if !jumped {
                end = pos;
            }
            break;
        }
        if len & 0xc0 == 0xc0 {
            let low = *msg.get(pos + 1).ok_or("truncated pointer")? as usize;
            let target = ((len & 0x3f) << 8) | low;
            if !jumped {
                end = pos + 2;
                jumped = true;
            }
            pos = target;
            continue;
        }
        let label = msg.get(pos + 1..pos + 1 + len).ok_or("truncated label")?;
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(label));
        pos += 1 + len;
        if !jumped {
            end = pos;
        }
    }
    Ok((name, end))
}

/// The addresses and the smallest TTL of an answer to an A or AAAA query.
pub fn parse_answer(msg: &[u8], want_v6: bool) -> Result<(Vec<IpAddr>, u32), String> {
    if msg.len() < 12 {
        return Err("truncated DNS header".into());
    }
    let flags = u16::from_be_bytes([msg[2], msg[3]]);
    if flags & 0x8000 == 0 {
        return Err("not a response".into());
    }
    let rcode = flags & 0x000f;
    if rcode == 3 {
        return Ok((Vec::new(), 0)); // NXDOMAIN: no addresses, no error
    }
    if rcode != 0 {
        return Err(format!("DNS error rcode {rcode}"));
    }
    let qd = u16::from_be_bytes([msg[4], msg[5]]) as usize;
    let an = u16::from_be_bytes([msg[6], msg[7]]) as usize;
    let mut pos = 12;
    for _ in 0..qd {
        let (_, next) = read_name(msg, pos)?;
        pos = next + 4;
    }
    let mut addrs = Vec::new();
    let mut ttl = u32::MAX;
    for _ in 0..an {
        let (_, next) = read_name(msg, pos)?;
        pos = next;
        let fixed = msg.get(pos..pos + 10).ok_or("truncated answer")?;
        let rtype = u16::from_be_bytes([fixed[0], fixed[1]]);
        let answer_ttl = u32::from_be_bytes([fixed[4], fixed[5], fixed[6], fixed[7]]);
        let rdlen = u16::from_be_bytes([fixed[8], fixed[9]]) as usize;
        pos += 10;
        let rdata = msg.get(pos..pos + rdlen).ok_or("truncated rdata")?;
        pos += rdlen;
        match (rtype, want_v6, rdlen) {
            (TYPE_A, false, 4) => {
                addrs.push(IpAddr::V4(Ipv4Addr::new(
                    rdata[0], rdata[1], rdata[2], rdata[3],
                )));
                ttl = ttl.min(answer_ttl);
            }
            (TYPE_AAAA, true, 16) => {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(rdata);
                addrs.push(IpAddr::V6(Ipv6Addr::from(octets)));
                ttl = ttl.min(answer_ttl);
            }
            _ => {}
        }
    }
    if addrs.is_empty() {
        return Ok((addrs, 0));
    }
    Ok((addrs, ttl))
}

// ------------------------------------------------------------- transports

/// What a TLS transport must provide: the bytes of a DNS message exchange
/// over an established, authenticated connection.
pub trait TlsTransport: Send + Sync {
    /// POST `body` to `url` (DoH) and return the response body.
    fn post_doh(&self, url: &str, body: &[u8], timeout: Duration) -> Result<Vec<u8>, String>;
    /// Send the two-byte length prefix and `body` to `host:port` over TLS
    /// and return the answer (DoT).
    fn exchange_dot(
        &self,
        host: &str,
        port: u16,
        body: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, String>;
}

/// A resolver over the configured servers.
pub struct Resolver<'a> {
    specs: Vec<ServerSpec>,
    fallback_to_system: bool,
    tls: Option<&'a dyn TlsTransport>,
}

impl<'a> Resolver<'a> {
    pub fn new(
        servers: &[String],
        fallback_to_system: bool,
        tls: Option<&'a dyn TlsTransport>,
    ) -> Result<Self, String> {
        let mut specs = Vec::with_capacity(servers.len());
        for s in servers {
            specs.push(parse_server(s)?);
        }
        Ok(Resolver {
            specs,
            fallback_to_system,
            tls,
        })
    }

    /// The configured servers, parsed.
    pub fn specs(&self) -> &[ServerSpec] {
        &self.specs
    }

    /// Look `host` up, asking every server at once; the first answer wins,
    /// then the system resolver if it is allowed to.
    pub fn lookup(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        if self.specs.is_empty() {
            return self.system_lookup(host);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            for spec in &self.specs {
                let tx = tx.clone();
                let host = host.to_string();
                scope.spawn(move || {
                    let result = self.query(spec, &host, false);
                    let _ = tx.send(result);
                });
            }
        });
        let mut last_error = String::from("no DNS server answered");
        for _ in 0..self.specs.len() {
            match rx.recv_timeout(QUERY_TIMEOUT + Duration::from_secs(1)) {
                Ok(Ok(addrs)) if !addrs.is_empty() => return Ok(addrs),
                Ok(Ok(_)) => last_error = format!("no addresses for {host}"),
                Ok(Err(e)) => last_error = e,
                Err(_) => break,
            }
        }
        if self.fallback_to_system {
            if let Ok(addrs) = self.system_lookup(host) {
                if !addrs.is_empty() {
                    return Ok(addrs);
                }
            }
        }
        Err(last_error)
    }

    fn query(&self, spec: &ServerSpec, host: &str, want_v6: bool) -> Result<Vec<IpAddr>, String> {
        let query = encode_query(host, want_v6)?;
        let answer = match spec {
            ServerSpec::Doh { url, .. } => {
                let tls = self.tls.ok_or("no HTTPS transport for DNS-over-HTTPS")?;
                tls.post_doh(url, &query, QUERY_TIMEOUT)
                    .map_err(|e| format!("DoH {url}: {e}"))?
            }
            ServerSpec::Dot { host, port } => {
                let tls = self.tls.ok_or("no TLS transport for DNS-over-TLS")?;
                tls.exchange_dot(host, *port, &query, QUERY_TIMEOUT)
                    .map_err(|e| format!("DoT {host}:{port}: {e}"))?
            }
            ServerSpec::Plain { tcp, host, port } => plain_query(*tcp, host, *port, &query)?,
        };
        let (addrs, _ttl) = parse_answer(&answer, want_v6)?;
        Ok(addrs)
    }

    /// The system resolver: the first `nameserver` in /etc/resolv.conf, or
    /// the platform's own lookup when there is none.
    fn system_lookup(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let mut last = String::from("the system resolver failed");
        for host_addr in system_nameservers() {
            match plain_query(false, &host_addr.to_string(), host_addr.port(), &encode_query(host, false)?) {
                Ok(answer) => match parse_answer(&answer, false) {
                    Ok((addrs, _)) if !addrs.is_empty() => return Ok(addrs),
                    Ok(_) => last = format!("no addresses for {host}"),
                    Err(e) => last = e,
                },
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

fn system_nameservers() -> Vec<SocketAddr> {
    let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line.strip_prefix("nameserver")?.trim();
            let ip: IpAddr = rest.split_whitespace().next()?.parse().ok()?;
            Some(SocketAddr::new(ip, DNS_PORT))
        })
        .collect()
}

fn plain_query(tcp: bool, host: &str, port: u16, query: &[u8]) -> Result<Vec<u8>, String> {
    let addr: IpAddr = host
        .trim_matches(['[', ']'])
        .parse()
        .map_err(|_| format!("{host:?} is not an IP address"))?;
    let remote = SocketAddr::new(addr, port);
    if tcp {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect_timeout(&remote, QUERY_TIMEOUT)
            .map_err(|e| format!("{remote}: {e}"))?;
        stream.set_read_timeout(Some(QUERY_TIMEOUT)).ok();
        let mut framed = Vec::with_capacity(query.len() + 2);
        framed.extend_from_slice(&(query.len() as u16).to_be_bytes());
        framed.extend_from_slice(query);
        stream.write_all(&framed).map_err(|e| e.to_string())?;
        let mut len = [0u8; 2];
        stream.read_exact(&mut len).map_err(|e| e.to_string())?;
        let mut body = vec![0u8; u16::from_be_bytes(len) as usize];
        stream.read_exact(&mut body).map_err(|e| e.to_string())?;
        return Ok(body);
    }
    let bind: SocketAddr = if addr.is_ipv4() {
        "0.0.0.0:0".parse().unwrap()
    } else {
        "[::]:0".parse().unwrap()
    };
    let socket = UdpSocket::bind(bind).map_err(|e| e.to_string())?;
    socket
        .set_read_timeout(Some(QUERY_TIMEOUT))
        .map_err(|e| e.to_string())?;
    socket.connect(remote).map_err(|e| e.to_string())?;
    let started = Instant::now();
    socket.send(query).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 4096];
    loop {
        match socket.recv(&mut buf) {
            Ok(n) => return Ok(buf[..n].to_vec()),
            Err(e) if started.elapsed() < QUERY_TIMEOUT => return Err(e.to_string()),
            Err(e) => return Err(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_server_form() {
        assert_eq!(
            parse_server("https://1.1.1.1").unwrap(),
            ServerSpec::Doh {
                url: "https://1.1.1.1/dns-query".into(),
                host: "1.1.1.1".into()
            }
        );
        assert_eq!(
            parse_server("https://dns.google/dns-query").unwrap(),
            ServerSpec::Doh {
                url: "https://dns.google/dns-query".into(),
                host: "dns.google".into()
            }
        );
        assert_eq!(
            parse_server("tls://9.9.9.9").unwrap(),
            ServerSpec::Dot {
                host: "9.9.9.9".into(),
                port: 853
            }
        );
        assert_eq!(
            parse_server("8.8.8.8:5353").unwrap(),
            ServerSpec::Plain {
                tcp: false,
                host: "8.8.8.8".into(),
                port: 5353
            }
        );
        assert!(parse_server("https://").is_err());
        assert!(parse_server("smtp://1.1.1.1").is_err());
        assert!(parse_server("dns.example").is_err());
        assert!(validate_servers(&crate::config::default_dns_servers()).is_ok());
    }

    #[test]
    fn encodes_a_query() {
        let q = encode_query("example.com", false).unwrap();
        assert_eq!(&q[..2], &[0, 0]);
        assert_eq!(u16::from_be_bytes([q[4], q[5]]), 1);
        assert_eq!(q[12], 7);
        assert_eq!(&q[13..20], b"example");
        assert_eq!(q[20], 3);
        assert_eq!(&q[21..24], b"com");
        assert_eq!(q[24], 0, "the root label ends the name");
        assert_eq!(u16::from_be_bytes([q[q.len() - 4], q[q.len() - 3]]), TYPE_A);
    }

    /// A response built by hand: header, question, one answer with a
    /// compression pointer back to the question.
    fn canned_response(name: &str, addr: [u8; 4]) -> Vec<u8> {
        let mut q = encode_query(name, false).unwrap();
        q[2] = 0x81; // response, RD
        q[3] = 0x80; // RA, rcode 0
        q[6] = 0;
        q[7] = 1; // ANCOUNT = 1
        let question_end = q.len();
        // answer: pointer to offset 12
        q.extend_from_slice(&[0xc0, 0x0c]);
        q.extend_from_slice(&TYPE_A.to_be_bytes());
        q.extend_from_slice(&CLASS_IN.to_be_bytes());
        q.extend_from_slice(&300u32.to_be_bytes());
        q.extend_from_slice(&4u16.to_be_bytes());
        q.extend_from_slice(&addr);
        assert!(question_end < q.len());
        q
    }

    #[test]
    fn parses_an_a_answer() {
        let msg = canned_response("example.com", [93, 184, 216, 34]);
        let (addrs, ttl) = parse_answer(&msg, false).unwrap();
        assert_eq!(addrs, vec!["93.184.216.34".parse::<IpAddr>().unwrap()]);
        assert_eq!(ttl, 300);
    }

    #[test]
    fn nxdomain_is_empty_not_an_error() {
        let mut msg = canned_response("nope.example", [1, 2, 3, 4]);
        msg[3] = 0x83; // rcode 3
        let (addrs, _) = parse_answer(&msg, false).unwrap();
        assert!(addrs.is_empty());
    }

    #[test]
    fn truncated_response_errors() {
        let msg = canned_response("example.com", [1, 1, 1, 1]);
        assert!(parse_answer(&msg[..msg.len() - 2], false).is_err());
        assert!(parse_answer(&[], false).is_err());
    }

    /// A UDP DNS server on loopback answers one query: the plain path works
    /// end to end, without the network.
    #[test]
    fn plain_udp_round_trip() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let (n, peer) = socket.recv_from(&mut buf).unwrap();
            let name = read_name(&buf[..n], 12).unwrap().0;
            let reply = canned_response(&name, [198, 51, 100, 7]);
            socket.send_to(&reply, peer).unwrap();
        });
        let resolver = Resolver {
            specs: vec![parse_server(&format!("127.0.0.1:{port}")).unwrap()],
            fallback_to_system: false,
            tls: None,
        };
        let addrs = resolver.lookup("example.com").unwrap();
        assert_eq!(addrs, vec!["198.51.100.7".parse::<IpAddr>().unwrap()]);
        server.join().unwrap();
    }

    #[test]
    fn addresses_pass_through() {
        let resolver = Resolver {
            specs: Vec::new(),
            fallback_to_system: false,
            tls: None,
        };
        assert_eq!(
            resolver.lookup("192.0.2.1").unwrap(),
            vec!["192.0.2.1".parse::<IpAddr>().unwrap()]
        );
    }
}
