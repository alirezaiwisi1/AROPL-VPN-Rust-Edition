//! One error type for the transport, carrying enough for the UI to tell a
//! user what happened: a status, the server's own error number, and whether
//! signing in again is the only way forward.

use std::fmt;

/// What went wrong, in the shape the caller branches on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The request never reached the server: DNS, TCP, or TLS.
    Network(String),
    /// The server answered and the body says why. `body` is the server's own
    /// text, kept whole so a caller can read a field the display does not
    /// show (the account's spelling of an email, for one).
    Http {
        operation: String,
        status: u16,
        errno: i64,
        body: String,
        /// The credential was rejected: only a new sign-in helps.
        reauth: bool,
    },
    /// The response did not have the shape the protocol promises.
    Protocol(String),
    /// A stored credential is dead: the user has to sign in again.
    ReauthRequired,
    /// Mozilla's bot check refused the call; its challenge is not solved here.
    ChallengeBlocked,
}

impl Error {
    /// The FxA error number, when the server sent one.
    pub fn errno(&self) -> i64 {
        match self {
            Error::Http { errno, .. } => *errno,
            _ => 0,
        }
    }

    /// The HTTP status, when there was a response.
    pub fn status(&self) -> u16 {
        match self {
            Error::Http { status, .. } => *status,
            _ => 0,
        }
    }

    /// Whether retrying is pointless until the user signs in again.
    pub fn needs_sign_in(&self) -> bool {
        match self {
            Error::ReauthRequired => true,
            Error::Http { reauth, .. } => *reauth,
            _ => false,
        }
    }

    /// The value of a top-level string field in the server's error body.
    pub fn body_field(&self, name: &str) -> Option<String> {
        match self {
            Error::Http { body, .. } => field_of(body, name),
            _ => None,
        }
    }

    /// The server's error body.
    pub fn body(&self) -> &str {
        match self {
            Error::Http { body, .. } => body,
            _ => "",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Network(why) => write!(f, "{why}"),
            Error::Http {
                operation,
                status,
                errno,
                body,
                ..
            } => {
                let message = message_of(body);
                if *errno != 0 {
                    write!(f, "{operation} failed (HTTP {status}, errno {errno}): {message}")
                } else {
                    write!(f, "{operation} failed (HTTP {status}): {message}")
                }
            }
            Error::Protocol(why) => write!(f, "{why}"),
            Error::ReauthRequired => write!(f, "Firefox Account sign-in required"),
            Error::ChallengeBlocked => write!(
                f,
                "Mozilla's security check refused this request from this program"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Network(e.to_string())
    }
}

/// The readable part of a server error body: its `message`, or the text.
fn message_of(body: &str) -> String {
    #[derive(serde::Deserialize)]
    struct Payload {
        #[serde(default)]
        message: String,
    }
    if let Ok(p) = serde_json::from_str::<Payload>(body) {
        if !p.message.is_empty() {
            return p.message;
        }
    }
    body.chars().take(300).collect()
}

/// The value of a top-level string field in a server error body.
fn field_of(body: &str, name: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value.get(name)?.as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_preferred_over_the_raw_body() {
        let body = r#"{"code":400,"errno":120,"message":"Incorrect email case","email":"A@b.c"}"#;
        assert_eq!(message_of(body), "Incorrect email case");
        assert_eq!(field_of(body, "email").as_deref(), Some("A@b.c"));
    }

    #[test]
    fn a_plain_body_is_shown_as_is() {
        assert_eq!(message_of("Bad Gateway"), "Bad Gateway");
    }

    #[test]
    fn only_a_credential_rejection_asks_for_a_sign_in() {
        let rejected = Error::Http {
            operation: "refresh".into(),
            status: 401,
            errno: 108,
            body: "{}".into(),
            reauth: true,
        };
        assert!(rejected.needs_sign_in());
        let busy = Error::Http {
            operation: "sign-in".into(),
            status: 500,
            errno: 0,
            body: "{}".into(),
            reauth: false,
        };
        assert!(!busy.needs_sign_in());
    }
}
