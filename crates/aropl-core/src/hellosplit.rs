//! How the TLS ClientHello goes out, for a network that filters by server
//! name: whole, or split in two TCP segments.

pub const AUTO: &str = "auto";
pub const OFF: &str = "off";
pub const SNI: &str = "sni";
pub const FIRST_BYTE: &str = "first-byte";
pub const RECORD: &str = "record";

/// Whether `mode` is a `network.hello_split` choice (empty means auto).
pub fn valid(mode: &str) -> bool {
    matches!(mode, "" | AUTO | OFF | SNI | FIRST_BYTE | RECORD)
}

/// The effective mode: empty is auto.
pub fn effective(mode: &str) -> &str {
    if mode.is_empty() {
        AUTO
    } else {
        mode
    }
}

/// The byte offsets that split a ClientHello for `mode`, given the offset of
/// the server name's first byte inside the hello: `sni` cuts inside the
/// name, `record` cuts inside the name in two TLS records, `first-byte`
/// after the first byte. `None` means send it whole.
pub fn split_points(mode: &str, sni_offset: usize) -> Option<Vec<usize>> {
    match effective(mode) {
        SNI => Some(vec![sni_offset + 2]),
        RECORD => Some(vec![sni_offset, sni_offset + 3]),
        FIRST_BYTE => Some(vec![1]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices() {
        assert!(valid(""));
        assert!(valid("record"));
        assert!(!valid("half"));
    }

    #[test]
    fn splits() {
        assert_eq!(split_points("", 10), None);
        assert_eq!(split_points("off", 10), None);
        assert_eq!(split_points("sni", 10), Some(vec![12]));
        assert_eq!(split_points("first-byte", 10), Some(vec![1]));
        assert_eq!(split_points("record", 10), Some(vec![10, 13]));
    }
}
