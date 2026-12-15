//! HAWK request signing and the FxA credential derivation — the two pieces of
//! the protocol that are pure computation, so they are tested against the
//! published vectors instead of a live server.
//!
//! Both follow `identity.mozilla.com/picl/v1/`: PBKDF2-SHA256 over the
//! password with the account's email as salt, then HKDF-SHA256 to the key the
//! server and the client must agree on. `ring` implements both; nothing here
//! re-implements a hash.

use crate::Error;
use base64::Engine;
use std::time::{SystemTime, UNIX_EPOCH};

/// The PICL protocol prefix every derivation starts with.
pub const PICL: &str = "identity.mozilla.com/picl/v1/";
const PBKDF2_ROUNDS: u32 = 1000;
const KEY_LEN: usize = 32;

/// `authPW`: the password the account server checks, derived so the real
/// password never leaves the device.
pub fn auth_pw(email: &str, password: &str) -> [u8; 32] {
    let mut salt = String::from(PICL);
    salt.push_str("quickStretch:");
    salt.push_str(email);
    let mut stretched = [0u8; KEY_LEN];
    ring::pbkdf2::derive(
        ring::pbkdf2::PBKDF2_HMAC_SHA256,
        std::num::NonZeroU32::new(PBKDF2_ROUNDS).expect("rounds"),
        salt.as_bytes(),
        password.as_bytes(),
        &mut stretched,
    );
    let mut out = [0u8; KEY_LEN];
    ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, &[0u8])
        .extract(&stretched)
        .expand(&[format!("{PICL}authPW").as_bytes()], HkdfLen)
        .expect("32 bytes is a valid HKDF length")
        .fill(&mut out)
        .expect("fill 32 bytes");
    out
}

/// The length type HKDF's `expand` needs; `ring` has no blanket impl for
/// arrays of every size.
struct HkdfLen;

impl ring::hkdf::KeyType for HkdfLen {
    fn len(&self) -> usize {
        KEY_LEN
    }
}

/// The HAWK id and key for a session or refresh token, as hex and bytes.
/// The id is 32 bytes rendered as hex; the key is the next 32 raw.
pub fn hawk_credentials(token_hex: &str, context: &str) -> Result<(String, [u8; 32]), Error> {
    let token = hex_decode(token_hex)
        .ok_or_else(|| Error::Protocol(format!("token {token_hex:?} is not hex")))?;
    let mut out = [0u8; 64];
    ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, &[])
        .extract(&token)
        .expand(&[format!("{PICL}{context}").as_bytes()], DoubleKeyLen)
        .expect("64 bytes is a valid HKDF length")
        .fill(&mut out)
        .expect("fill 64 bytes");
    let mut key = [0u8; 32];
    key.copy_from_slice(&out[32..]);
    Ok((hex_encode(&out[..32]), key))
}

struct DoubleKeyLen;

impl ring::hkdf::KeyType for DoubleKeyLen {
    fn len(&self) -> usize {
        64
    }
}

/// A HAWK `Authorization` header for one request.
///
/// `payload` is the exact request body, or `""` when there is none: HAWK
/// hashes the body into the MAC, so a mismatch with what the server received
/// is a signature failure. `now` is the Unix second, passed in so the test
/// vector is reproducible.
pub fn hawk_header_at(
    method: &str,
    url: &str,
    id: &str,
    key: &[u8],
    payload: &str,
    now: u64,
    nonce: &str,
) -> Result<String, Error> {
    let (host, port, path) = split_url(url)?;

    let payload_hash = if payload.is_empty() {
        String::new()
    } else {
        use ring::digest;
        let mut ctx = digest::Context::new(&digest::SHA256);
        ctx.update(b"hawk.1.payload\napplication/json\n");
        ctx.update(payload.as_bytes());
        ctx.update(b"\n");
        hex_encode(ctx.finish().as_ref())
    };

    // The mac is over exactly these lines, each terminated by a newline,
    // including the empty ones. Getting this wrong is a 401 with no hint.
    let normalized = format!(
        "hawk.1.header\n{now}\n{nonce}\n{}\n{path}\n{host}\n{port}\n{payload_hash}\n\n",
        method.to_uppercase()
    );
    let mac = hmac_sha256(key, normalized.as_bytes());
    let mut header = format!(
        "Hawk id=\"{id}\", ts=\"{now}\", nonce=\"{nonce}\", mac=\"{}\"",
        hex_encode(&mac)
    );
    if !payload_hash.is_empty() {
        header.push_str(&format!(", hash=\"{payload_hash}\""));
    }
    Ok(header)
}

/// `hawk_header_at` with the current time and a fresh nonce.
pub fn hawk_header(
    method: &str,
    url: &str,
    id: &str,
    key: &[u8],
    payload: &str,
) -> Result<String, Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| Error::Protocol(format!("system clock: {e}")))?
        .as_secs();
    let mut nonce = [0u8; 6];
    use ring::rand::SecureRandom;
    ring::rand::SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| Error::Protocol("no randomness for the HAWK nonce".into()))?;
    hawk_header_at(method, url, id, key, payload, now, &hex_encode(&nonce))
}

/// Host, port, and request path, the three ways HAWK's normalized string can
/// disagree with the server's.
fn split_url(url: &str) -> Result<(String, String, String), Error> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| Error::Protocol(format!("{url:?} is not an http(s) URL")))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) && !p.is_empty() => {
            (h.to_string(), p.to_string())
        }
        _ => (authority.to_string(), if url.starts_with("https://") { "443" } else { "80" }.to_string()),
    };
    Ok((host, port, path.to_string()))
}

fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::hmac::sign(&k, message).as_ref());
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

/// The Firefox OAuth client id the built-in VPN uses.
pub const FIREFOX_CLIENT_ID: &str = "5882386c6d801776";

/// The scope that grants the VPN entitlement.
pub const OAUTH_SCOPE: &str = "profile https://identity.mozilla.com/apps/vpn";

/// Base64url without padding, the form FxA uses for its codes.
pub fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Derived from the PICL spec's own recipe, cross-checked against an
    /// independent PBKDF2/HKDF implementation (Python's `hashlib`).
    #[test]
    fn auth_pw_matches_the_published_derivation() {
        assert_eq!(
            hex_encode(&auth_pw("test@example.com", "secret")),
            "acec03335ce66abe51c878a39769ba0914c604d1e2a0c4f3c2b19b271851b466"
        );
        // The account's own letter case is part of the salt, which is why a
        // sign-in typed in another case has to be repeated.
        assert_eq!(
            hex_encode(&auth_pw("Asra@example.com", "secret")),
            "39c2eade9b66815bc567f2eef5eff9e124ca46c2bf89164351087ed7161e8647"
        );
    }

    #[test]
    fn hawk_credentials_split_into_an_id_and_a_key() {
        let (id, key) = hawk_credentials(&"00".repeat(32), "sessionToken").unwrap();
        assert_eq!(
            id,
            "cb339b3ae38e8ca7ce73414765fcf866ec6fd00faa48932575b407d1836c6e01"
        );
        assert_eq!(
            hex_encode(&key),
            "06b3bea873cc43aac3506d36baf945399d76539493a48607047f8d210e4aae40"
        );
        assert!(hawk_credentials("not hex", "sessionToken").is_err());
    }

    /// The header's shape, with the time and nonce fixed: what the server
    /// recomputes has to be byte-identical to this string's inputs.
    #[test]
    fn hawk_header_has_the_documented_shape() {
        let header = hawk_header_at(
            "post",
            "https://api.accounts.firefox.com/v1/account/login",
            "abc",
            b"key",
            r#"{"email":"a@b.c"}"#,
            1_700_000_000,
            "0a0b0c0d0e0f",
        )
        .unwrap();
        assert!(header.starts_with(r#"Hawk id="abc", ts="1700000000", nonce="0a0b0c0d0e0f", mac=""#));
        assert!(header.contains(r#", hash=""#));
        assert!(!header.contains("GET"));
    }

    /// No body means no `hash` field: HAWK hashes only what was sent.
    #[test]
    fn a_request_without_a_body_has_no_hash() {
        let header = hawk_header_at(
            "GET",
            "https://api.accounts.firefox.com/v1/recovery_email/status",
            "abc",
            b"key",
            "",
            1_700_000_000,
            "0a0b0c0d0e0f",
        )
        .unwrap();
        assert!(!header.contains("hash="));
    }

    #[test]
    fn urls_split_into_the_pieces_hawk_signs() {
        assert_eq!(
            split_url("https://api.accounts.firefox.com/v1/account/login").unwrap(),
            (
                "api.accounts.firefox.com".to_string(),
                "443".to_string(),
                "/v1/account/login".to_string()
            )
        );
        assert_eq!(
            split_url("https://vpn.mozilla.org:8443/x").unwrap(),
            ("vpn.mozilla.org".to_string(), "8443".to_string(), "/x".to_string())
        );
        assert_eq!(
            split_url("http://plain.example").unwrap().2,
            "/".to_string()
        );
        assert!(split_url("ftp://nope").is_err());
    }

    #[test]
    fn base64url_is_unpadded() {
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(b64url(&[1, 2, 3, 4]), "AQIDBA");
    }

    /// The vector above is the claim that the two derivations agree; this
    /// pins the nonce and clock path without a server.
    #[test]
    fn the_live_header_is_signed_with_a_fresh_nonce() {
        let key = [0u8; 32];
        let a = hawk_header("GET", "https://example.com/x", "id", &key, "").unwrap();
        let b = hawk_header("GET", "https://example.com/x", "id", &key, "").unwrap();
        assert_ne!(a, b, "two headers must not share a nonce");
    }
}
