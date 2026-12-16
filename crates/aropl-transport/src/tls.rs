//! TLS, from `rustls` and `ring` — never hand-rolled.
//!
//! One function does the work: dial a name, offer ALPN, and hand back a
//! stream that speaks plain bytes. Everything above this file treats TLS as
//! a pipe, which is what it is.

use crate::Error;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// A TLS connection that reads and writes plain bytes.
pub struct TlsStream {
    inner: StreamOwned<ClientConnection, TcpStream>,
}

impl TlsStream {
    /// The protocol ALPN agreed on, if the server named one.
    pub fn alpn(&self) -> Option<&str> {
        self.inner
            .conn
            .alpn_protocol()
            .and_then(|p| std::str::from_utf8(p).ok())
    }

    /// The server's certificate chain length, for the log line.
    pub fn peer_certificates(&self) -> usize {
        self.inner.conn.peer_certificates().map_or(0, |c| c.len())
    }

    /// How long a read waits for bytes before giving up with `WouldBlock`.
    ///
    /// A tunnel read and written by two threads must not hold its lock while
    /// it blocks, so it bounds each read: a `WouldBlock` lets the other side
    /// through. `None` restores an unbounded wait.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()> {
        self.inner.sock.set_read_timeout(timeout)
    }
}

impl Read for TlsStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for TlsStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// The root store, built once: `webpki-roots` is compiled in, so a phone with
/// no system bundle still verifies Mozilla.
fn roots() -> Arc<RootCertStore> {
    static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let mut store = RootCertStore::empty();
            store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            Arc::new(store)
        })
        .clone()
}

fn config(alpn: &[&str]) -> Arc<ClientConfig> {
    client_config_with_roots(alpn, roots())
}

/// A client configuration over an explicit root store: the tunnels need the
/// same settings as the control plane, and a test needs to trust its own CA.
pub(crate) fn client_config_with_roots(
    alpn: &[&str],
    roots: Arc<RootCertStore>,
) -> Arc<ClientConfig> {
    let mut cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = alpn.iter().map(|p| p.as_bytes().to_vec()).collect();
    Arc::new(cfg)
}

/// The roots the client trusts.
pub(crate) fn root_store() -> Arc<RootCertStore> {
    roots()
}

/// Connect to `host:port` over TLS, offering `alpn` in order.
pub fn connect(
    host: &str,
    port: u16,
    alpn: &[&str],
    timeout: Duration,
) -> Result<TlsStream, Error> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::Network(format!("{host}:{port}: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(Error::Network(format!("{host}:{port}: no address")));
    }
    let mut last = String::new();
    let mut tcp = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last = format!("{addr}: {e}"),
        }
    }
    let tcp = tcp.ok_or_else(|| Error::Network(last))?;
    tcp.set_read_timeout(Some(timeout)).ok();
    tcp.set_write_timeout(Some(timeout)).ok();
    tcp.set_nodelay(true).ok();

    // An IP literal is a valid server name for rustls; a DNS name is too.
    let name = ServerName::try_from(host.to_string())
        .map_err(|e| Error::Network(format!("{host:?} is not a server name: {e}")))?;
    let conn = ClientConnection::new(config(alpn), name)
        .map_err(|e| Error::Network(format!("TLS setup for {host}: {e}")))?;
    let mut stream = StreamOwned::new(conn, tcp);
    // Finish the handshake now, so a failure is reported here and not on the
    // first read.
    stream
        .conn
        .complete_io(&mut stream.sock)
        .map_err(|e| Error::Network(format!("TLS handshake with {host}: {e}")))?;
    Ok(TlsStream { inner: stream })
}

/// Connect for the control plane: HTTP/2 if offered, otherwise HTTP/1.1.
pub fn control_plane(host: &str, timeout: Duration) -> Result<TlsStream, Error> {
    connect(host, 443, &["h2", "http/1.1"], timeout)
}

/// The tunnels' TLS, as a tokio stream: `h2` offered, handshake finished.
///
/// The tunnel runs on the runtime, so it needs a socket the runtime owns;
/// the control plane above stays blocking because one request per
/// connection has nothing to gain from async.
pub fn tunnel_io(host: &str, port: u16) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>, Error> {
    let config = client_config_with_roots(&["h2"], root_store());
    crate::runtime::block_on(async move {
        let tcp = tokio::net::TcpStream::connect((host, port))
            .await
            .map_err(|e| Error::Network(format!("{host}:{port}: {e}")))?;
        tcp.set_nodelay(true).ok();
        let connector = tokio_rustls::TlsConnector::from(config);
        let name = ServerName::try_from(host.to_string())
            .map_err(|e| Error::Network(format!("{host:?} is not a server name: {e}")))?;
        connector
            .connect(name, tcp)
            .await
            .map_err(|e| Error::Network(format!("TLS handshake with {host}: {e}")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The root store has to be non-empty, or every connection would fail
    /// with an unknown issuer.
    #[test]
    fn the_root_store_has_anchors() {
        assert!(roots().len() > 50, "roots: {}", roots().len());
    }

    /// A name with a port in it is not a server name; the caller separates
    /// them and this is what happens when it does not.
    #[test]
    fn a_host_with_a_port_is_not_a_server_name() {
        assert!(ServerName::try_from("vpn.mozilla.org:443".to_string()).is_err());
    }
}
