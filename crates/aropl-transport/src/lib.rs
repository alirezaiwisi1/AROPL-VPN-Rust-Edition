//! AROPL VPN's transport: the TLS stack, the control-plane calls to Mozilla's
//! FxA and Guardian, and (in later stages) the tunnels.
//!
//! Every layer under this crate is a maintained library — `rustls` with
//! `ring` for TLS and crypto — because a hand-rolled handshake or MAC is a
//! vulnerability, not a feature. What is written here is the protocol shape
//! Mozilla's servers expect: the FxA onepw credential derivation, HAWK
//! request signing, and Guardian's token endpoints.

pub mod challenge;
mod error;
pub mod engine;
mod hawk;
pub mod fxa;
pub mod guardian;
pub mod h1tunnel;
pub mod h2tunnel;
pub mod http;
pub mod runtime;
pub mod socks5;
pub mod tls;

pub use error::Error;
pub use hawk::{hawk_credentials, hawk_header};
pub use http::{Body, Request, Response};
pub use tls::{connect, tunnel_io, TlsStream};

/// A URL-safe base64 without padding, for the listener's password.
pub fn base64_url(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The Firefox release whose hello and User-Agent this build presents.
pub const FIREFOX_MAJOR: u32 = 158;

/// The User-Agent the built-in VPN sends, which the control plane expects:
/// desktop Firefox, since the VPN is a desktop feature.
pub fn user_agent() -> String {
    format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:{FIREFOX_MAJOR}.0) Gecko/20100101 Firefox/{FIREFOX_MAJOR}.0"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_names_firefox_like_the_control_plane_expects() {
        let ua = user_agent();
        assert!(ua.starts_with("Mozilla/5.0 (Windows NT 10.0; Win64; x64"));
        assert!(ua.contains("Firefox/158.0"));
    }
}
