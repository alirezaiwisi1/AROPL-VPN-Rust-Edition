//! Guardian: the account's proxy entitlement and the ProxyPass token that
//! the CONNECT proxies accept as `Proxy-Authorization: Bearer <token>`.
//!
//! Three calls, all with the account's OAuth access token:
//!
//! - `GET /api/v1/fpn/token` returns the pass and its quota headers.
//! - `GET /api/v1/fpn/status` says whether the account is entitled.
//! - `POST /api/v1/fpn/activate` grants the entitlement when it is not.
//!
//! The pass is a JWT. Its claims are read here and never verified: the token
//! goes back to Mozilla over TLS, which is what checks it. Reading `exp` and
//! `nbf` is how the client knows when to renew, and doing so without
//! verifying is safe precisely because nothing is trusted on the strength of
//! it.

use crate::{http, Error, Request};
use base64::Engine;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The production endpoint, matching Firefox's own preference.
pub const DEFAULT_ENDPOINT: &str = "https://vpn.mozilla.org";

/// A clocks may disagree by this much before a pass's lifetime is re-anchored
/// to its receipt time.
const CLOCK_TOLERANCE: i64 = 60;

const TIMEOUT: Duration = Duration::from_secs(25);

/// The quota state Guardian reports in `X-Quota-*` headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Quota {
    /// No limit on this account.
    Unlimited,
    Limited {
        limit: i64,
        remaining: i64,
        reset: Option<i64>,
    },
}

impl Quota {
    /// Whether the period's allowance is used up.
    pub fn exhausted(&self) -> bool {
        matches!(self, Quota::Limited { remaining, .. } if *remaining <= 0)
    }
}

/// A ProxyPass: the bearer token and what its claims say about its life.
#[derive(Debug, Clone)]
pub struct ProxyPass {
    /// The raw JWT, which is what the proxy wants after `Bearer `.
    pub token: String,
    /// `sub`, the account's uid.
    pub uid: String,
    /// `aud`, the audience the pass is for.
    pub audience: String,
    /// Validity start, in Unix seconds, corrected for clock disagreement.
    pub not_before: i64,
    /// Expiry, in Unix seconds, corrected the same way.
    pub expires_at: i64,
    /// The quota headers, as Guardian last reported them.
    pub quota: Option<Quota>,
}

impl ProxyPass {
    /// `Bearer <token>`, the header value the proxy takes.
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// Seconds until the pass expires; negative once it has.
    pub fn remaining_secs(&self) -> i64 {
        self.expires_at - now()
    }

    /// Whether the pass is past its expiry, with `skew` seconds of slack for
    /// a renewal that is about to happen anyway.
    pub fn expired(&self, skew: i64) -> bool {
        self.remaining_secs() <= skew
    }
}

/// The account's entitlement, as Guardian reports it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Entitlement {
    #[serde(default)]
    pub subscribed: bool,
    #[serde(default)]
    pub uid: i64,
    #[serde(default, rename = "maxBytes")]
    pub max_bytes: String,
    #[serde(default)]
    pub limited_bandwidth: bool,
}

/// The path to a Guardian call, at `endpoint` or the default.
pub fn url(endpoint: &str, path: &str) -> String {
    let base = if endpoint.trim().is_empty() {
        DEFAULT_ENDPOINT
    } else {
        endpoint.trim()
    };
    format!("{}{}", base.trim_end_matches('/'), path)
}

/// Fetch a ProxyPass for the account.
pub fn proxy_pass(endpoint: &str, access_token: &str) -> Result<ProxyPass, Error> {
    let target = url(endpoint, "/api/v1/fpn/token");
    let resp = exchange(
        with_account(Request::get(&target), access_token),
        "proxy pass",
    )?;
    let quota = quota_of(&resp);
    #[derive(serde::Deserialize)]
    struct Body {
        #[serde(default)]
        token: String,
    }
    let body: Body = serde_json::from_slice(&resp.body).map_err(|e| {
        Error::Protocol(format!("the proxy pass response is not the expected JSON: {e}"))
    })?;
    if body.token.is_empty() {
        return Err(Error::Protocol("the proxy pass response has no token".into()));
    }
    let mut pass = parse_pass(&body.token, now())?;
    pass.quota = quota;
    Ok(pass)
}

/// Read a ProxyPass out of its JWT, anchoring clock disagreement.
///
/// Firefox's own behaviour, which this copies: a pass is good for its claimed
/// lifetime from the moment it arrived, so a phone whose clock is off by an
/// hour still gets a usable pass. While the clocks agree within
/// `CLOCK_TOLERANCE` the raw claims stand, and a pass is never extended past
/// its signed expiry.
pub fn parse_pass(token: &str, received_at: i64) -> Result<ProxyPass, Error> {
    let mut parts = token.split('.');
    let (Some(_header), Some(payload), Some(_signature)) =
        (parts.next(), parts.next(), parts.next())
    else {
        return Err(Error::Protocol(
            "the proxy pass is not a three-part JWT".into(),
        ));
    };
    if parts.next().is_some() {
        return Err(Error::Protocol(
            "the proxy pass is not a three-part JWT".into(),
        ));
    }
    // JWT segments are unpadded base64url; tolerate stray padding.
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|e| Error::Protocol(format!("the proxy pass payload is not base64url: {e}")))?;
    #[derive(serde::Deserialize)]
    struct Claims {
        #[serde(default)]
        sub: String,
        #[serde(default)]
        aud: Audience,
        #[serde(default)]
        iat: i64,
        #[serde(default)]
        nbf: i64,
        #[serde(default)]
        exp: i64,
    }
    let claims: Claims = serde_json::from_slice(&decoded)
        .map_err(|e| Error::Protocol(format!("the proxy pass claims are not JSON: {e}")))?;
    if claims.exp <= 0 {
        return Err(Error::Protocol("the proxy pass has no exp claim".into()));
    }
    let start = if claims.nbf > 0 {
        Some(claims.nbf)
    } else if claims.iat > 0 {
        Some(claims.iat)
    } else {
        None
    };
    let offset = match start {
        Some(start) if claims.exp <= start => {
            return Err(Error::Protocol(
                "the proxy pass expires before it starts".into(),
            ))
        }
        Some(start) => {
            let offset = received_at - start;
            if offset.abs() <= CLOCK_TOLERANCE {
                0
            } else {
                offset
            }
        }
        None => 0,
    };
    Ok(ProxyPass {
        token: token.to_string(),
        uid: claims.sub,
        audience: claims.aud.0.clone(),
        not_before: start.unwrap_or(0) + offset,
        expires_at: claims.exp + offset,
        quota: None,
    })
}

/// `aud` is a URI in Guardian's passes, but the JWT spec also allows an
/// array, which Firefox joins with commas.
#[derive(Debug, Clone, Default)]
struct Audience(String);

impl<'de> serde::Deserialize<'de> for Audience {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Raw {
            One(String),
            Many(Vec<String>),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::One(s) => Audience(s),
            Raw::Many(v) => Audience(v.join(",")),
        })
    }
}

/// Whether the account holds the proxy entitlement.
pub fn entitlement(endpoint: &str, access_token: &str) -> Result<Entitlement, Error> {
    let resp = exchange(
        with_account(
            Request::get(&url(endpoint, "/api/v1/fpn/status")),
            access_token,
        ),
        "entitlement check",
    )?;
    serde_json::from_slice(&resp.body)
        .map_err(|e| Error::Protocol(format!("the entitlement response is not the expected JSON: {e}")))
}

/// Grant the proxy entitlement to an account that has none.
pub fn activate(endpoint: &str, access_token: &str) -> Result<Entitlement, Error> {
    let resp = exchange(
        with_account(
            Request::post(&url(endpoint, "/api/v1/fpn/activate"), Vec::new()),
            access_token,
        ),
        "entitlement activation",
    )?;
    serde_json::from_slice(&resp.body).map_err(|e| {
        Error::Protocol(format!(
            "the activation response is not the expected JSON: {e}"
        ))
    })
}

/// Guardian's headers, in Firefox's shape: bearer auth, JSON, and fetch's
/// no-cache mode (which sends `max-age=0`, not `Pragma`).
fn with_account(req: Request, access_token: &str) -> Request {
    req.header("Authorization", &format!("Bearer {access_token}"))
        .header("Content-Type", "application/json")
        .header("Cache-Control", "max-age=0")
        .header("User-Agent", &crate::user_agent())
        .header("Accept", "*/*")
        .header("Accept-Encoding", "identity")
        .timeout(TIMEOUT)
}

/// Parse the `X-Quota-*` headers, as Firefox's ProxyUsage does: unlimited
/// needs nothing else; otherwise limit, remaining and reset all have to be
/// present and consistent.
fn quota_of(resp: &http::Response) -> Option<Quota> {
    if resp.header("x-quota-unlimited").eq_ignore_ascii_case("true") {
        return Some(Quota::Unlimited);
    }
    let limit: i64 = resp.header("x-quota-limit").trim().parse().ok()?;
    let remaining: i64 = resp.header("x-quota-remaining").trim().parse().ok()?;
    if limit < 0 || remaining < 0 || remaining > limit {
        return None;
    }
    let reset = resp.header("x-quota-reset").trim();
    let reset = if reset.is_empty() {
        None
    } else {
        Some(reset.parse::<i64>().ok().unwrap_or(0)).filter(|s| *s > 0)
    };
    Some(Quota::Limited {
        limit,
        remaining,
        reset,
    })
}

/// Map a Guardian status to the reason the caller shows.
fn failure(operation: &str, resp: &http::Response) -> Error {
    let reauth = matches!(resp.status, 401 | 403);
    Error::Http {
        operation: operation.to_string(),
        status: resp.status,
        errno: 0,
        body: resp.text(),
        reauth,
    }
}

fn exchange(req: Request, operation: &str) -> Result<http::Response, Error> {
    let resp = http::send(&req)?;
    if resp.ok() {
        Ok(resp)
    } else {
        Err(failure(operation, &resp))
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pass shaped like Guardian's: header/payload/signature over
    /// base64url, `aud` a URI, and an hour of life.
    fn jwt(payload: &str) -> String {
        let enc = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        format!("{}.{}.{}", enc("{\"alg\":\"RS256\"}"), enc(payload), enc("sig"))
    }

    #[test]
    fn joins_paths() {
        assert_eq!(
            url("", "/api/v1/fpn/token"),
            "https://vpn.mozilla.org/api/v1/fpn/token"
        );
        assert_eq!(
            url("https://relay.example/", "/api/v1/fpn/dns"),
            "https://relay.example/api/v1/fpn/dns"
        );
    }

    #[test]
    fn reads_a_pass_and_its_claims() {
        let token = jwt(r#"{"sub":"uid-1","aud":"fpn","iat":1000,"nbf":1000,"exp":4600}"#);
        let pass = parse_pass(&token, 1050).unwrap();
        assert_eq!(pass.uid, "uid-1");
        assert_eq!(pass.audience, "fpn");
        // 50 s of clock disagreement is inside the tolerance: raw claims.
        assert_eq!(pass.expires_at, 4600);
        assert_eq!(pass.bearer(), format!("Bearer {token}"));
    }

    /// A phone whose clock is an hour behind still gets a pass that lasts as
    /// long as Guardian signed it for.
    #[test]
    fn a_clock_an_hour_off_re_anchors_the_lifetime() {
        let token = jwt(r#"{"sub":"u","aud":"fpn","nbf":1000,"exp":4600}"#);
        let received = 1000 + 3600;
        let pass = parse_pass(&token, received).unwrap();
        assert_eq!(pass.not_before, received);
        assert_eq!(pass.expires_at, received + 3600);
    }

    /// An audience may be an array; Firefox joins it with commas.
    #[test]
    fn an_audience_array_is_joined() {
        let token = jwt(r#"{"aud":["a","b"],"nbf":1,"exp":9}"#);
        assert_eq!(parse_pass(&token, 2).unwrap().audience, "a,b");
    }

    #[test]
    fn a_malformed_pass_is_refused() {
        assert!(parse_pass("not-a-jwt", 0).is_err());
        assert!(parse_pass(&jwt(r#"{"aud":"fpn"}"#), 0).is_err(), "no exp");
        assert!(
            parse_pass(&jwt(r#"{"nbf":10,"exp":5}"#), 0).is_err(),
            "exp before nbf"
        );
        assert!(parse_pass(&jwt("not json"), 0).is_err());
    }

    #[test]
    fn a_pass_without_a_start_keeps_its_expiry() {
        let token = jwt(r#"{"aud":"fpn","exp":4600}"#);
        assert_eq!(parse_pass(&token, 2000).unwrap().expires_at, 4600);
    }

    #[test]
    fn quota_headers_are_read_like_firefox() {
        let mut headers = std::collections::HashMap::new();
        headers.insert("x-quota-unlimited".to_string(), "true".to_string());
        let resp = http::Response {
            status: 200,
            headers,
            body: Vec::new(),
        };
        assert_eq!(quota_of(&resp), Some(Quota::Unlimited));

        let mut headers = std::collections::HashMap::new();
        headers.insert("x-quota-limit".into(), "100".into());
        headers.insert("x-quota-remaining".into(), "0".into());
        headers.insert("x-quota-reset".into(), "1700000000".into());
        let resp = http::Response {
            status: 200,
            headers,
            body: Vec::new(),
        };
        let quota = quota_of(&resp).unwrap();
        assert!(quota.exhausted());

        // Remaining above the limit is not a state Guardian can mean.
        let mut headers = std::collections::HashMap::new();
        headers.insert("x-quota-limit".into(), "10".into());
        headers.insert("x-quota-remaining".into(), "11".into());
        let resp = http::Response {
            status: 200,
            headers,
            body: Vec::new(),
        };
        assert_eq!(quota_of(&resp), None);
    }

    /// 403 is both "not a token" and "no entitlement"; either way the caller
    /// has to stop and ask the account, not retry the same call.
    #[test]
    fn a_refusal_asks_for_a_sign_in() {
        let resp = http::Response {
            status: 403,
            headers: Default::default(),
            body: b"not entitled".to_vec(),
        };
        let err = failure("proxy pass", &resp);
        assert!(err.needs_sign_in());
        assert_eq!(err.status(), 403);
    }
}
