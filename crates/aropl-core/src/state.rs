//! The connection's state machine: what the UI shows, and what the core does
//! when the network changes. Pure transitions and timestamps, no I/O, so it
//! is testable without a device.

use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Not connected, and not trying.
    Off,
    /// Opening the session (the account, the upstream server, the tunnel).
    Connecting,
    /// The tunnel carries traffic.
    On { endpoint: String },
    /// The tunnel stopped and is being opened again (a network change, or
    /// the session dropping).
    Reconnecting { attempt: u32 },
    /// Idle: the upstream session closed after `proxy.idle_sleep`; the next
    /// connection wakes it without waiting for the user.
    Sleeping,
    /// The last attempt failed; `reason` is what to show.
    Failed { reason: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The user switched the VPN on.
    Connect,
    /// The user switched it off.
    Disconnect,
    /// The session is up, at `endpoint`.
    Connected { endpoint: String },
    /// Opening the session failed.
    Failed { reason: String },
    /// The device's network came up or went away.
    NetworkChanged { up: bool },
    /// `proxy.idle_sleep` elapsed with nothing to carry.
    IdleTimeout,
    /// A new connection wants the tunnel while it sleeps.
    Activity,
    /// The reconnect timer fired.
    Retry,
}

/// The connection as a whole: the state, the last error, and whether a
/// switch-on is in progress.
#[derive(Debug)]
pub struct Connection {
    state: State,
    last_error: String,
    /// True while the user asked for the VPN and it is not up yet.
    pending: bool,
    network_up: bool,
    attempt: u32,
    retry_at: Option<Instant>,
    /// How long to wait before each reconnect attempt.
    pub retry_delay: Duration,
    /// How many times to retry before reporting a failure.
    pub max_attempts: u32,
}

impl Default for Connection {
    fn default() -> Self {
        Connection {
            state: State::Off,
            last_error: String::new(),
            pending: false,
            network_up: true,
            attempt: 0,
            retry_at: None,
            retry_delay: Duration::from_secs(3),
            max_attempts: 5,
        }
    }
}

impl Connection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn is_on(&self) -> bool {
        matches!(self.state, State::On { .. })
    }

    pub fn is_sleeping(&self) -> bool {
        matches!(self.state, State::Sleeping)
    }

    /// True while the user asked for the VPN and it is not up yet.
    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn last_error(&self) -> &str {
        &self.last_error
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// When the next automatic retry is due, for the UI's countdown.
    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    /// Apply an event; returns the visible state after it.
    pub fn apply(&mut self, event: Event, now: Instant) -> &State {
        match event {
            Event::Connect => {
                self.pending = true;
                self.attempt = 0;
                self.retry_at = None;
                self.last_error.clear();
                self.state = State::Connecting;
            }
            Event::Disconnect => {
                self.pending = false;
                self.retry_at = None;
                self.attempt = 0;
                self.last_error.clear();
                self.state = State::Off;
            }
            Event::Connected { endpoint } => {
                self.pending = false;
                self.attempt = 0;
                self.retry_at = None;
                self.last_error.clear();
                self.state = State::On { endpoint };
            }
            Event::Failed { reason } => {
                self.last_error = reason.clone();
                // With the network down there is nothing to retry against.
                if !self.network_up || self.attempt >= self.max_attempts {
                    self.pending = false;
                    self.retry_at = None;
                    self.state = State::Failed { reason };
                } else {
                    self.attempt += 1;
                    self.retry_at = Some(now + self.retry_delay * self.attempt);
                    self.state = State::Reconnecting {
                        attempt: self.attempt,
                    };
                }
            }
            Event::NetworkChanged { up } => {
                self.network_up = up;
                match (&self.state, up) {
                    // The network came back while the VPN was wanted.
                    (State::Reconnecting { .. }, true) => {
                        self.retry_at = Some(now);
                    }
                    (State::Failed { .. }, true) if self.pending => {
                        self.state = State::Connecting;
                    }
                    // A change under a live tunnel: open it again, since the
                    // old path is gone.
                    (State::On { .. }, _) => {
                        self.pending = true;
                        self.attempt = 1;
                        self.retry_at = Some(now + self.retry_delay);
                        self.state = State::Reconnecting { attempt: 1 };
                    }
                    (State::Connecting, false) => {
                        self.state = State::Reconnecting { attempt: self.attempt.max(1) };
                        self.retry_at = Some(now + self.retry_delay);
                    }
                    _ => {}
                }
            }
            Event::IdleTimeout => {
                if matches!(self.state, State::On { .. }) {
                    self.state = State::Sleeping;
                }
            }
            Event::Activity => {
                if matches!(self.state, State::Sleeping) {
                    self.state = State::Connecting;
                }
            }
            Event::Retry => {
                if let State::Reconnecting { .. } = self.state {
                    self.state = State::Connecting;
                }
            }
        }
        &self.state
    }

    /// Whether the next automatic retry is due at `now`.
    pub fn retry_due(&self, now: Instant) -> bool {
        matches!(self.state, State::Reconnecting { .. })
            && self.retry_at.map(|at| now >= at).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_and_disconnect() {
        let mut c = Connection::new();
        let now = Instant::now();
        assert_eq!(c.apply(Event::Connect, now), &State::Connecting);
        assert!(c.pending());
        assert_eq!(
            c.apply(
                Event::Connected {
                    endpoint: "ber1.example:443".into()
                },
                now
            ),
            &State::On {
                endpoint: "ber1.example:443".into()
            }
        );
        assert!(!c.pending());
        assert!(c.is_on());
        assert_eq!(c.apply(Event::Disconnect, now), &State::Off);
        assert!(c.last_error().is_empty());
    }

    #[test]
    fn failures_retry_then_report() {
        let mut c = Connection::new();
        let now = Instant::now();
        c.apply(Event::Connect, now);
        for attempt in 1..=5 {
            let state = c.apply(
                Event::Failed {
                    reason: format!("attempt {attempt}"),
                },
                now,
            );
            assert_eq!(state, &State::Reconnecting { attempt });
            assert!(c.pending(), "a retry keeps the switch on");
            assert!(c.retry_due(now + Duration::from_secs(60)));
            c.apply(Event::Retry, now);
        }
        let state = c.apply(
            Event::Failed {
                reason: "gave up".into(),
            },
            now,
        );
        assert_eq!(
            state,
            &State::Failed {
                reason: "gave up".into()
            }
        );
        assert!(!c.pending());
        assert_eq!(c.last_error(), "gave up");
    }

    #[test]
    fn network_loss_reconnects() {
        let mut c = Connection::new();
        let now = Instant::now();
        c.apply(Event::Connect, now);
        c.apply(
            Event::Connected {
                endpoint: "x:443".into(),
            },
            now,
        );
        assert_eq!(
            c.apply(Event::NetworkChanged { up: false }, now),
            &State::Reconnecting { attempt: 1 }
        );
        assert!(c.pending());
        c.apply(Event::NetworkChanged { up: true }, now);
        assert!(c.retry_due(now), "a returning network retries at once");
    }

    #[test]
    fn no_retry_without_network() {
        let mut c = Connection::new();
        let now = Instant::now();
        c.apply(Event::Connect, now);
        c.apply(Event::NetworkChanged { up: false }, now);
        let state = c.apply(
            Event::Failed {
                reason: "offline".into(),
            },
            now,
        );
        assert_eq!(
            state,
            &State::Failed {
                reason: "offline".into()
            }
        );
    }

    #[test]
    fn idle_sleep_and_wake() {
        let mut c = Connection::new();
        let now = Instant::now();
        c.apply(Event::Connect, now);
        c.apply(
            Event::Connected {
                endpoint: "x:443".into(),
            },
            now,
        );
        assert_eq!(c.apply(Event::IdleTimeout, now), &State::Sleeping);
        assert!(c.is_sleeping());
        assert_eq!(c.apply(Event::Activity, now), &State::Connecting);
    }
}
