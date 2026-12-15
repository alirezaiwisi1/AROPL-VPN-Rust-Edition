//! The account and server-list API endpoint (Mozilla's Guardian).
//!
//! `url` is the only part the core needs; the client lives in
//! `aropl-transport`, which owns the TLS stack.

/// The default Guardian endpoint.
pub const DEFAULT_ENDPOINT: &str = "https://vpn.mozilla.org";

/// The Guardian URL of `path`, at `endpoint` (or the default when empty).
pub fn url(endpoint: &str, path: &str) -> String {
    let base = if endpoint.trim().is_empty() {
        DEFAULT_ENDPOINT
    } else {
        endpoint.trim()
    };
    format!("{}{}", base.trim_end_matches('/'), path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_paths() {
        assert_eq!(
            url("", "/api/v1/vpn/device"),
            "https://vpn.mozilla.org/api/v1/vpn/device"
        );
        assert_eq!(
            url("https://relay.example/", "/api/v1/vpn/dns"),
            "https://relay.example/api/v1/vpn/dns"
        );
    }
}
