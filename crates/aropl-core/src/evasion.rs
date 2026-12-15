//! The WARP engine's custom server name: one the network lets through,
//! such as chatgpt.com.

/// Whether `name` is a host name (letters, digits, dots and hyphens; no
/// scheme, port, or space).
pub fn valid_sni(name: &str) -> bool {
    if name.len() > 253 || name.is_empty() {
        return false;
    }
    name.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names() {
        assert!(valid_sni("chatgpt.com"));
        assert!(valid_sni("a.b-c.example"));
        assert!(!valid_sni("https://chatgpt.com"));
        assert!(!valid_sni("chatgpt.com:443"));
        assert!(!valid_sni("-bad.example"));
        assert!(!valid_sni("bad..example"));
        assert!(!valid_sni("has space"));
        assert!(!valid_sni(""));
    }
}
