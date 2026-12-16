//! Sign-in flows (the original's service/signin_flow.go): each runs on a
//! thread, publishes its step, and waits on a "need_*" step for the answer
//! the app posts. The steps and error codes are the ones the app reads
//! (models.dart, SignInStep and SignInError).

use crate::daemon::Daemon;
use crate::util;
use aropl_transport::{fxa, Error};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const ANSWER_WAIT: Duration = Duration::from_secs(15 * 60);
const MAX_CODE_ATTEMPTS: usize = 5;

pub struct SignIn {
    view: Mutex<Value>,
    answer: Mutex<Option<String>>,
    wake: Condvar,
    cancelled: AtomicBool,
}

#[derive(Default)]
pub struct Registry(Mutex<HashMap<String, Arc<SignIn>>>);

/// Why a flow stopped, as (error_code, message).
type Stop = (String, String);

impl Registry {
    pub fn get(&self, id: &str) -> Option<Arc<SignIn>> {
        self.0.lock().ok()?.get(id).cloned()
    }

    pub fn cancel_all(&self) {
        if let Ok(all) = self.0.lock() {
            all.values().for_each(|s| s.cancel());
        }
    }

    fn begin(&self, email: &str) -> Arc<SignIn> {
        let id = util::random_token(12);
        let s = Arc::new(SignIn {
            view: Mutex::new(json!({
                "id": id, "email": email, "step": "working", "message": "Signing in",
                "error": "", "error_code": "", "password_accepted": false, "captcha": "", "account_id": "",
            })),
            answer: Mutex::new(None),
            wake: Condvar::new(),
            cancelled: AtomicBool::new(false),
        });
        self.0.lock().unwrap().insert(id, s.clone());
        s
    }
}

impl SignIn {
    pub fn view(&self) -> Value {
        self.view.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.wake.notify_all();
    }

    /// Deliver the answer to the current "need_*" step.
    pub fn answer(&self, value: &str) -> Result<(), String> {
        let step = self.view()["step"].as_str().unwrap_or_default().to_string();
        if !step.starts_with("need_") {
            return Err(format!("the sign-in is not waiting for an answer (step {step})"));
        }
        *self.answer.lock().unwrap() = Some(value.to_string());
        let mut v = self.view.lock().unwrap();
        v["step"] = "working".into();
        v["message"] = "Checking".into();
        drop(v);
        self.wake.notify_all();
        Ok(())
    }

    fn set(&self, step: &str, message: &str, problem: Option<&Stop>) {
        let mut v = self.view.lock().unwrap();
        v["step"] = step.into();
        v["message"] = message.into();
        v["error"] = problem.map_or("", |p| p.1.as_str()).into();
        v["error_code"] = problem.map_or("", |p| p.0.as_str()).into();
    }

    fn ask(&self, step: &str, message: &str, problem: Option<&Stop>) -> Result<String, Stop> {
        *self.answer.lock().unwrap() = None;
        self.set(step, message, problem);
        let mut answer = self.answer.lock().unwrap();
        let deadline = std::time::Instant::now() + ANSWER_WAIT;
        loop {
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(("".into(), "cancelled".into()));
            }
            if let Some(a) = answer.take() {
                return Ok(a);
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(("timed_out".into(), "The sign-in waited too long for an answer.".into()));
            }
            answer = self.wake.wait_timeout(answer, left).unwrap().0;
        }
    }

    fn finish(&self, result: Result<String, Stop>) {
        let mut v = self.view.lock().unwrap();
        match result {
            Ok(id) => {
                v["step"] = "done".into();
                v["message"] = "Signed in".into();
                v["account_id"] = id.into();
                v["error"] = "".into();
                v["error_code"] = "".into();
            }
            Err(_) if self.cancelled.load(Ordering::SeqCst) => {
                v["step"] = "cancelled".into();
                v["message"] = "Cancelled".into();
            }
            Err((code, message)) => {
                util::warn(format!("sign-in failed: {code} {message}"));
                v["step"] = "failed".into();
                v["message"] = message.clone().into();
                v["error"] = message.into();
                v["error_code"] = code.into();
            }
        }
    }
}

/// A transport error as the app's SignInError code and a message.
fn problem(e: &Error) -> Stop {
    let (code, message) = match (e, e.errno()) {
        (_, 102) => ("no_account", "There is no Firefox Account with this email."),
        (_, 103) => ("wrong_password", "The password is not correct."),
        (_, 114) => ("too_many_attempts", "Too many attempts. Wait a while and try again."),
        (_, 127) => ("unblock_code_rejected", "That unblock code was not accepted."),
        (_, 183) => ("wrong_code", "That code was not accepted. Check it and try again."),
        (Error::ChallengeBlocked, _) => ("blocked", "Mozilla's security check refused this sign-in."),
        (Error::Network(_), _) => ("network", ""),
        _ => ("", ""),
    };
    let message = if message.is_empty() { e.to_string() } else { message.to_string() };
    (code.into(), message)
}

/// Start an email and password sign-in.
pub fn start(d: &Arc<Daemon>, email: &str, password: &str) -> Value {
    let s = d.signins.begin(email);
    let (d2, s2, email, password) = (d.clone(), s.clone(), email.trim().to_string(), password.to_string());
    std::thread::spawn(move || {
        let r = password_flow(&d2, &s2, &email, &password);
        s2.finish(r);
    });
    s.view()
}

/// Start the browser sign-in's second half: the webview captured a session
/// token; it becomes the account's tokens.
pub fn start_browser(d: &Arc<Daemon>, email: &str, session_token: &str) -> Value {
    let s = d.signins.begin(email);
    let (d2, s2, email, token) = (d.clone(), s.clone(), email.trim().to_string(), session_token.to_string());
    std::thread::spawn(move || {
        let r = (|| {
            s2.set("working", "Getting the account token", None);
            let tokens = fxa::oauth_token(&token).map_err(|e| problem(&e))?;
            s2.view.lock().unwrap()["password_accepted"] = true.into();
            let _ = fxa::destroy_session(&token);
            store(&d2, &email, &tokens)
        })();
        s2.finish(r);
    });
    s.view()
}

fn password_flow(d: &Daemon, s: &SignIn, email: &str, password: &str) -> Result<String, Stop> {
    let mut email = email.to_string();
    let mut result = fxa::login(&email, password);
    // Mozilla blocked the sign-in as unusual (errno 125): it emails an
    // unblock code, and the sign-in is repeated with it.
    let mut rejected: Option<Stop> = None;
    for attempt in 0..MAX_CODE_ATTEMPTS {
        match &result {
            Err(e) if e.errno() == 125 => {}
            Err(e) if e.errno() == 127 && attempt > 0 => {
                rejected = Some(problem(e));
            }
            _ => break,
        }
        if attempt == 0 {
            fxa::send_unblock_code(&email).map_err(|e| problem(&e))?;
        }
        let code = s.ask(
            "need_unblock_code",
            &format!("Firefox Accounts blocked this sign-in as unusual and emailed an unblock code to {email}. Enter it."),
            rejected.as_ref(),
        )?;
        result = fxa::login_with_unblock_code(&email, password, &code);
    }
    let login = result.map_err(|e| problem(&e))?;
    if !login.email.is_empty() {
        email = login.email.clone();
    }
    s.view.lock().unwrap()["password_accepted"] = true.into();

    if !login.verified {
        verify(s, &email, &login)?;
    }
    s.set("working", "Getting the account token", None);
    let tokens = fxa::oauth_token(&login.session_token).map_err(|e| {
        let (code, msg) = problem(&e);
        if e == Error::ChallengeBlocked {
            ("token_blocked".to_string(), "Mozilla did not complete the final step of adding the account (HTTP 406).".to_string())
        } else {
            (code, msg)
        }
    })?;
    // Left alive, the sign-in session shows as unknown in the account's
    // connected services.
    if let Err(e) = fxa::destroy_session(&login.session_token) {
        util::warn(format!("ending the sign-in session: {e}"));
    }
    store(d, &email, &tokens)
}

fn verify(s: &SignIn, email: &str, login: &fxa::Login) -> Result<(), Stop> {
    if login.verification_method == "email" {
        s.ask("need_email_link", &format!("Open the confirmation link sent to {email}, then continue."), None)?;
        return Ok(());
    }
    let totp = login.verification_method == "totp-2fa";
    let (step, message) = if totp {
        ("need_totp", "Enter the code from your authenticator app.".to_string())
    } else {
        ("need_email_code", format!("Enter the verification code sent to {email}."))
    };
    let mut wrong: Option<Stop> = None;
    for _ in 0..MAX_CODE_ATTEMPTS {
        let code = s.ask(step, &message, wrong.as_ref())?;
        let r = if totp { fxa::verify_totp(&login.session_token, &code) } else { fxa::verify_session(&login.session_token, &code) };
        match r {
            Ok(()) => return Ok(()),
            Err(e) if e.status() == 400 && matches!(e.errno(), 183 | 152 | 105) => {
                wrong = Some(if totp { ("wrong_totp".into(), "That authenticator code was not accepted.".into()) } else { ("wrong_code".into(), "That code was not accepted. Check it and try again.".into()) });
            }
            Err(e @ Error::Network(_)) => wrong = Some(problem(&e)),
            Err(e) => return Err(problem(&e)),
        }
    }
    Err(("too_many_codes".into(), "Too many wrong codes.".into()))
}

fn store(d: &Daemon, email: &str, t: &fxa::Tokens) -> Result<String, Stop> {
    d.add_account(email, &t.access_token, &t.refresh_token, &t.scope, t.expires_in, t.obtained_at)
        .map(|(id, _)| id)
        .map_err(|e| ("".into(), format!("storing the account: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mozillas_errors_become_the_apps_codes() {
        let http = |errno| Error::Http { operation: "sign-in".into(), status: 400, errno, body: String::new(), reauth: true };
        assert_eq!(problem(&http(102)).0, "no_account");
        assert_eq!(problem(&http(103)).0, "wrong_password");
        assert_eq!(problem(&Error::ChallengeBlocked).0, "blocked");
        assert_eq!(problem(&Error::Network("dns".into())).0, "network");
    }

    #[test]
    fn an_answer_reaches_a_waiting_step_only() {
        let r = Registry::default();
        let s = r.begin("a@example.com");
        assert!(s.answer("123").is_err(), "working is not a need_ step");
        let waiter = s.clone();
        let t = std::thread::spawn(move || waiter.ask("need_email_code", "code?", None));
        while s.view()["step"] != "need_email_code" {
            std::thread::sleep(Duration::from_millis(5));
        }
        s.answer("123456").unwrap();
        assert_eq!(t.join().unwrap().unwrap(), "123456");
    }

    #[test]
    fn cancel_ends_a_waiting_step() {
        let r = Registry::default();
        let s = r.begin("a@example.com");
        let waiter = s.clone();
        let t = std::thread::spawn(move || waiter.ask("need_totp", "code?", None));
        while s.view()["step"] != "need_totp" {
            std::thread::sleep(Duration::from_millis(5));
        }
        s.cancel();
        assert!(t.join().unwrap().is_err());
        s.finish(Err(("".into(), "cancelled".into())));
        assert_eq!(s.view()["step"], "cancelled");
    }
}
