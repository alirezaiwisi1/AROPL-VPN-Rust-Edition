//! Whether this device reaches the internet at all, outside the tunnel, so
//! a failed connection to Mozilla can be told apart from a device without
//! internet: a network that filters Mozilla answers these checks, one
//! without internet does not.
//!
//! It asks the connectivity checks of Google, Microsoft, Apple, and Baidu
//! (which answers in China), all at once over plain HTTP; any expected
//! answer means online. A captive portal's redirect or page is not one.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Bounds one check.
pub const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    /// No check was made.
    Unknown,
    /// At least one check site answered as expected.
    Online,
    /// None did within the timeout.
    Offline,
}

struct Site {
    host: &'static str,
    path: &'static str,
    /// What a working internet answers.
    expect_status: u16,
    expect_body: &'static str,
}

const SITES: [Site; 4] = [
    Site {
        host: "connectivitycheck.gstatic.com",
        path: "/generate_204",
        expect_status: 204,
        expect_body: "",
    },
    Site {
        host: "www.msftconnecttest.com",
        path: "/connecttest.txt",
        expect_status: 200,
        expect_body: "Microsoft Connect Test",
    },
    Site {
        host: "captive.apple.com",
        path: "/hotspot-detect.html",
        expect_status: 200,
        expect_body: "Success",
    },
    Site {
        host: "www.baidu.com",
        path: "/",
        expect_status: 200,
        expect_body: "baidu",
    },
];

/// Whether an HTTP response from a check site is the expected answer.
fn is_expected(site: &Site, status: u16, body: &[u8]) -> bool {
    if site.expect_status == 204 && status == 204 {
        return true;
    }
    status == site.expect_status
        && String::from_utf8_lossy(body).contains(site.expect_body)
}

/// Ask every site at once and return Online at the first expected answer.
/// The check is about the network itself, so it never goes through the
/// tunnel.
pub fn check() -> ResultKind {
    let started = Instant::now();
    let flags: Vec<bool> = std::thread::scope(|scope| {
        let handles: Vec<_> = SITES
            .iter()
            .map(|site| scope.spawn(move || probe(site, started)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(false))
            .collect()
    });
    if flags.iter().any(|ok| *ok) {
        ResultKind::Online
    } else if started.elapsed() > TIMEOUT * 2 {
        ResultKind::Unknown
    } else {
        ResultKind::Offline
    }
}

fn probe(site: &'static Site, started: Instant) -> bool {
    let remaining = TIMEOUT.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return false;
    }
    let Ok(mut addrs) = (site.host, 80u16).to_socket_addrs() else {
        return false;
    };
    let Some(addr) = addrs.next() else {
        return false;
    };
    let addr: SocketAddr = addr;
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, remaining) else {
        return false;
    };
    stream.set_read_timeout(Some(remaining)).ok();
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: aropl-vpn\r\n\r\n",
        site.path, site.host
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut buf = Vec::new();
    if stream.take(8192).read_to_end(&mut buf).is_err() {
        return false;
    }
    let Some(header_end) = find(&buf, b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let Some(status) = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
    else {
        return false;
    };
    let body = &buf[header_end + 4..];
    // A redirect is a captive portal's, not the expected answer.
    if (300..400).contains(&status) {
        return false;
    }
    is_expected(site, status, body)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_answers() {
        let google = &SITES[0];
        assert!(is_expected(google, 204, b""));
        assert!(!is_expected(google, 200, b"<html>"));
        let microsoft = &SITES[1];
        assert!(is_expected(microsoft, 200, b"Microsoft Connect Test"));
        assert!(!is_expected(microsoft, 200, b"portal"));
        let apple = &SITES[2];
        assert!(is_expected(apple, 200, b"<HTML><!-- Success --></HTML>"));
    }

    #[test]
    fn finds_header_end() {
        assert_eq!(find(b"a\r\n\r\nb", b"\r\n\r\n"), Some(1));
        assert_eq!(find(b"none", b"\r\n\r\n"), None);
    }
}
