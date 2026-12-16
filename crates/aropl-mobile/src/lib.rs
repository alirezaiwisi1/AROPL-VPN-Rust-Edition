//! The Rust engine under the original Flutter app.
//!
//! The original's Go core is a gomobile library: Kotlin calls the static
//! methods of `mobile.Mobile` (core/mobile/mobile.go), and the Flutter UI
//! talks to the daemon it starts through a local HTTP API. This crate keeps
//! both interfaces: `mobile.Mobile`'s native methods below (declared in
//! app/android/app/src/main/java/mobile/Mobile.java) and the API in api.rs.

pub mod api;
pub mod backup;
pub mod daemon;
pub mod signin;
pub mod util;

use daemon::Daemon;
use jni_sys::{jboolean, jclass, jint, jstring, JNIEnv, JNI_FALSE, JNI_TRUE};
use std::ffi::{CStr, CString};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub const VERSION: &str = concat!("rust-", env!("CARGO_PKG_VERSION"));

static RUNNING: Mutex<Option<Arc<Daemon>>> = Mutex::new(None);
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());
static NETWORK_UP: Mutex<bool> = Mutex::new(true);

/// The running daemon, if any.
pub fn current() -> Option<Arc<Daemon>> {
    RUNNING.lock().ok()?.clone()
}

/// Start the daemon with its data in `dir`, the proxy on or off.
pub fn start(dir: &str, on: bool) -> Result<(), String> {
    let mut running = RUNNING.lock().map_err(|_| "poisoned")?;
    if running.is_some() {
        return Err("already running".into());
    }
    let d = Daemon::new(Path::new(dir))?;
    // The app trusts the API only once the token is new (CoreLocator).
    let token_path = d.dir.join(daemon::TOKEN_FILE);
    let _ = std::fs::remove_file(&token_path);
    *running = Some(d.clone());
    drop(running);
    let addr = api::serve(d.clone()).map_err(|e| {
        RUNNING.lock().unwrap().take();
        format!("the local API: {e}")
    })?;
    *d.api_addr.lock().unwrap() = addr;
    aropl_core::config::write_private(&token_path, d.token.as_bytes()).map_err(|e| e.to_string())?;
    d.st.lock().unwrap().no_network = !*NETWORK_UP.lock().unwrap();
    if on {
        d.set_on(true);
    }
    let bg = d.clone();
    std::thread::spawn(move || {
        if let Err(e) = bg.refresh_servers() {
            util::warn(format!("server list: {e}"));
        }
    });
    util::info(format!("the Rust core {VERSION} started in {dir}"));
    Ok(())
}

pub fn stop() {
    let d = RUNNING.lock().ok().and_then(|mut r| r.take());
    if let Some(d) = d {
        d.shutdown();
        // Wake the API's accept loop so it sees it was stopped.
        let addr = d.api_addr.lock().unwrap().clone();
        let _ = std::net::TcpStream::connect(addr);
    }
}

// ---- JNI: mobile.Mobile ---------------------------------------------------

unsafe fn to_j(env: *mut JNIEnv, s: &str) -> jstring {
    let c = CString::new(s.replace('\0', "")).unwrap_or_default();
    ((**env).v1_1.NewStringUTF)(env, c.as_ptr())
}

unsafe fn from_j(env: *mut JNIEnv, s: jstring) -> String {
    if s.is_null() {
        return String::new();
    }
    let chars = ((**env).v1_1.GetStringUTFChars)(env, s, std::ptr::null_mut());
    if chars.is_null() {
        return String::new();
    }
    let text = CStr::from_ptr(chars).to_string_lossy().into_owned();
    ((**env).v1_1.ReleaseStringUTFChars)(env, s, chars);
    text
}

/// gomobile turns a Go error into a thrown java.lang.Exception.
unsafe fn throw(env: *mut JNIEnv, message: &str) {
    let class = ((**env).v1_1.FindClass)(env, c"java/lang/Exception".as_ptr());
    if !class.is_null() {
        let m = CString::new(message.replace('\0', "")).unwrap_or_default();
        ((**env).v1_1.ThrowNew)(env, class, m.as_ptr());
    }
}

fn b(v: bool) -> jboolean {
    if v { JNI_TRUE } else { JNI_FALSE }
}

/// Run `f`, turning a panic into a thrown exception instead of a crash.
unsafe fn guard<T>(env: *mut JNIEnv, fallback: T, f: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(_) => {
            throw(env, "the Rust core failed (panic)");
            fallback
        }
    }
}

fn with_daemon<T>(fallback: T, f: impl FnOnce(&Arc<Daemon>) -> T) -> T {
    match current() {
        Some(d) => f(&d),
        None => fallback,
    }
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_start(env: *mut JNIEnv, _: jclass, dir: jstring, on: jboolean) {
    let dir = from_j(env, dir);
    if let Err(e) = guard(env, Ok(()), || start(&dir, on != JNI_FALSE)) {
        *LAST_ERROR.lock().unwrap() = e.clone();
        throw(env, &e);
    }
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_stop(env: *mut JNIEnv, _: jclass) {
    guard(env, (), stop)
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_running(_: *mut JNIEnv, _: jclass) -> jboolean {
    b(current().is_some())
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_setOn(env: *mut JNIEnv, _: jclass, on: jboolean) {
    guard(env, (), || with_daemon((), |d| d.set_on(on != JNI_FALSE)))
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_connect(env: *mut JNIEnv, _: jclass) {
    guard(env, (), || with_daemon((), |d| d.connect()))
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_isOn(_: *mut JNIEnv, _: jclass) -> jboolean {
    b(with_daemon(false, |d| d.st.lock().map(|s| s.on).unwrap_or(false)))
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_connectPending(_: *mut JNIEnv, _: jclass) -> jboolean {
    b(with_daemon(false, |d| d.st.lock().map(|s| s.pending).unwrap_or(false)))
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_confirmed(_: *mut JNIEnv, _: jclass) -> jboolean {
    b(with_daemon(false, |d| d.st.lock().map(|s| s.confirmed).unwrap_or(false)))
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_exitCountry(env: *mut JNIEnv, _: jclass) -> jstring {
    to_j(env, &with_daemon(String::new(), |d| d.exit_country()))
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_networkChanged(_: *mut JNIEnv, _: jclass, connected: jboolean) {
    let up = connected != JNI_FALSE;
    *NETWORK_UP.lock().unwrap() = up;
    with_daemon((), |d| {
        let mut st = d.st.lock().unwrap();
        st.no_network = !up;
        st.network_changed_at = util::now();
    });
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_lastError(env: *mut JNIEnv, _: jclass) -> jstring {
    to_j(env, &LAST_ERROR.lock().unwrap())
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_dashboardAddress(env: *mut JNIEnv, _: jclass) -> jstring {
    to_j(env, &with_daemon(String::new(), |d| d.api_addr.lock().unwrap().clone()))
}

/// Routing by region is not ported yet: no app is left out by it.
#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_directApps(env: *mut JNIEnv, _: jclass) -> jstring {
    to_j(env, "")
}

/// The proxy mode's open listener (127.0.0.1:10810) is not ported yet.
#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_proxyAddress(env: *mut JNIEnv, _: jclass) -> jstring {
    to_j(env, "")
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_setProxyListener(_: *mut JNIEnv, _: jclass, open: jboolean) {
    if open != JNI_FALSE {
        util::warn("proxy mode (an open local proxy for other apps): not ported yet");
    }
}

/// Traffic counters are not ported yet.
#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_speed(env: *mut JNIEnv, _: jclass) -> jstring {
    to_j(env, "0,0")
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_tunMTU(_: *mut JNIEnv, _: jclass) -> jint {
    0
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_tunConfig(env: *mut JNIEnv, _: jclass, mtu: jint) -> jstring {
    let r = guard(env, Err("panic".into()), || match current() {
        Some(d) => d.tun_config(mtu),
        None => Err("the core does not run".to_string()),
    });
    match r {
        Ok(path) => to_j(env, &path),
        Err(e) => {
            throw(env, &e);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_stopTun(env: *mut JNIEnv, _: jclass) {
    guard(env, (), || with_daemon((), |d| d.stop_tun()))
}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_note(env: *mut JNIEnv, _: jclass, message: jstring) {
    util::info(format!("android: {}", from_j(env, message)));
}

/// Rust reads no local zone here; the log's times are UTC.
#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_setTimeZone(_: *mut JNIEnv, _: jclass, _name: jstring, _offset: jint) {}

/// WARP (Aether) is Phase 2: the engine path is noted and not used.
#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_setWarpEngine(_: *mut JNIEnv, _: jclass, _path: jstring) {}

#[no_mangle]
pub unsafe extern "system" fn Java_mobile_Mobile_diagnostic(_: *mut JNIEnv, _: jclass) -> jboolean {
    JNI_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Start writes the token and answers on its API with it; stop ends it.
    #[test]
    fn start_serves_the_api_with_its_token() {
        let dir = std::env::temp_dir().join(format!("aropl-start-{}", std::process::id()));
        start(dir.to_str().unwrap(), false).unwrap();
        assert!(start(dir.to_str().unwrap(), false).is_err(), "a second start is refused");
        let d = current().unwrap();
        let token = std::fs::read_to_string(dir.join(daemon::TOKEN_FILE)).unwrap();
        let addr = d.api_addr.lock().unwrap().clone();
        let ask = |tok: &str| {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(&addr).unwrap();
            write!(s, "GET /api/status HTTP/1.1\r\nHost: x\r\nX-Local-Token: {tok}\r\n\r\n").unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        assert!(ask(&token).starts_with("HTTP/1.1 200"));
        assert!(ask("wrong").starts_with("HTTP/1.1 401"));
        stop();
        assert!(current().is_none());
    }
}
