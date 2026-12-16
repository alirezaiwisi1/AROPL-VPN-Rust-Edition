//! The SOCKS5 listener the VPN's packets arrive on.
//!
//! `hev-socks5-tunnel` takes the VPN interface's packets apart in Kotlin's
//! process and opens one SOCKS5 connection here for each TCP connection the
//! phone makes, and answers DNS itself with addresses out of the range the
//! core reserves for names. This is the other end of that: it speaks RFC 1928
//! and RFC 1929 to it, and hands each connection to the engine.
//!
//! It is on loopback with a password made per process, like the original, so
//! no other program can use it as an open proxy.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const VERSION: u8 = 0x05;
const CMD_CONNECT: u8 = 0x01;
const CMD_UDP: u8 = 0x03;
const ATYP_V4: u8 = 0x01;
const ATYP_DOMAIN: u8 = 0x03;
const ATYP_V6: u8 = 0x04;
const AUTH_NONE: u8 = 0x00;
const AUTH_USERPASS: u8 = 0x02;
const AUTH_REJECT: u8 = 0xff;
const REPLY_OK: u8 = 0x00;
const REPLY_FAIL: u8 = 0x01;
const REPLY_NOT_ALLOWED: u8 = 0x02;
const REPLY_HOST_UNREACH: u8 = 0x04;
const REPLY_CMD_UNSUPPORTED: u8 = 0x07;
const REPLY_ATYP_UNSUPPORTED: u8 = 0x08;
const USERPASS_VERSION: u8 = 0x01;

/// A connection the engine opened, as the two halves a pump needs: one TLS
/// stream cannot be read and written from two threads, so the tunnel splits
/// itself.
pub struct Halves {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
}

/// Opens one tunnel to `host:port`, or says why not.
pub type OpenFn = Arc<dyn Fn(&str) -> Result<Halves, String> + Send + Sync>;

/// The listener and what it needs to serve a connection.
pub struct Socks5 {
    open: OpenFn,
    /// `user`/`password`, required when set — the TUN listener always sets it.
    auth: Option<(String, String)>,
    /// How long a client has to finish its handshake.
    handshake_timeout: Duration,
    /// How many clients are being served, against the limit.
    live: Arc<AtomicUsize>,
    limit: usize,
    stop: Arc<AtomicBool>,
}

impl Socks5 {
    pub fn new(open: OpenFn, auth: Option<(String, String)>, limit: usize) -> Socks5 {
        Socks5 {
            open,
            auth,
            handshake_timeout: Duration::from_secs(30),
            live: Arc::new(AtomicUsize::new(0)),
            limit,
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Bind on loopback and serve on a thread of its own. Returns the address
    /// the VPN's tunnel library should connect to.
    pub fn serve(self, port: u16) -> io::Result<Serve> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let addr = listener.local_addr()?;
        let server = Arc::new(self);
        let stop = server.stop.clone();
        let stop_for_loop = stop.clone();
        let handle = thread::Builder::new()
            .name("socks5".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stop_for_loop.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let server = server.clone();
                    // A refusal at the limit closes at once rather than
                    // queueing: a browser whose connections pile up on a
                    // stalled session retries in a burst.
                    if server.live.load(Ordering::Relaxed) >= server.limit {
                        drop(stream);
                        continue;
                    }
                    server.live.fetch_add(1, Ordering::Relaxed);
                    let live = server.live.clone();
                    let _ = thread::Builder::new()
                        .name("socks5-conn".into())
                        .spawn(move || {
                            let _ = server.serve_one(stream);
                            live.fetch_sub(1, Ordering::Relaxed);
                        });
                }
            })?;
        Ok(Serve {
            addr,
            stop,
            handle: Some(handle),
        })
    }

    fn serve_one(&self, mut client: TcpStream) -> io::Result<()> {
        client.set_read_timeout(Some(self.handshake_timeout))?;
        client.set_write_timeout(Some(self.handshake_timeout))?;
        let target = match self.handshake(&mut client) {
            Ok(t) => t,
            Err(Refusal { reply }) => {
                let _ = write_reply(&mut client, reply, None);
                return Ok(());
            }
        };
        client.set_read_timeout(None)?;
        client.set_write_timeout(None)?;
        let bound = client.local_addr().ok();

        let halves = match (self.open)(&target) {
            Ok(h) => h,
            Err(_) => {
                let _ = write_reply(&mut client, REPLY_HOST_UNREACH, None);
                return Ok(());
            }
        };
        write_reply(&mut client, REPLY_OK, bound)?;
        pump(client, halves)
    }

    /// Method negotiation, the optional password, and the request. The
    /// target comes back as `host:port`.
    fn handshake(&self, client: &mut TcpStream) -> Result<String, Refusal> {
        let mut head = [0u8; 2];
        read_exact(client, &mut head).map_err(|_| Refusal::failed())?;
        if head[0] != VERSION {
            return Err(Refusal::failed());
        }
        let mut methods = vec![0u8; head[1] as usize];
        read_exact(client, &mut methods).map_err(|_| Refusal::failed())?;

        let wanted = if self.auth.is_some() {
            AUTH_USERPASS
        } else {
            AUTH_NONE
        };
        if !methods.contains(&wanted) {
            let _ = client.write_all(&[VERSION, AUTH_REJECT]);
            return Err(Refusal { reply: 0 });
        }
        client
            .write_all(&[VERSION, wanted])
            .map_err(|_| Refusal::failed())?;

        if wanted == AUTH_USERPASS {
            self.check_password(client)?;
        }

        let mut request = [0u8; 4];
        read_exact(client, &mut request).map_err(|_| Refusal::failed())?;
        if request[0] != VERSION {
            return Err(Refusal::failed());
        }
        match request[1] {
            CMD_CONNECT => {}
            CMD_UDP => return Err(Refusal { reply: REPLY_CMD_UNSUPPORTED }),
            _ => return Err(Refusal { reply: REPLY_CMD_UNSUPPORTED }),
        }
        let host = read_address(client, request[3])?;
        let mut port = [0u8; 2];
        read_exact(client, &mut port).map_err(|_| Refusal::failed())?;
        let port = u16::from_be_bytes(port);
        Ok(format!("{host}:{port}"))
    }

    /// RFC 1929: version, user, password, and a byte back saying whether.
    fn check_password(&self, client: &mut TcpStream) -> Result<(), Refusal> {
        let Some((user, password)) = &self.auth else {
            return Ok(());
        };
        let mut head = [0u8; 2];
        read_exact(client, &mut head).map_err(|_| Refusal::failed())?;
        if head[0] != USERPASS_VERSION {
            return Err(Refusal::failed());
        }
        let mut given_user = vec![0u8; head[1] as usize];
        read_exact(client, &mut given_user).map_err(|_| Refusal::failed())?;
        let mut plen = [0u8; 1];
        read_exact(client, &mut plen).map_err(|_| Refusal::failed())?;
        let mut given_password = vec![0u8; plen[0] as usize];
        read_exact(client, &mut given_password).map_err(|_| Refusal::failed())?;

        // Constant time, so the reply says only whether, never how close.
        let ok = constant_time_eq(&given_user, user.as_bytes())
            & constant_time_eq(&given_password, password.as_bytes());
        let _ = client.write_all(&[USERPASS_VERSION, if ok { 0x00 } else { 0x01 }]);
        if ok {
            Ok(())
        } else {
            Err(Refusal::failed())
        }
    }
}

/// What went wrong before a tunnel was opened, and the reply to send.
struct Refusal {
    reply: u8,
}

impl Refusal {
    fn failed() -> Refusal {
        Refusal { reply: REPLY_FAIL }
    }
}

/// A running listener.
pub struct Serve {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Serve {
    /// The loopback address the tunnel library connects to.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The accept loop wakes on the next connection; a connect to our own
        // port is what ends it without waiting for one.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(50));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_exact(r: &mut impl Read, buf: &mut [u8]) -> io::Result<()> {
    r.read_exact(buf)
}

fn read_address(r: &mut impl Read, atyp: u8) -> Result<String, Refusal> {
    match atyp {
        ATYP_V4 => {
            let mut buf = [0u8; 4];
            read_exact(r, &mut buf).map_err(|_| Refusal::failed())?;
            Ok(IpAddr::V4(Ipv4Addr::from(buf)).to_string())
        }
        ATYP_V6 => {
            let mut buf = [0u8; 16];
            read_exact(r, &mut buf).map_err(|_| Refusal::failed())?;
            Ok(IpAddr::V6(std::net::Ipv6Addr::from(buf)).to_string())
        }
        ATYP_DOMAIN => {
            let mut len = [0u8; 1];
            read_exact(r, &mut len).map_err(|_| Refusal::failed())?;
            let mut name = vec![0u8; len[0] as usize];
            read_exact(r, &mut name).map_err(|_| Refusal::failed())?;
            // A name with a space or a control character is no host, and over
            // HTTP/1.1 it would add lines to the CONNECT that carries the pass.
            if name.is_empty() || name.iter().any(|&b| b <= b' ' || b == 0x7f) {
                return Err(Refusal { reply: REPLY_NOT_ALLOWED });
            }
            Ok(String::from_utf8_lossy(&name).into_owned())
        }
        _ => Err(Refusal {
            reply: REPLY_ATYP_UNSUPPORTED,
        }),
    }
}

/// The reply: version, status, a reserved byte, then the bound address.
fn write_reply(w: &mut impl Write, reply: u8, bound: Option<SocketAddr>) -> io::Result<()> {
    let mut out = vec![VERSION, reply, 0x00];
    match bound.map(|a| a.ip()) {
        Some(IpAddr::V6(v6)) => {
            out.push(ATYP_V6);
            out.extend_from_slice(&v6.octets());
        }
        Some(IpAddr::V4(v4)) => {
            out.push(ATYP_V4);
            out.extend_from_slice(&v4.octets());
        }
        None => {
            out.push(ATYP_V4);
            out.extend_from_slice(&[0, 0, 0, 0]);
        }
    }
    let port = bound.map(|a| a.port()).unwrap_or(0);
    out.extend_from_slice(&port.to_be_bytes());
    w.write_all(&out)?;
    w.flush()
}

/// Copy both ways until either end closes. The tunnel's read runs on its own
/// thread, since it blocks; the client's read runs here.
fn pump(client: TcpStream, halves: Halves) -> io::Result<()> {
    let Halves {
        mut reader,
        mut writer,
    } = halves;
    let mut from_client = client.try_clone()?;
    let mut to_client = client;

    let upstream = thread::Builder::new()
        .name("socks5-up".into())
        .spawn(move || {
            let mut buf = vec![0u8; 16 << 10];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                if to_client.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = to_client.flush();
            }
            let _ = to_client.shutdown(std::net::Shutdown::Write);
        })?;

    let mut buf = vec![0u8; 16 << 10];
    loop {
        match from_client.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if writer.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = from_client.shutdown(std::net::Shutdown::Read);
    let _ = upstream.join();
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A tunnel that records what the client wrote.
    struct Recorder {
        echoed: Arc<Mutex<Vec<u8>>>,
    }

    impl Read for Recorder {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.echoed.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn server(seen: Arc<Mutex<Vec<String>>>, echoed: Arc<Mutex<Vec<u8>>>) -> Serve {
        let open: OpenFn = Arc::new(move |target: &str| {
            seen.lock().unwrap().push(target.to_string());
            let writer = Recorder {
                echoed: echoed.clone(),
            };
            Ok(Halves {
                reader: Box::new(io::empty()),
                writer: Box::new(writer),
            })
        });
        Socks5::new(
            open,
            Some(("tun".into(), "secret".into())),
            64,
        )
        .serve(0)
        .expect("bind")
    }

    fn connect(addr: SocketAddr) -> TcpStream {
        TcpStream::connect(addr).expect("connect")
    }

    #[test]
    fn a_client_with_the_password_reaches_the_engine() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let echoed = Arc::new(Mutex::new(Vec::new()));
        let serve = server(seen.clone(), echoed.clone());
        let mut c = connect(serve.addr());

        c.write_all(&[VERSION, 1, AUTH_USERPASS]).unwrap();
        let mut choice = [0u8; 2];
        c.read_exact(&mut choice).unwrap();
        assert_eq!(choice, [VERSION, AUTH_USERPASS]);

        c.write_all(&[USERPASS_VERSION, 3, b't', b'u', b'n', 6, b's', b'e', b'c', b'r', b'e', b't'])
            .unwrap();
        let mut status = [0u8; 2];
        c.read_exact(&mut status).unwrap();
        assert_eq!(status, [USERPASS_VERSION, 0x00]);

        // CONNECT example.com:443 as a domain.
        let name = b"example.com";
        let mut request = vec![VERSION, CMD_CONNECT, 0x00, ATYP_DOMAIN, name.len() as u8];
        request.extend_from_slice(name);
        request.extend_from_slice(&443u16.to_be_bytes());
        c.write_all(&request).unwrap();

        let mut reply = [0u8; 4];
        c.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], VERSION);
        assert_eq!(reply[1], REPLY_OK, "the tunnel was opened");

        assert_eq!(seen.lock().unwrap().as_slice(), ["example.com:443"]);

        c.write_all(b"hello").unwrap();
        // The tunnel writes through to the engine.
        let mut waited = 0;
        while echoed.lock().unwrap().is_empty() && waited < 100 {
            thread::sleep(Duration::from_millis(10));
            waited += 1;
        }
        assert_eq!(echoed.lock().unwrap().as_slice(), b"hello");
    }

    #[test]
    fn a_wrong_password_is_refused_before_any_request() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let echoed = Arc::new(Mutex::new(Vec::new()));
        let serve = server(seen, echoed);
        let mut c = connect(serve.addr());

        c.write_all(&[VERSION, 1, AUTH_USERPASS]).unwrap();
        let mut choice = [0u8; 2];
        c.read_exact(&mut choice).unwrap();
        c.write_all(&[USERPASS_VERSION, 3, b't', b'u', b'n', 5, b'w', b'r', b'o', b'n', b'g'])
            .unwrap();
        let mut status = [0u8; 2];
        c.read_exact(&mut status).unwrap();
        assert_eq!(status[1], 0x01, "the password is refused");

        // The server closes without reading a request.
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
    }

    #[test]
    fn udp_associate_is_refused_rather_than_silently_dropped() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let echoed = Arc::new(Mutex::new(Vec::new()));
        let serve = server(seen, echoed);
        let mut c = connect(serve.addr());

        c.write_all(&[VERSION, 1, AUTH_USERPASS]).unwrap();
        let mut choice = [0u8; 2];
        c.read_exact(&mut choice).unwrap();
        c.write_all(&[USERPASS_VERSION, 3, b't', b'u', b'n', 6, b's', b'e', b'c', b'r', b'e', b't'])
            .unwrap();
        let mut status = [0u8; 2];
        c.read_exact(&mut status).unwrap();

        c.write_all(&[VERSION, CMD_UDP, 0x00, ATYP_V4, 0, 0, 0, 0, 0, 0])
            .unwrap();
        let mut reply = [0u8; 2];
        c.read_exact(&mut reply).unwrap();
        assert_eq!(reply[1], REPLY_CMD_UNSUPPORTED);
    }

    #[test]
    fn a_name_that_is_not_a_host_is_refused() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let echoed = Arc::new(Mutex::new(Vec::new()));
        let serve = server(seen.clone(), echoed);
        let mut c = connect(serve.addr());

        c.write_all(&[VERSION, 1, AUTH_USERPASS]).unwrap();
        let mut choice = [0u8; 2];
        c.read_exact(&mut choice).unwrap();
        c.write_all(&[USERPASS_VERSION, 3, b't', b'u', b'n', 6, b's', b'e', b'c', b'r', b'e', b't'])
            .unwrap();
        let mut status = [0u8; 2];
        c.read_exact(&mut status).unwrap();

        // A name with a space in it.
        let name = b"a b";
        let mut request = vec![VERSION, CMD_CONNECT, 0x00, ATYP_DOMAIN, name.len() as u8];
        request.extend_from_slice(name);
        request.extend_from_slice(&443u16.to_be_bytes());
        c.write_all(&request).unwrap();

        let mut reply = [0u8; 2];
        c.read_exact(&mut reply).unwrap();
        assert_eq!(reply[1], REPLY_NOT_ALLOWED);
        assert!(seen.lock().unwrap().is_empty(), "the engine was never asked");
    }

    #[test]
    fn an_engine_that_cannot_open_says_host_unreachable() {
        let open: OpenFn = Arc::new(|_: &str| Err("no session".into()));
        let serve = Socks5::new(open, None, 8).serve(0).expect("bind");
        let mut c = connect(serve.addr());

        c.write_all(&[VERSION, 1, AUTH_NONE]).unwrap();
        let mut choice = [0u8; 2];
        c.read_exact(&mut choice).unwrap();
        assert_eq!(choice, [VERSION, AUTH_NONE]);

        let name = b"example.com";
        let mut request = vec![VERSION, CMD_CONNECT, 0x00, ATYP_DOMAIN, name.len() as u8];
        request.extend_from_slice(name);
        request.extend_from_slice(&443u16.to_be_bytes());
        c.write_all(&request).unwrap();

        let mut reply = [0u8; 2];
        c.read_exact(&mut reply).unwrap();
        assert_eq!(reply[1], REPLY_HOST_UNREACH);
    }
}
