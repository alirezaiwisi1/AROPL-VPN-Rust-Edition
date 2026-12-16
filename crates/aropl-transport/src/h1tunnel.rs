//! The HTTP/1.1 tunnel, as `proxy.transport = "h1"`: one TLS connection to
//! Mozilla's edge per tunnel, carrying a single `CONNECT`, then that
//! connection's bytes.
//!
//! Nothing is shared between tunnels. A network that cuts long connections
//! cuts one tunnel instead of all of them, at the cost of a TLS handshake
//! each — a handshake this module does not hide, because doing so needs a
//! spare connection kept warm and the pooling the HTTP/2 session already
//! provides.

use crate::{tls, Error, Request};
use std::io::{BufReader, Read, Write};
use std::time::Duration;

/// One tunnel: the handshake it was opened with, and the bytes either way.
pub struct H1Session {
    host: String,
    port: u16,
    token: String,
    timeout: Duration,
}

/// A connection the CONNECT can run over: TLS in production, a plain
/// socket in the tests, which cannot mint a certificate.
///
/// The timeout matters because a split tunnel is read on one thread and
/// written on another through one rustls state: a read that blocks forever
/// would stop the write half. Both ends bound their reads instead.
pub trait Io: Read + Write + Send {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()>;
}

impl Io for crate::tls::TlsStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        crate::tls::TlsStream::set_read_timeout(self, timeout)
    }
}

impl Io for std::net::TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        std::net::TcpStream::set_read_timeout(self, timeout)
    }
}

/// The tunnel's bytes, over the connection the CONNECT was made on.
pub struct H1Tunnel {
    stream: BufReader<Box<dyn Io>>,
}

impl H1Session {
    /// A session to `host:port` that authorises with `token`.
    pub fn new(host: &str, port: u16, token: &str, timeout: Duration) -> Self {
        H1Session {
            host: host.to_string(),
            port,
            token: token.to_string(),
            timeout,
        }
    }

    /// Open one tunnel to `target` (`host:port`).
    pub fn open(&mut self, target: &str) -> Result<H1Tunnel, Error> {
        let stream = tls::connect(&self.host, self.port, &["http/1.1"], self.timeout)?;
        self.connect_over(Box::new(stream), target)
    }

    /// The protocol half of `open`: the CONNECT and the answer, on a
    /// connection that is already up.
    pub fn connect_over(&mut self, stream: Box<dyn Io>, target: &str) -> Result<H1Tunnel, Error> {
        let mut stream = stream;
        let request = format!(
            "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: Bearer {}\r\nUser-Agent: {}\r\n\r\n",
            self.token,
            crate::user_agent()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|e| Error::Network(format!("CONNECT {target}: {e}")))?;
        stream
            .flush()
            .map_err(|e| Error::Network(format!("CONNECT {target}: {e}")))?;

        let mut stream = BufReader::new(stream);
        // Only the head: whatever follows is the tunnel's first bytes.
        let mut head = Vec::new();
        loop {
            let mut byte = [0u8; 1];
            match stream.read(&mut byte) {
                Ok(0) => {
                    return Err(Error::Network(format!(
                        "CONNECT {target}: the proxy closed without an answer"
                    )))
                }
                Ok(_) => head.push(byte[0]),
                Err(e) => return Err(Error::Network(format!("CONNECT {target}: {e}"))),
            }
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
            if head.len() > 8192 {
                return Err(Error::Protocol(format!(
                    "CONNECT {target}: the proxy's answer has no end"
                )));
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| {
                Error::Protocol(format!("CONNECT {target}: the answer has no status: {head:?}"))
            })?;
        if !(200..300).contains(&status) {
            // The body, when there is one, says why the pass was refused.
            let mut body = Vec::new();
            let _ = stream.by_ref().take(2048).read_to_end(&mut body);
            return Err(Error::Http {
                operation: format!("CONNECT {target} (HTTP/1.1)"),
                status,
                errno: 0,
                body: String::from_utf8_lossy(&body).trim().to_string(),
                reauth: false,
            });
        }
        Ok(H1Tunnel { stream })
    }
}

impl Read for H1Tunnel {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.stream.read(buf)
    }
}

impl Write for H1Tunnel {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.stream.get_mut().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.get_mut().flush()
    }
}

impl H1Tunnel {
    /// Split into a reader and a writer for a pump.
    ///
    /// rustls keeps one cipher state per connection, so both halves share it
    /// behind a lock; the socket behind it is cloned, and the read half waits
    /// at most `READ_SLICE` for bytes before letting the write half through.
    /// That bounds a write's latency at one slice, which is why the slice is
    /// short.
    pub fn split(self) -> (Box<dyn Read + Send>, Box<dyn Write + Send>) {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(self));
        let reader = H1Read(shared.clone());
        let writer = H1Write(shared);
        (Box::new(reader), Box::new(writer))
    }
}

/// How long a split tunnel's read holds the lock before yielding it.
const READ_SLICE: Duration = Duration::from_millis(100);

struct H1Read(std::sync::Arc<std::sync::Mutex<H1Tunnel>>);

impl Read for H1Read {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let mut tunnel = self.0.lock().unwrap_or_else(|e| e.into_inner());
            match tunnel.stream.get_ref().set_read_timeout(Some(READ_SLICE)) {
                Ok(()) => {}
                // A test's plain socket, or a platform that refuses: read
                // without a bound rather than fail the connection.
                Err(_) => return tunnel.read(buf),
            }
            match tunnel.read(buf) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    drop(tunnel);
                    continue;
                }
                other => return other,
            }
        }
    }
}

struct H1Write(std::sync::Arc<std::sync::Mutex<H1Tunnel>>);

impl Write for H1Write {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush()
    }
}

/// An authority is `host:port`, and a bare host is the default port's.
pub fn authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        // Already host:port, or an IPv6 literal without brackets.
        host.to_string()
    } else {
        format!("{host}:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::mpsc;

    /// A proxy on a plain socket, since the test cannot mint a certificate:
    /// it records the CONNECT head and then echoes the tunnel's bytes.
    fn proxy(token: &'static str) -> (u16, mpsc::Receiver<String>, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(tcp.try_clone().unwrap());
            let mut head = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            tx.send(head.clone()).unwrap();
            let authorized = head.contains(&format!("Proxy-Authorization: Bearer {token}"));
            let status = if authorized { "200 Connection established" } else { "403 Forbidden" };
            let body = if authorized { "" } else { "denied" };
            let _ = tcp.write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
            if !authorized {
                return;
            }
            // Echo whatever arrives, one read at a time.
            let mut buf = [0u8; 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if tcp.write_all(&buf[..n]).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        (port, rx, handle)
    }

    /// The request on the wire is a browser's CONNECT: the authority-form
    /// target, the bearer pass, and Firefox's name.
    #[test]
    fn the_connect_has_firefoxs_shape() {
        let (port, head, server) = proxy("pass-1");
        let mut session = H1Session::new("127.0.0.1", port, "pass-1", Duration::from_secs(5));
        let tcp = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _tunnel = session.connect_over(Box::new(tcp), "example.com:443").unwrap();
        let head = head.recv().unwrap();
        assert!(head.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("\r\nHost: example.com:443\r\n"), "{head}");
        assert!(head.contains("\r\nProxy-Authorization: Bearer pass-1"), "{head}");
        assert!(head.contains("\r\nUser-Agent: Mozilla/5.0"), "{head}");
        assert!(head.contains("Firefox/"), "{head}");
        drop(_tunnel);
        drop(session);
        server.join().ok();
    }

    #[test]
    fn bytes_go_both_ways() {
        let (port, _head, server) = proxy("pass-1");
        let mut session = H1Session::new("127.0.0.1", port, "pass-1", Duration::from_secs(5));
        let tcp = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut tunnel = session.connect_over(Box::new(tcp), "example.com:443").unwrap();
        tunnel.write_all(b"ping").unwrap();
        tunnel.flush().unwrap();
        let mut echoed = [0u8; 4];
        tunnel.read_exact(&mut echoed).unwrap();
        assert_eq!(&echoed, b"ping");
        drop(tunnel);
        drop(session);
        server.join().ok();
    }

    /// A refused CONNECT is an error at open, carrying the proxy's status and
    /// its body, so the caller can tell a bad pass from a bad network.
    #[test]
    fn a_refusal_names_its_status_and_body() {
        let (port, _head, server) = proxy("the-right-pass");
        let mut session = H1Session::new("127.0.0.1", port, "the-wrong-pass", Duration::from_secs(5));
        let tcp = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        match session.connect_over(Box::new(tcp), "example.com:443") {
            Err(Error::Http { status, body, .. }) => {
                assert_eq!(status, 403);
                assert_eq!(body, "denied");
            }
            Ok(_) => panic!("expected a 403, the proxy opened a tunnel"),
            Err(other) => panic!("expected a 403, got {other}"),
        }
        server.join().ok();
    }

    #[test]
    fn an_authority_keeps_the_port_it_was_given() {
        assert_eq!(authority("example.com", 443), "example.com:443");
        assert_eq!(authority("example.com:8443", 443), "example.com:8443");
        assert_eq!(authority("[::1]", 443), "[::1]:443");
    }
}
