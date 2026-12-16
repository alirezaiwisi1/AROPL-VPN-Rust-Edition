//! A minimal HTTP/1.1 client over the TLS stream.
//!
//! The control plane is a handful of JSON requests with no redirects, no
//! cookies, and no streaming: a full HTTP crate would be more code to audit
//! than the requests it carries. What is written here is only what those
//! requests need, and it is strict about what it accepts back — a response
//! that does not parse is an error, never a guess.

use crate::{tls, Error};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::time::Duration;

/// A request body, or none.
pub type Body = Option<Vec<u8>>;

/// One request the caller wants made. The fields are public because building
/// one is the caller's job; nothing else is inferred.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    /// How long the whole exchange may take.
    pub timeout: Duration,
}

impl Request {
    pub fn new(method: &str, url: &str) -> Self {
        Request {
            method: method.to_string(),
            url: url.to_string(),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(20),
        }
    }

    pub fn get(url: &str) -> Self {
        Self::new("GET", url)
    }

    pub fn post(url: &str, body: Vec<u8>) -> Self {
        let mut r = Self::new("POST", url);
        r.body = Some(body);
        r
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// One response: the status, the headers lowercased, and the decoded body.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
            .unwrap_or("")
    }

    /// The body as text, for the JSON and error paths.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Send `req`, over one TLS connection that is closed afterwards.
pub fn send(req: &Request) -> Result<Response, Error> {
    let (host, port, path) = split_url(&req.url)?;
    // HTTP/1.1 only: this function writes an HTTP/1.1 request, so offering h2
    // would let the server pick a protocol it then cannot read.
    let mut stream = tls::connect(&host, port, &["http/1.1"], req.timeout)?;

    let mut head = format!("{} {} HTTP/1.1\r\n", req.method, path);
    let has = |name: &str| req.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
    head.push_str(&format!("Host: {host}\r\n"));
    if !has("cookie") {
        let cookies = jar_cookies(&host);
        if !cookies.is_empty() {
            head.push_str(&format!("Cookie: {cookies}\r\n"));
        }
    }
    for (name, value) in &req.headers {
        // An empty Cookie only keeps the shared jar out (challenge.rs).
        if value.is_empty() && name.eq_ignore_ascii_case("cookie") {
            continue;
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    // The control plane takes identity encoding; a compressed response would
    // mean carrying a decompressor for no gain.
    if !has("accept-encoding") {
        head.push_str("Accept-Encoding: identity\r\n");
    }
    head.push_str("Connection: close\r\n");
    if let Some(body) = &req.body {
        if !has("content-length") {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|()| match &req.body {
            Some(body) => stream.write_all(body),
            None => Ok(()),
        })
        .and_then(|()| stream.flush())
        .map_err(|e| Error::Network(format!("{} {host}: {e}", req.method)))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| Error::Network(format!("reading {host}: {e}")))?;
    let resp = parse(&raw, req.method == "HEAD")?;
    if !has("cookie") {
        store_cookies(&host, resp.header("set-cookie"));
    }
    Ok(resp)
}

/// The cookies the control plane earned (Fastly's challenge cookie, for
/// one): `(domain, name, value)`, a domain matching itself and its
/// subdomains. A request that sets its own `Cookie` header bypasses it.
static JAR: std::sync::Mutex<Vec<(String, String, String)>> = std::sync::Mutex::new(Vec::new());

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// The `Cookie` header value for `host`, or "".
pub fn jar_cookies(host: &str) -> String {
    let jar = JAR.lock().unwrap_or_else(|e| e.into_inner());
    jar.iter()
        .filter(|(d, _, _)| domain_matches(host, d))
        .map(|(_, n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Keep a cookie for `domain` (and its subdomains), replacing one of the
/// same name.
pub fn set_cookie(domain: &str, name: &str, value: &str) {
    let mut jar = JAR.lock().unwrap_or_else(|e| e.into_inner());
    jar.retain(|(d, n, _)| !(d == domain && n == name));
    jar.push((domain.to_string(), name.to_string(), value.to_string()));
}

/// Parse `Set-Cookie` lines (one per line, as `parse` joins them) into
/// `(domain, name, value)`, the domain defaulting to `host`.
pub fn parse_set_cookies(host: &str, lines: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for line in lines.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else {
            continue;
        };
        let mut domain = host.to_string();
        for attr in parts {
            if let Some((k, v)) = attr.split_once('=') {
                if k.trim().eq_ignore_ascii_case("domain") {
                    domain = v.trim().trim_start_matches('.').to_ascii_lowercase();
                }
            }
        }
        out.push((domain, name.trim().to_string(), value.trim().to_string()));
    }
    out
}

fn store_cookies(host: &str, lines: &str) {
    for (d, n, v) in parse_set_cookies(host, lines) {
        set_cookie(&d, &n, &v);
    }
}

/// `GET https://{host}{path}` over an already open byte stream, such as a
/// tunnel through Mozilla's proxy: TLS to `host` inside it, HTTP/1.1, one
/// request. This is how the engine proves traffic flows.
pub fn get_over<S: Read + Write>(io: S, host: &str, path: &str) -> Result<Response, Error> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| Error::Network(format!("{host:?}: {e}")))?;
    let conn = rustls::ClientConnection::new(tls::client_config_with_roots(&["http/1.1"], tls::root_store()), name)
        .map_err(|e| Error::Network(format!("TLS setup for {host}: {e}")))?;
    let mut stream = rustls::StreamOwned::new(conn, io);
    let head = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        crate::user_agent()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| Error::Network(format!("GET {host}{path}: {e}")))?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            // A tunnel that ends without TLS close_notify still delivered
            // what it had; parse decides whether that was the whole answer.
            Err(e) if !raw.is_empty() => {
                let _ = e;
                break;
            }
            Err(e) => return Err(Error::Network(format!("reading {host}{path}: {e}"))),
        }
    }
    parse(&raw, false)
}

/// Split into the pieces the request line and HAWK both need.
fn split_url(url: &str) -> Result<(String, u16, String), Error> {
    let (scheme, rest, default_port) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r, 443u16)
    } else if let Some(r) = url.strip_prefix("http://") {
        ("http", r, 80)
    } else {
        return Err(Error::Protocol(format!("{url:?} is not an http(s) URL")));
    };
    if scheme != "https" {
        return Err(Error::Protocol(format!(
            "{url:?} is plain HTTP; the control plane is TLS-only"
        )));
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
            (h.to_string(), p.parse::<u16>().map_err(|e| Error::Protocol(e.to_string()))?)
        }
        _ => (authority.to_string(), default_port),
    };
    if host.is_empty() {
        return Err(Error::Protocol(format!("{url:?} has no host")));
    }
    Ok((host, port, path.to_string()))
}

/// Parse one response. Handles `Content-Length`, `Transfer-Encoding:
/// chunked`, and read-to-close, which is the only framing a `Connection:
/// close` request can get.
fn parse(raw: &[u8], head_only: bool) -> Result<Response, Error> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| Error::Protocol("response has no header terminator".into()))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| Error::Protocol("response head is not UTF-8".into()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(Error::Protocol(format!("not an HTTP/1.x response: {status_line:?}")));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error::Protocol(format!("no status code in {status_line:?}")))?;

    let mut headers = HashMap::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| Error::Protocol(format!("header line without a colon: {line:?}")))?;
        headers
            .entry(name.trim().to_ascii_lowercase())
            .and_modify(|v: &mut String| {
                // Repeated headers (Set-Cookie) stay apart, one per line.
                v.push('\n');
                v.push_str(value.trim());
            })
            .or_insert_with(|| value.trim().to_string());
    }

    if head_only || status == 204 || status == 304 {
        return Ok(Response {
            status,
            headers,
            body: Vec::new(),
        });
    }

    let rest = &raw[split + 4..];
    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        dechunk(rest)?
    } else if let Some(len) = headers.get("content-length") {
        let len: usize = len
            .trim()
            .parse()
            .map_err(|_| Error::Protocol("bad Content-Length".into()))?;
        if rest.len() < len {
            return Err(Error::Protocol(format!(
                "body is {} bytes, Content-Length says {len}",
                rest.len()
            )));
        }
        rest[..len].to_vec()
    } else {
        rest.to_vec()
    };
    Ok(Response {
        status,
        headers,
        body,
    })
}

fn dechunk(mut rest: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    loop {
        let end = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| Error::Protocol("chunked body ends inside a size line".into()))?;
        let size_line = std::str::from_utf8(&rest[..end])
            .map_err(|_| Error::Protocol("chunk size is not ASCII".into()))?;
        // A chunk size may carry extensions after a semicolon; the number is
        // the part before it.
        let size_text = size_line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| Error::Protocol(format!("bad chunk size {size_text:?}")))?;
        rest = &rest[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size + 2 {
            return Err(Error::Protocol("chunked body ends inside a chunk".into()));
        }
        out.extend_from_slice(&rest[..size]);
        if &rest[size..size + 2] != b"\r\n" {
            return Err(Error::Protocol("chunk is not followed by CRLF".into()));
        }
        rest = &rest[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_bytes(raw: &[u8]) -> Result<Response, Error> {
        parse(raw, false)
    }

    #[test]
    fn reads_a_content_length_response() {
        let r = parse_bytes(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.text(), "{}");
        assert_eq!(r.header("content-type"), "application/json");
        assert!(r.ok());
    }

    #[test]
    fn reads_a_chunked_response() {
        let r = parse_bytes(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n").unwrap();
        assert_eq!(r.text(), "{}");
    }

    /// A body shorter than its Content-Length is a truncated response, not an
    /// empty one: saying "ok" here would hide a lost answer.
    #[test]
    fn a_short_body_is_an_error() {
        assert!(parse_bytes(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort").is_err());
    }

    #[test]
    fn an_error_status_still_parses() {
        let r = parse_bytes(b"HTTP/1.1 406 Not Acceptable\r\nContent-Length: 0\r\n\r\n").unwrap();
        assert_eq!(r.status, 406);
        assert!(!r.ok());
        assert!(r.body.is_empty());
    }

    #[test]
    fn a_response_without_headers_is_refused() {
        assert!(parse_bytes(b"garbage").is_err());
        assert!(parse_bytes(b"HTTP/1.1 200\r\n\r\n").is_ok());
    }

    #[test]
    fn set_cookie_lines_keep_their_domain() {
        let r = parse_bytes(b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1; Path=/\r\nSet-Cookie: b=2; Domain=.firefox.com; Secure\r\nContent-Length: 0\r\n\r\n").unwrap();
        let c = parse_set_cookies("accounts.firefox.com", r.header("set-cookie"));
        assert_eq!(c[0], ("accounts.firefox.com".into(), "a".into(), "1".into()));
        assert_eq!(c[1], ("firefox.com".into(), "b".into(), "2".into()));
        assert!(domain_matches("api.accounts.firefox.com", "firefox.com"));
        assert!(!domain_matches("evilfirefox.com", "firefox.com"));
    }

    #[test]
    fn urls_split_for_the_request_line() {
        assert_eq!(
            split_url("https://vpn.mozilla.org/api/v1/fpn/token").unwrap(),
            ("vpn.mozilla.org".to_string(), 443, "/api/v1/fpn/token".to_string())
        );
        assert_eq!(
            split_url("https://example.com:8443/x?y=1").unwrap(),
            ("example.com".to_string(), 8443, "/x?y=1".to_string())
        );
        assert!(split_url("http://example.com/").is_err(), "plain HTTP must be refused");
        assert!(split_url("gopher://example.com/").is_err());
    }

    #[test]
    fn chunked_bodies_ending_early_are_refused() {
        assert!(dechunk(b"5\r\nab\r\n").is_err());
        assert!(dechunk(b"zz\r\n").is_err());
    }
}
