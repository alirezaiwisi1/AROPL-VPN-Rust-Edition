//! Firefox Accounts: sign in with a password, confirm the sign-in, and turn
//! the session into the OAuth tokens Guardian accepts.
//!
//! The flow is Firefox's, in its order:
//!
//! 1. `POST /account/login` with `authPW`, never the password itself.
//! 2. If the account or this sign-in is unverified, FxA emails a code:
//!    `session_verified` polls `/recovery_email/status` and `verify_session`
//!    submits it.
//! 3. `POST /oauth/token` with `grant_type=fxa-credentials` and a HAWK header
//!    over the session token returns the access and refresh tokens.
//! 4. Every start after the first renews with `grant_type=refresh_token`,
//!    which needs no session at all.
//!
//! Mozilla's edge answers a sign-in it dislikes with HTTP 406 and Fastly's
//! client challenge; `exchange` solves it (challenge.rs) and repeats the
//! call, as the original does.

use crate::hawk::{self, FIREFOX_CLIENT_ID, OAUTH_SCOPE};
use crate::{http, Error, Request};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// FxA's auth server, the base of every call below but the refresh.
pub const AUTH_SERVER: &str = "https://api.accounts.firefox.com/v1";

/// The OAuth token endpoint that takes the refresh grant. The credential
/// grant goes to the auth server's own `/oauth/token` instead.
pub const OAUTH_TOKEN_URL: &str = "https://oauth.accounts.firefox.com/v1/token";

/// How this client appears in the account's connected services.
pub const DEVICE_NAME: &str = "AROPL VPN";

/// `verificationMethod` for a code by email: the default is a link through
/// accounts.firefox.com, which a VPN client cannot follow.
const VERIFICATION_EMAIL_2FA: &str = "email-2fa";

/// FxA's "Invalid parameter": a deployment that does not take
/// `verificationMethod` answers with it, and the sign-in is retried without.
const ERRNO_INVALID_PARAMETER: i64 = 107;
/// FxA's "Incorrect email case": the derivation is case-sensitive, so the
/// sign-in is repeated in the account's own spelling.
const ERRNO_INCORRECT_EMAIL_CASE: i64 = 120;

const TIMEOUT: Duration = Duration::from_secs(20);

/// What a successful sign-in returned.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Login {
    pub session_token: String,
    #[serde(default)]
    pub uid: String,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub verification_method: String,
    /// The email the sign-in succeeded with, in the account's own spelling.
    /// Filled in here, not by the server.
    #[serde(skip)]
    pub email: String,
}

/// The account's OAuth tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub expires_in: i64,
    /// When the access token was obtained, for deciding a renewal.
    #[serde(default)]
    pub obtained_at: i64,
}

/// A device record, which is what the account page lists.
#[derive(Debug, Clone, Deserialize)]
pub struct Device {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "type")]
    pub kind: String,
}

/// Sign in with an email and password.
///
/// The two retries below are part of the protocol: errno 120 names the
/// account's spelling of an email typed in another case, and errno 107 means
/// this deployment will not take `verificationMethod`.
pub fn login(email: &str, password: &str) -> Result<Login, Error> {
    match attempt(email, "", password, VERIFICATION_EMAIL_2FA, "") {
        Err(Error::Http {
            errno: ERRNO_INVALID_PARAMETER,
            ..
        }) => attempt(email, "", password, "", ""),
        Err(err @ Error::Http {
            errno: ERRNO_INCORRECT_EMAIL_CASE,
            ..
        }) => match err.body_field("email") {
            Some(stored) if stored != email => attempt(&stored, email, password, VERIFICATION_EMAIL_2FA, ""),
            _ => Err(err),
        },
        other => other,
    }
}

/// Repeat a blocked sign-in with the code FxA emailed for it.
pub fn login_with_unblock_code(
    email: &str,
    password: &str,
    unblock_code: &str,
) -> Result<Login, Error> {
    attempt(
        email,
        "",
        password,
        VERIFICATION_EMAIL_2FA,
        &unblock_code.trim().to_uppercase(),
    )
}

/// One sign-in attempt. `original_email` is the typed spelling on the retry
/// after errno 120, which the server records next to the account's own.
fn attempt(
    email: &str,
    original_email: &str,
    password: &str,
    verification_method: &str,
    unblock_code: &str,
) -> Result<Login, Error> {
    let mut body = serde_json::json!({
        "email": email,
        "authPW": hex(&hawk::auth_pw(email, password)),
    });
    if !original_email.is_empty() {
        body["originalLoginEmail"] = original_email.into();
    }
    if !verification_method.is_empty() {
        body["verificationMethod"] = verification_method.into();
    }
    if !unblock_code.is_empty() {
        body["unblockCode"] = unblock_code.into();
    }
    let resp = exchange(
        with_firefox(Request::post(
            &format!("{AUTH_SERVER}/account/login"),
            json_body(&body),
        )),
        "Firefox Accounts sign-in",
    )?;
    let mut login: Login = parse(&resp, "sign-in")?;
    if login.session_token.is_empty() {
        return Err(Error::Protocol("the sign-in response has no session token".into()));
    }
    login.email = email.to_string();
    Ok(login)
}

/// Ask FxA to email an unblock code for a sign-in it blocked (errno 125).
pub fn send_unblock_code(email: &str) -> Result<(), Error> {
    let body = serde_json::json!({ "email": email });
    exchange(
        with_firefox(Request::post(
            &format!("{AUTH_SERVER}/account/login/send_unblock_code"),
            json_body(&body),
        )),
        "unblock code request",
    )?;
    Ok(())
}

/// Whether the account and this sign-in are both confirmed.
pub fn session_verified(session_token: &str) -> Result<bool, Error> {
    let (id, key) = hawk::hawk_credentials(session_token, "sessionToken")?;
    let url = format!("{AUTH_SERVER}/recovery_email/status");
    let header = hawk::hawk_header("GET", &url, &id, &key, "")?;
    let resp = exchange(
        with_firefox(Request::get(&url).header("Authorization", &header)),
        "session status",
    )?;
    #[derive(Deserialize)]
    struct Status {
        verified: bool,
    }
    Ok(parse::<Status>(&resp, "session status")?.verified)
}

/// Submit the code FxA emailed for an unverified sign-in.
pub fn verify_session(session_token: &str, code: &str) -> Result<(), Error> {
    let (id, key) = hawk::hawk_credentials(session_token, "sessionToken")?;
    let url = format!("{AUTH_SERVER}/session/verify_code");
    let text = json_text(&serde_json::json!({ "code": code.trim().to_uppercase() }));
    let header = hawk::hawk_header("POST", &url, &id, &key, &text)?;
    exchange(
        with_firefox(Request::post(&url, text.into_bytes()).header("Authorization", &header)),
        "sign-in confirmation",
    )?;
    Ok(())
}

/// End a session whose tokens were already issued: left alive, it lingers in
/// the account's connected services as an unknown session.
pub fn destroy_session(session_token: &str) -> Result<(), Error> {
    let (id, key) = hawk::hawk_credentials(session_token, "sessionToken")?;
    let url = format!("{AUTH_SERVER}/session/destroy");
    let text = "{}".to_string();
    let header = hawk::hawk_header("POST", &url, &id, &key, &text)?;
    exchange(
        with_firefox(Request::post(&url, text.into_bytes()).header("Authorization", &header)),
        "session destroy",
    )?;
    Ok(())
}

/// Exchange a verified session for the account's OAuth tokens.
pub fn oauth_token(session_token: &str) -> Result<Tokens, Error> {
    let (id, key) = hawk::hawk_credentials(session_token, "sessionToken")?;
    let url = format!("{AUTH_SERVER}/oauth/token");
    let text = json_text(&serde_json::json!({
        "client_id": FIREFOX_CLIENT_ID,
        "grant_type": "fxa-credentials",
        "scope": OAUTH_SCOPE,
        "access_type": "offline",
    }));
    let header = hawk::hawk_header("POST", &url, &id, &key, &text)?;
    let resp = exchange(
        oauth_request(&url, text.into_bytes()).header("Authorization", &header),
        "token exchange",
    )?;
    complete(parse::<Tokens>(&resp, "token")?)
}

/// Renew the access token. This is the call every start after the first
/// makes, and the only one that needs no session.
pub fn refresh(refresh_token: &str) -> Result<Tokens, Error> {
    let resp = exchange(
        oauth_request(
            OAUTH_TOKEN_URL,
            json_body(&serde_json::json!({
                "client_id": FIREFOX_CLIENT_ID,
                "grant_type": "refresh_token",
                "refresh_token": refresh_token,
                "scope": OAUTH_SCOPE,
            })),
        ),
        "token refresh",
    )?;
    let mut tokens = parse::<Tokens>(&resp, "refresh")?;
    // A refresh may leave the refresh token out; keeping the old one is what
    // Firefox does.
    if tokens.refresh_token.is_empty() {
        tokens.refresh_token = refresh_token.to_string();
    }
    complete(tokens)
}

/// Fill in the receipt time and reject a token response that lost a token.
fn complete(mut tokens: Tokens) -> Result<Tokens, Error> {
    if tokens.access_token.is_empty() || tokens.refresh_token.is_empty() {
        return Err(Error::Protocol(
            "the token response is missing one of the account tokens".into(),
        ));
    }
    tokens.obtained_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Ok(tokens)
}

/// Create or rename the device record a refresh token belongs to, which is
/// what the account page shows for this client.
pub fn register_device(refresh_token: &str, id: &str, name: &str) -> Result<Device, Error> {
    if refresh_token.is_empty() {
        return Err(Error::ReauthRequired);
    }
    let mut body = serde_json::json!({ "name": name, "type": "desktop" });
    if !id.is_empty() {
        body["id"] = id.into();
    }
    let resp = exchange(
        with_firefox(
            Request::post(&format!("{AUTH_SERVER}/account/device"), json_body(&body))
                .header("Authorization", &format!("Bearer {refresh_token}")),
        ),
        "device registration",
    )?;
    let device: Device = parse(&resp, "device")?;
    if device.id.is_empty() {
        return Err(Error::Protocol("the device response has no id".into()));
    }
    Ok(device)
}

/// The headers every auth-server call carries, in Firefox's shape.
fn with_firefox(req: Request) -> Request {
    req.header("User-Agent", &crate::user_agent())
        .header("Accept", "*/*")
        .header("Accept-Language", "en-US, en")
        .header("Content-Type", "application/json")
        .timeout(TIMEOUT)
}

/// The OAuth endpoint's own header set, which has no `Origin` and names its
/// accept list.
fn oauth_request(url: &str, body: Vec<u8>) -> Request {
    Request::post(url, body)
        .header("User-Agent", &crate::user_agent())
        .header("Accept", "application/json;q=0.9,*/*;q=0.2")
        .header("Accept-Language", "en-US, en")
        .header("Content-Type", "application/json; charset=utf-8")
        .header("Cache-Control", "no-cache")
        .header("Pragma", "no-cache")
        .timeout(TIMEOUT)
}

/// How many times a call answered 406 re-solves Fastly's challenge, as the
/// original's maxChallengeAttempts bounds it.
const CHALLENGE_ATTEMPTS: usize = 3;

fn exchange(req: Request, operation: &str) -> Result<http::Response, Error> {
    let mut solved = 0;
    loop {
        let resp = http::send(&req)?;
        if resp.ok() {
            return Ok(resp);
        }
        // 406 is Fastly's bot check: solve its challenge, then repeat the
        // call with the cookie it issued (challenge.rs).
        if resp.status == 406 && solved < CHALLENGE_ATTEMPTS {
            solved += 1;
            match crate::challenge::solve() {
                Ok(()) => continue,
                Err(e @ Error::Protocol(_)) if e.to_string().contains("CAPTCHA") => return Err(e),
                Err(_) => return Err(Error::ChallengeBlocked),
            }
        }
        return Err(failure(operation, &resp));
    }
}

/// Confirm a sign-in with the code from the account's authenticator app
/// (verification method "totp-2fa").
pub fn verify_totp(session_token: &str, code: &str) -> Result<(), Error> {
    let (id, key) = hawk::hawk_credentials(session_token, "sessionToken")?;
    let url = format!("{AUTH_SERVER}/session/verify/totp");
    let text = json_text(&serde_json::json!({ "code": code.trim() }));
    let header = hawk::hawk_header("POST", &url, &id, &key, &text)?;
    let resp = exchange(
        with_firefox(Request::post(&url, text.into_bytes()).header("Authorization", &header)),
        "authenticator code",
    )?;
    let ok: serde_json::Value = parse(&resp, "authenticator code")?;
    if ok["success"] == true {
        Ok(())
    } else {
        Err(Error::Http {
            operation: "authenticator code".into(),
            status: 400,
            errno: 183,
            body: resp.text(),
            reauth: false,
        })
    }
}

/// A non-2xx answer, in the terms the caller branches on.
fn failure(operation: &str, resp: &http::Response) -> Error {
    // 406 carries no FxA payload: it is the edge's bot check, and repeating
    // the same request cannot pass it.
    if resp.status == 406 {
        return Error::ChallengeBlocked;
    }
    #[derive(Deserialize)]
    struct Payload {
        #[serde(default)]
        errno: i64,
        #[serde(default)]
        message: String,
    }
    let payload: Payload = serde_json::from_slice(&resp.body).unwrap_or(Payload {
        errno: 0,
        message: String::new(),
    });
    Error::Http {
        operation: operation.to_string(),
        status: resp.status,
        errno: payload.errno,
        // A rejected credential is not transient: only a sign-in helps.
        reauth: matches!(resp.status, 400 | 401 | 403) && payload.errno != ERRNO_INVALID_PARAMETER,
        body: resp.text(),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(resp: &http::Response, what: &str) -> Result<T, Error> {
    serde_json::from_slice(&resp.body)
        .map_err(|e| Error::Protocol(format!("the {what} response is not the expected JSON: {e}")))
}

fn json_body(value: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("a JSON object always serializes")
}

fn json_text(value: &serde_json::Value) -> String {
    serde_json::to_string(value).expect("a JSON object always serializes")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body is what the server parses, so its shape is worth pinning:
    /// `authPW` must be the derived hex, and never the password.
    #[test]
    fn a_sign_in_body_carries_auth_pw_and_never_the_password() {
        let text = json_text(&serde_json::json!({
            "email": "test@example.com",
            "authPW": hex(&hawk::auth_pw("test@example.com", "secret")),
        }));
        assert!(text.contains("acec03335ce66abe51c878a39769ba0914c604d1e2a0c4f3c2b19b271851b466"));
        assert!(!text.contains("secret"), "the password must not be in the body");
    }

    /// 406 is the edge's bot check, not an account error: the two have to be
    /// distinguishable, since only one of them is worth a retry.
    #[test]
    fn a_bot_check_is_not_an_account_error() {
        let resp = http::Response {
            status: 406,
            headers: Default::default(),
            body: Vec::new(),
        };
        assert_eq!(failure("sign-in", &resp), Error::ChallengeBlocked);
    }

    #[test]
    fn an_errno_and_its_email_reach_the_caller() {
        let resp = http::Response {
            status: 400,
            headers: Default::default(),
            body: br#"{"code":400,"errno":120,"message":"Incorrect email case","email":"Asra@example.com"}"#.to_vec(),
        };
        let err = failure("sign-in", &resp);
        assert_eq!(err.errno(), 120);
        assert_eq!(err.status(), 400);
        assert_eq!(err.body_field("email").as_deref(), Some("Asra@example.com"));
    }

    /// A rejected token must not be retried: the user has to sign in.
    #[test]
    fn a_rejected_credential_asks_for_a_sign_in() {
        let resp = http::Response {
            status: 401,
            headers: Default::default(),
            body: br#"{"errno":108,"message":"invalid token"}"#.to_vec(),
        };
        assert!(failure("token refresh", &resp).needs_sign_in());
    }

    /// A server error is worth retrying, so it must not ask for a sign-in.
    #[test]
    fn a_server_error_does_not_ask_for_a_sign_in() {
        let resp = http::Response {
            status: 503,
            headers: Default::default(),
            body: b"Service Unavailable".to_vec(),
        };
        let err = failure("token refresh", &resp);
        assert!(!err.needs_sign_in());
        assert!(err.to_string().contains("Service Unavailable"), "{err}");
    }

    #[test]
    fn a_token_response_without_a_refresh_token_is_refused() {
        let tokens = Tokens {
            access_token: "a".into(),
            refresh_token: String::new(),
            scope: String::new(),
            expires_in: 0,
            obtained_at: 0,
        };
        assert!(complete(tokens).is_err());
    }

    #[test]
    fn the_device_record_names_this_client() {
        assert_eq!(DEVICE_NAME, "AROPL VPN");
    }
}
