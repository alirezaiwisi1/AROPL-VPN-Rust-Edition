//! Which transport carries the tunnels, and when to give up on one.
//!
//! The user chooses HTTP/2, HTTP/3 or HTTP/1.1; when the chosen one does not
//! connect, or keeps failing once connected, the others are used instead for
//! that session until the network changes. What the user wants is to connect —
//! the setting itself is left as it is.
//!
//! HTTP/3 is tried only when chosen: a network that blocks much rarely lets
//! QUIC through, so trying it would only add a wait. HTTP/2 gives way to
//! HTTP/1.1 only when HTTP/2 itself fails (the server refuses it, or its
//! connection breaks the protocol): both take the same path of TCP and TLS, so
//! an address that does not answer fails HTTP/1.1 too — and worse, since it
//! needs a connection per tunnel where HTTP/2 needs one. From HTTP/1.1 and
//! HTTP/3, any failure moves on.

/// One TLS connection over TCP for every tunnel.
pub const TRANSPORT_H2: &str = "h2";
/// QUIC over UDP.
pub const TRANSPORT_H3: &str = "h3";
/// A TLS connection per tunnel.
pub const TRANSPORT_H1: &str = "h1";

/// How many failures in a row of a connected transport move to the next.
/// Fewer than the server failover's strikes, so another transport is tried
/// before another server.
pub const TRANSPORT_STRIKES: u32 = 2;

/// The transports to try: `preferred` first, then HTTP/2 and HTTP/1.1.
pub fn transport_order(preferred: &str) -> Vec<String> {
    let preferred = match preferred {
        TRANSPORT_H2 | TRANSPORT_H3 | TRANSPORT_H1 => preferred,
        _ => TRANSPORT_H2,
    };
    let mut order = vec![preferred.to_string()];
    for candidate in [TRANSPORT_H2, TRANSPORT_H1] {
        if candidate != preferred {
            order.push(candidate.to_string());
        }
    }
    order
}

/// A transport's name for people.
pub fn transport_name(transport: &str) -> &'static str {
    match transport {
        TRANSPORT_H3 => "HTTP/3",
        TRANSPORT_H1 => "HTTP/1.1",
        _ => "HTTP/2",
    }
}

/// Whether a failure is HTTP/2's own — the server did not take it, or the
/// connection broke the protocol — rather than the path's.
///
/// The transport layer knows exactly which error it got; this decides from
/// the error's text because the alternative would be a second error type for
/// a distinction only this function draws.
pub fn is_http2_failure(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("did not negotiate http/2")
        || error.contains("h2 protocol error")
        || error.contains("goaway")
        || error.contains("connection error")
}

/// A controller's transport: the one in use, of the order to try, and the
/// failures in a row of it.
#[derive(Clone, Debug)]
pub struct TransportState {
    order: Vec<String>,
    at: usize,
    strikes: u32,
}

impl Default for TransportState {
    fn default() -> Self {
        TransportState::new(&[])
    }
}

impl TransportState {
    /// The state over `order`, or HTTP/2 alone when it is empty.
    pub fn new(order: &[String]) -> TransportState {
        let order = if order.is_empty() {
            vec![TRANSPORT_H2.to_string()]
        } else {
            order.to_vec()
        };
        TransportState {
            order,
            at: 0,
            strikes: 0,
        }
    }

    /// The transport in use.
    pub fn current(&self) -> &str {
        &self.order[self.at]
    }

    /// The order starting at the transport in use, so a later wake starts
    /// where this one ended.
    pub fn from_current(&self) -> Vec<String> {
        let mut out = self.order[self.at..].to_vec();
        out.extend_from_slice(&self.order[..self.at]);
        out
    }

    /// Move to the next transport after a failure that is the server's or the
    /// path's; false at the last one or when the failure does not justify it.
    pub fn advance(&mut self, error: &str) -> bool {
        if self.at + 1 >= self.order.len() {
            return false;
        }
        // From HTTP/2, only HTTP/2's own failures justify the move: the same
        // path would fail HTTP/1.1 the same way.
        if self.current() == TRANSPORT_H2
            && self.order[self.at + 1] == TRANSPORT_H1
            && !is_http2_failure(error)
        {
            return false;
        }
        self.at += 1;
        self.strikes = 0;
        true
    }

    /// Count a failure against a connected transport and move on after
    /// `TRANSPORT_STRIKES` in a row; true when it moved.
    pub fn strike(&mut self, error: &str) -> bool {
        if self.at + 1 >= self.order.len() {
            return false;
        }
        self.strikes += 1;
        if self.strikes < TRANSPORT_STRIKES {
            return false;
        }
        self.advance(error)
    }

    /// Clear the failures in a row: a tunnel opened.
    pub fn worked(&mut self) {
        self.strikes = 0;
    }

    /// Go back to `first`, the user's choice.
    ///
    /// A controller a wake built from `from_current` has its order starting at
    /// the fallback, so it is turned back to start at `first`; when `first` is
    /// not in the order, to the order's start.
    pub fn reset(&mut self, first: &str) {
        if let Some(index) = self.order.iter().position(|t| t == first) {
            self.order = self.from_index(index);
        }
        self.at = 0;
        self.strikes = 0;
    }

    /// The transports in the order they will be tried.
    pub fn order(&self) -> &[String] {
        &self.order
    }

    fn from_index(&self, index: usize) -> Vec<String> {
        let mut out = self.order[index..].to_vec();
        out.extend_from_slice(&self.order[..index]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_chosen_transport_comes_first() {
        assert_eq!(
            transport_order(TRANSPORT_H3),
            order(&["h3", "h2", "h1"])
        );
        assert_eq!(
            transport_order(TRANSPORT_H1),
            order(&["h1", "h2"])
        );
        assert_eq!(
            transport_order(TRANSPORT_H2),
            order(&["h2", "h1"])
        );
        // An unknown setting falls back to the default rather than failing.
        assert_eq!(transport_order("socks5"), order(&["h2", "h1"]));
    }

    #[test]
    fn names_are_for_people() {
        assert_eq!(transport_name(TRANSPORT_H3), "HTTP/3");
        assert_eq!(transport_name(TRANSPORT_H1), "HTTP/1.1");
        assert_eq!(transport_name(TRANSPORT_H2), "HTTP/2");
    }

    /// HTTP/2 gives way to HTTP/1.1 only for HTTP/2's own failures: a dead
    /// address fails both the same way, and HTTP/1.1 costs more.
    #[test]
    fn http2_yields_only_to_its_own_failures() {
        let mut state = TransportState::new(&order(&["h2", "h1"]));
        assert!(!state.advance("connect: network is unreachable"));
        assert_eq!(state.current(), "h2");
        assert!(state.advance("the server did not negotiate HTTP/2"));
        assert_eq!(state.current(), "h1");
    }

    /// From HTTP/3, any failure moves on: QUIC is the one that a hostile
    /// network blocks.
    #[test]
    fn http3_yields_to_any_failure() {
        let mut state = TransportState::new(&order(&["h3", "h2", "h1"]));
        assert!(state.advance("QUIC handshake timed out"));
        assert_eq!(state.current(), "h2");
    }

    /// Two strikes in a row move on; one is a hiccup, and an opened tunnel
    /// clears the count.
    #[test]
    fn two_failures_in_a_row_move_on() {
        let mut state = TransportState::new(&order(&["h1", "h2"]));
        assert!(!state.strike("the tunnel closed"));
        state.worked();
        assert!(!state.strike("the tunnel closed"));
        assert!(!state.strike("the tunnel closed") == false);
        assert_eq!(state.current(), "h2");
    }

    #[test]
    fn the_order_survives_a_wake() {
        let mut state = TransportState::new(&order(&["h3", "h2", "h1"]));
        assert!(state.advance("QUIC blocked"));
        assert_eq!(state.from_current(), order(&["h2", "h1", "h3"]));
        // A wake builds from that order, so the user's choice is restored.
        let mut woken = TransportState::new(&state.from_current());
        assert_eq!(woken.current(), "h2");
        woken.reset(TRANSPORT_H3);
        assert_eq!(woken.current(), "h3");
        assert_eq!(woken.order(), &order(&["h3", "h2", "h1"]));
    }

    #[test]
    fn the_last_transport_does_not_advance() {
        let mut state = TransportState::new(&order(&["h1"]));
        assert!(!state.advance("any failure"));
        assert!(!state.strike("any failure"));
    }
}
