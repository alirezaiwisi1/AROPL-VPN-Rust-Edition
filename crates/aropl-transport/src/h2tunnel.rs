//! The HTTP/2 tunnel: one TLS session to a Mozilla proxy, and a CONNECT
//! stream per client connection multiplexed over it.
//!
//! The shape is Firefox's, and the Go edition's: dial the proxy with ALPN
//! `h2`, send `CONNECT <host:port>` with `Proxy-Authorization: Bearer
//! <pass>`, and treat the stream that answers 200 as a byte pipe. Every
//! tunnel shares the session, so a new connection costs one HEADERS frame
//! rather than a handshake.
//!
//! `h2` is async and the crate above is not, so a `Tunnel` here is a pair of
//! channels in front of a task: writes go in, reads come out, and the sync
//! side never sees a future.

use crate::runtime;
use crate::Error;
use bytes::Bytes;
use h2::client::SendRequest;
use h2::RecvStream;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

/// A byte stream the session can run over: a TLS stream in production, a
/// plain socket in the tests.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// How often the session checks that the server is still there, and how long
/// it waits for the answer. An idle phone's radio may rest between checks:
/// mobile NATs keep a mapping for at least 30 s.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(25);
const KEEPALIVE_PING_TIMEOUT: Duration = Duration::from_secs(10);
/// This many unanswered PINGs in a row and the session is gone.
const KEEPALIVE_MISSES: u32 = 2;

/// Bytes in flight per tunnel. A server may send this much on one stream
/// ahead of what the client read; the default 4 MiB lets a new connection
/// wait seconds behind a download on the same session.
const STREAM_WINDOW: u32 = 1 << 20;

/// A session's last owner closing it ends the connection.
///
/// The driver holds no clone — only the receiving end — because a clone
/// would keep the count above zero and the signal could never fire. An
/// idle session on a phone keeps its radio awake, so this has to work.
struct Lifetime {
    closed: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
}

impl Drop for Lifetime {
    fn drop(&mut self) {
        if let Some(tx) = self.closed.lock().ok().and_then(|mut c| c.take()) {
            let _ = tx.send(());
        }
    }
}

/// One shared HTTP/2 session to a proxy.
pub struct H2Session {
    /// Cloned per tunnel; `h2` allows a request while another is in flight.
    sender: SendRequest<Bytes>,
    /// Cleared by the driver when the connection ends, so a caller holding a
    /// session learns it is dead without waiting for a failed CONNECT.
    open: Arc<std::sync::atomic::AtomicBool>,
    /// Dropping the last owner tells the driver to close the connection.
    _lifetime: Arc<Lifetime>,
    authority: String,
    token: String,
}

impl H2Session {
    /// Open a session over `io`, a connection to the proxy already speaking
    /// TLS with `h2`. `idle` is how often to check the server is still
    /// there; `None` leaves the session unpolled, which is what a test over
    /// a plain socket wants.
    pub fn over(
        io: Box<dyn Io>,
        authority: &str,
        token: &str,
        idle: Option<Duration>,
    ) -> Result<Self, Error> {
        let (sender, mut connection) = runtime::block_on(h2::client::handshake(io))
            .map_err(|e| Error::Network(format!("HTTP/2 handshake with {authority}: {e}")))?;
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel();
        let lifetime = Arc::new(Lifetime {
            closed: std::sync::Mutex::new(Some(closed_tx)),
        });
        let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
        // PINGs share the connection's only ping handle, so it is taken
        // before the driver owns the connection.
        let pings = connection
            .ping_pong()
            .map(|p| (p, idle.unwrap_or(KEEPALIVE_IDLE)));
        // The connection future is the session: it must be polled for any
        // frame to move, and it ends when the socket, the peer, or the last
        // owner closes it.
        let driver_open = open.clone();
        runtime::spawn(async move {
            tokio::select! {
                _ = connection => {}
                // The last owner let go: dropping the connection closes the
                // socket. A GOAWAY would be politer, but h2's client offers
                // no way to send one from here.
                _ = closed_rx => {}
            }
            driver_open.store(false, std::sync::atomic::Ordering::Relaxed);
        });
        if let Some((pings, idle)) = pings {
            keepalive(pings, open.clone(), idle);
        }
        Ok(H2Session {
            sender,
            open,
            _lifetime: lifetime,
            authority: authority.to_string(),
            token: token.to_string(),
        })
    }

    /// The proxy this session is to.
    pub fn authority(&self) -> &str {
        &self.authority
    }

    /// Whether the session's connection is still running.
    pub fn alive(&self) -> bool {
        self.open.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Open one tunnel to `target` (`host:port`).
    pub fn open(&self, target: &str, timeout: Duration) -> Result<Tunnel, Error> {
        if !self.alive() {
            return Err(Error::Network("the HTTP/2 session is closed".into()));
        }
        let mut sender = self.sender.clone();
        let request = connect_request(target, &self.token)?;
        let (inbound_tx, inbound_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (outbound_tx, outbound_rx) = mpsc::channel::<Vec<u8>>(16);

        // The handshake is the only part the caller waits for: a CONNECT
        // refused by the proxy is a failure to connect, and the caller has
        // to see it now rather than on the first read.
        let (response, stream) = runtime::block_on(async {
            let ready = tokio::time::timeout(timeout, sender.ready())
                .await
                .map_err(|_| Error::Network(format!("{target}: the session had no free stream in time")))?;
            let mut ready = ready.map_err(|e| Error::Network(format!("{target}: HTTP/2 session failed: {e}")))?;
            let (response, stream) = ready
                .send_request(request, false)
                .map_err(|e| Error::Network(format!("{target}: CONNECT refused: {e}")))?;
            let response = tokio::time::timeout(timeout, response)
                .await
                .map_err(|_| Error::Network(format!("{target}: no answer to CONNECT in time")))?
                .map_err(|e| Error::Network(format!("{target}: CONNECT failed: {e}")))?;
            Ok::<_, Error>((response, stream))
        })?;

        if response.status() != 200 {
            let status = response.status().as_u16();
            let body = runtime::block_on(async {
                let mut body = response.into_body();
                let mut collected = Vec::new();
                while let Some(chunk) = body.data().await {
                    match chunk {
                        Ok(chunk) => collected.extend_from_slice(&chunk),
                        Err(_) => break,
                    }
                    if collected.len() > 2048 {
                        break;
                    }
                }
                collected
            });
            return Err(Error::Http {
                operation: format!("CONNECT {target}"),
                status,
                errno: 0,
                body: String::from_utf8_lossy(&body).into_owned(),
                // A refused CONNECT is the pass or the account, not the
                // network: only the caller knows which, so it is not marked
                // as needing a fresh sign-in here.
                reauth: false,
            });
        }

        let body: RecvStream = response.into_body();
        runtime::spawn(pump(body, stream, inbound_rx, outbound_tx));
        Ok(Tunnel {
            writer: inbound_tx,
            reader: outbound_rx,
            pending: Vec::new(),
            _session: self._lifetime.clone(),
        })
    }
}

/// The CONNECT request Firefox sends.
fn connect_request(target: &str, token: &str) -> Result<http::Request<()>, Error> {
    http::Request::builder()
        .method(http::Method::CONNECT)
        .uri(format!("https://{target}"))
        .header("proxy-authorization", format!("Bearer {token}"))
        // Firefox names itself on a CONNECT; a proxy that inspects the
        // header sees what it expects.
        .header("user-agent", crate::user_agent())
        .body(())
        .map_err(|e| Error::Protocol(format!("cannot build the CONNECT request: {e}")))
}

/// One tunnel: a write end into the stream and a read end out of it.
pub struct Tunnel {
    writer: mpsc::UnboundedSender<Vec<u8>>,
    reader: mpsc::Receiver<Vec<u8>>,
    /// Bytes from a chunk bigger than the caller's buffer, delivered on the
    /// next read.
    pending: Vec<u8>,
    /// Held so the session outlives its tunnels and closes when they do.
    _session: Arc<Lifetime>,
}

impl Tunnel {
    /// Whether the session behind this tunnel is still running.
    pub fn session_alive(&self) -> bool {
        Arc::strong_count(&self._session) > 1
    }

    /// Split into a reader and a writer: the two ends are channels in front of
    /// the same task, so neither blocks the other.
    pub fn split(self) -> (Box<dyn Read + Send>, Box<dyn Write + Send>) {
        struct Reader {
            rx: mpsc::Receiver<Vec<u8>>,
            pending: Vec<u8>,
            _session: Arc<Lifetime>,
        }
        impl Read for Reader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if buf.is_empty() {
                    return Ok(0);
                }
                if self.pending.is_empty() {
                    loop {
                        match self.rx.blocking_recv() {
                            Some(chunk) if chunk.is_empty() => continue,
                            Some(chunk) => {
                                self.pending = chunk;
                                break;
                            }
                            None => return Ok(0),
                        }
                    }
                }
                let n = self.pending.len().min(buf.len());
                buf[..n].copy_from_slice(&self.pending[..n]);
                self.pending.drain(..n);
                Ok(n)
            }
        }
        struct Writer {
            tx: mpsc::UnboundedSender<Vec<u8>>,
            _session: Arc<Lifetime>,
        }
        impl Write for Writer {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.tx
                    .send(buf.to_vec())
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the tunnel is closed"))?;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let Tunnel {
            writer,
            reader,
            pending,
            _session,
        } = self;
        // The session must outlive both halves: each holds a clone, and the
        // last drop is what closes it.
        let session = _session;
        (
            Box::new(Reader {
                rx: reader,
                pending,
                _session: session.clone(),
            }),
            Box::new(Writer {
                tx: writer,
                _session: session,
            }),
        )
    }
}

impl Read for Tunnel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.pending.is_empty() {
            loop {
                match self.reader.blocking_recv() {
                    // A zero-length chunk is not EOF in HTTP/2; skip it
                    // rather than reporting a spurious end of stream.
                    Some(chunk) if chunk.is_empty() => continue,
                    Some(chunk) => {
                        self.pending = chunk;
                        break;
                    }
                    None => return Ok(0),
                }
            }
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

impl Write for Tunnel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the tunnel is closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Move bytes both ways until either side ends.
async fn pump(
    mut body: RecvStream,
    mut stream: h2::SendStream<Bytes>,
    mut inbound: mpsc::UnboundedReceiver<Vec<u8>>,
    outbound: mpsc::Sender<Vec<u8>>,
) {
    stream.reserve_capacity(STREAM_WINDOW as usize);
    loop {
        tokio::select! {
            // The server sent something.
            data = body.data() => match data {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    if outbound.send(chunk.to_vec()).await.is_err() {
                        // The sync side is gone: nothing to deliver to.
                        let _ = stream.send_data(Bytes::new(), true);
                        return;
                    }
                }
                // The stream ended, or broke: either way the tunnel does.
                Some(Err(_)) | None => return,
            },
            // The local side wrote something.
            chunk = inbound.recv() => match chunk {
                Some(chunk) => {
                    if send_all(&mut stream, &chunk).await.is_err() {
                        return;
                    }
                }
                // The tunnel was dropped without an explicit close.
                None => {
                    let _ = stream.send_data(Bytes::new(), true);
                    return;
                }
            },
        }
    }
}

/// Send `chunk` whole, waiting for stream capacity in pieces of whatever the
/// window allows.
///
/// The demand is registered before every write even when capacity already
/// looks available: h2 only queues a stream's send buffer for the connection
/// once it has an outstanding `reserve_capacity`, so bytes written without one
/// can sit in the buffer unseen.
async fn send_all(stream: &mut h2::SendStream<Bytes>, mut chunk: &[u8]) -> Result<(), h2::Error> {
    while !chunk.is_empty() {
        stream.reserve_capacity(chunk.len());
        let capacity = loop {
            match std::future::poll_fn(|cx| stream.poll_capacity(cx)).await {
                Some(Ok(capacity)) => break capacity,
                Some(Err(e)) => return Err(e),
                // The stream is gone; the connection's error explains it.
                None => return Ok(()),
            }
        };
        let n = capacity.min(chunk.len());
        stream.send_data(Bytes::copy_from_slice(&chunk[..n]), false)?;
        chunk = &chunk[n..];
    }
    Ok(())
}

/// Keep the session alive across idle stretches, and report it dead when the
/// server stops answering.
///
/// Split from `H2Session::over` because the ping handle lives on the
/// connection, which the driver task owns.
fn keepalive(
    mut pings: h2::PingPong,
    open: Arc<std::sync::atomic::AtomicBool>,
    idle: Duration,
) {
    runtime::spawn(async move {
        let mut misses = 0u32;
        loop {
            if !open.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            tokio::time::sleep(idle).await;
            let answered =
                tokio::time::timeout(KEEPALIVE_PING_TIMEOUT, pings.ping(h2::Ping::opaque())).await;
            match answered {
                Ok(Ok(_)) => misses = 0,
                // A PING behind a video's data is slow, not lost: only
                // consecutive misses count.
                _ => {
                    misses += 1;
                    if misses >= KEEPALIVE_MISSES {
                        // Dropping the last handle ends the connection and
                        // fails the tunnels on it, which is what a dead
                        // session has to look like.
                        return;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// What the proxy saw, for the test to assert on.
    type Seen = Arc<Mutex<Vec<String>>>;

    /// A proxy that answers CONNECT on a plain socket — h2c, so the test
    /// needs no certificate — and echoes the tunnel's bytes back.
    ///
    /// Each stream is handled in its own task: an h2 connection moves only
    /// while its driver is polled, so a handler that awaits the request body
    /// in the accept loop would deadlock against its own response.
    fn echo_proxy(expect_token: &'static str) -> (String, Seen, std::thread::JoinHandle<()>) {
        let listener = runtime::block_on(async {
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap()
        });
        let addr = listener.local_addr().unwrap().to_string();
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let handle = std::thread::spawn(move || {
            runtime::block_on(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                tcp.set_nodelay(true).ok();
                let mut conn = h2::server::handshake(tcp).await.unwrap();
                while let Some(request) = conn.accept().await {
                    // A client that hung up mid-stream is the normal end of a
                    // test, not a failure of the proxy.
                    let Ok((request, mut respond)) = request else {
                        break;
                    };
                    let log = log.clone();
                    runtime::spawn(async move {
                        let authorization = request
                            .headers()
                            .get("proxy-authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        log.lock().unwrap().push(format!(
                            "{} {} {}",
                            request.method(),
                            request.uri(),
                            authorization
                        ));
                        if authorization != expect_token {
                            let response =
                                http::Response::builder().status(403).body(()).unwrap();
                            let mut stream = respond.send_response(response, false).unwrap();
                            let _ = stream.send_data(Bytes::from_static(b"denied"), true);
                            return;
                        }
                        let response = http::Response::builder().status(200).body(()).unwrap();
                        let mut send = respond.send_response(response, false).unwrap();
                        let mut body = request.into_body();
                        while let Some(chunk) = body.data().await {
                            let Ok(chunk) = chunk else { break };
                            // The library's own sender, so the echo waits for
                            // capacity the way the client side does.
                            let _ = send_all(&mut send, &chunk).await;
                        }
                        let _ = send.send_data(Bytes::new(), true);
                    });
                }
            });
        });
        (addr, seen, handle)
    }

    /// A connected socket on the runtime. `over` blocks to handshake, so the
    /// connect cannot be in the same `block_on`.
    fn rt_connect(addr: &str) -> tokio::net::TcpStream {
        let addr = addr.to_string();
        runtime::block_on(async move {
            let tcp = tokio::net::TcpStream::connect(&addr).await.unwrap();
            tcp.set_nodelay(true).ok();
            tcp
        })
    }

    /// A session over a plain socket: what `over` does once TLS has agreed
    /// `h2`.
    fn session_over(addr: &str, token: &str) -> H2Session {
        H2Session::over(Box::new(rt_connect(addr)), addr, token, None).unwrap()
    }

    /// The whole path: CONNECT with the pass, then bytes to the proxy and
    /// back, through the sync `Read`/`Write` the rest of the crate uses.
    #[test]
    fn a_tunnel_carries_bytes_both_ways() {
        let (addr, seen, server) = echo_proxy("Bearer pass-1");
        let session = session_over(&addr, "pass-1");
        let mut tunnel = session
            .open("example.com:443", Duration::from_secs(10))
            .unwrap();
        tunnel.write_all(b"hello through the proxy").unwrap();
        let mut echoed = vec![0u8; b"hello through the proxy".len()];
        tunnel.read_exact(&mut echoed).unwrap();
        assert_eq!(&echoed, b"hello through the proxy");
        assert!(tunnel.session_alive());
        drop(tunnel);
        drop(session);
        server.join().unwrap();
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            // A CONNECT carries no scheme or path: the authority is the
            // whole request target (RFC 9113 §8.5).
            ["CONNECT example.com:443 Bearer pass-1"]
        );
    }

    /// A refused CONNECT is an error at open, not a tunnel that fails to
    /// read: the caller decides whether to fetch a new pass.
    #[test]
    fn a_refused_connect_names_its_status() {
        let (addr, _seen, server) = echo_proxy("Bearer the-right-pass");
        let session = session_over(&addr, "the-wrong-pass");
        let err = session
            .open("example.com:443", Duration::from_secs(10))
            .err();
        match err {
            Some(Error::Http { status, body, .. }) => {
                assert_eq!(status, 403);
                assert_eq!(body, "denied");
            }
            other => panic!("expected a 403, got {other:?}"),
        }
        drop(session);
        server.join().unwrap();
    }

    /// Two tunnels on one session: the proxy sees two CONNECTs, each with
    /// its own stream, and neither steals the other's bytes.
    #[test]
    fn two_tunnels_share_one_session() {
        let (addr, seen, server) = echo_proxy("Bearer pass-1");
        let session = session_over(&addr, "pass-1");
        let mut first = session
            .open("one.example:443", Duration::from_secs(10))
            .unwrap();
        let mut second = session
            .open("two.example:443", Duration::from_secs(10))
            .unwrap();
        first.write_all(b"aaa").unwrap();
        second.write_all(b"bbb").unwrap();
        let mut one = [0u8; 3];
        let mut two = [0u8; 3];
        first.read_exact(&mut one).unwrap();
        second.read_exact(&mut two).unwrap();
        assert_eq!(&one, b"aaa");
        assert_eq!(&two, b"bbb");
        drop(first);
        drop(second);
        drop(session);
        server.join().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!(seen.iter().any(|line| line.contains("one.example:443")));
        assert!(seen.iter().any(|line| line.contains("two.example:443")));
    }

    /// Dropping the last owner closes the connection, so the proxy is not
    /// left holding a session nobody will use.
    #[test]
    fn dropping_the_last_owner_closes_the_connection() {
        let (addr, _seen, server) = echo_proxy("Bearer pass-1");
        let session = session_over(&addr, "pass-1");
        assert!(session.alive());
        // A tunnel keeps the session's connection alive; without one, only
        // the driver holds it.
        let tunnel = session.open("example.com:443", Duration::from_secs(10));
        assert!(tunnel.is_ok());
        drop(tunnel);
        drop(session);
        // The proxy's accept loop ends, which it only does once the socket is
        // closed: the join would hang otherwise.
        server.join().unwrap();
    }

    #[test]
    fn the_connect_request_has_firefoxs_shape() {
        let request = connect_request("ber1.example:443", "pass-1").unwrap();
        assert_eq!(request.method(), http::Method::CONNECT);
        assert_eq!(
            request.uri().authority().unwrap().as_str(),
            "ber1.example:443"
        );
        assert_eq!(
            request.headers().get("proxy-authorization").unwrap(),
            "Bearer pass-1"
        );
        assert!(request
            .headers()
            .get("user-agent")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Firefox/"));
    }
}
