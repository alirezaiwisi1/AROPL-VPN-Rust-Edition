//! The JNI bridge: the only Rust the Android layer calls directly.
//!
//! Kotlin owns three things and nothing else: the `VpnService` that the
//! platform requires a `Service` for, the file descriptor handoff, and the
//! activity lifecycle. Every decision — which addresses, which routes, which
//! apps, which MTU — is made here by the core, and Kotlin only applies what
//! it is told.

use aropl_core::config::{self, Config};
use aropl_core::tun::{self, interface_config, IpMode};
use std::ffi::{c_char, CStr, CString};
use std::os::raw::c_int;
use std::path::PathBuf;
use std::sync::Mutex;

/// What the bridge keeps between calls.
struct Bridge {
    dir: PathBuf,
    cfg: Config,
    /// The last error, for `lastError`.
    last_error: String,
    running: bool,
}

static BRIDGE: Mutex<Option<Bridge>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Bridge) -> R) -> Option<R> {
    let mut guard = BRIDGE.lock().ok()?;
    guard.as_mut().map(f)
}

fn to_c(s: String) -> *mut c_char {
    match CString::new(s) {
        Ok(c) => c.into_raw(),
        Err(_) => CString::new("").expect("empty").into_raw(),
    }
}

unsafe fn from_c(s: *const c_char) -> String {
    if s.is_null() {
        return String::new();
    }
    CStr::from_ptr(s).to_string_lossy().into_owned()
}

/// Free a string this bridge returned.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeFreeString(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    text: *mut c_char,
) {
    if !text.is_null() {
        drop(CString::from_raw(text));
    }
}

/// Load the settings from `dataDir` and return the interface configuration
/// as JSON, for the VpnService to apply. Called once, before start().
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeInit(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    data_dir: *const c_char,
    mtu: c_int,
    excluded: *const c_char,
) -> *mut c_char {
    let dir = PathBuf::from(from_c(data_dir));
    let path = dir.join(config::FILE_NAME);
    let loaded = match config::load(&path) {
        Ok(l) => l,
        Err(e) => {
            return to_c(format!(
                "{{\"error\":{}}}",
                serde_json::to_string(&format!("{}: {e}", path.display())).unwrap_or_default()
            ))
        }
    };
    let mut cfg = loaded.config;
    if mtu > 0 {
        cfg.tun.mtu = mtu as u32;
    }
    let excluded: Vec<String> = from_c(excluded)
        .split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
        .collect();
    let mode = IpMode::parse(&cfg.proxy.ip_version).unwrap_or(IpMode::Auto);
    let interface = interface_config(cfg.tun.mtu, mode, &excluded);
    let json = serde_json::json!({
        "address": interface.address.to_string(),
        "prefixLen": interface.prefix_len,
        "dns": interface.dns.to_string(),
        "mtu": interface.mtu,
        "routeV4": interface.route_v4,
        "routeV6": interface.route_v6,
        "excluded": interface.excluded_packages,
        "fakeNetwork": tun::FAKE_NETWORK.to_string(),
        "fakeNetmask": tun::FAKE_NETMASK.to_string(),
        "quic": cfg.tun.quic,
        "transport": cfg.proxy.transport,
        "country": cfg.proxy.country,
    });
    if let Ok(mut guard) = BRIDGE.lock() {
        *guard = Some(Bridge {
            dir,
            cfg,
            last_error: String::new(),
            running: false,
        });
    }
    to_c(json.to_string())
}

/// Start: the tunnel is opened on the Kotlin side (the VpnService's own
/// thread), so this only records the intent and clears the last error.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeStart(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    with(|b| {
        b.running = true;
        b.last_error.clear();
        0
    })
    .unwrap_or(-1)
}

#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeStop(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    with(|b| {
        b.running = false;
    });
}

#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeIsOn(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    with(|b| if b.running { 1 } else { 0 }).unwrap_or(0)
}

/// The last failure, as text; empty when there was none.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeLastError(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> *mut c_char {
    to_c(with(|b| b.last_error.clone()).unwrap_or_default())
}

/// The interface MTU the settings ask for (0 means the platform's own).
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeTunMtu(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> c_int {
    with(|b| b.cfg.tun.mtu as c_int).unwrap_or(0)
}

/// The apps left out of the VPN, comma separated.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeDirectApps(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> *mut c_char {
    to_c(
        with(|b| {
            b.cfg
                .tun
                .programs
                .iter()
                .map(|p| p.name.clone())
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default(),
    )
}

/// The settings file this build loaded, for the app's "data folder" row.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeDataDir(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> *mut c_char {
    to_c(
        with(|b| b.dir.display().to_string()).unwrap_or_else(|| config::default_data_dir().display().to_string()),
    )
}

/// A network change: the connection is reopened on the new network.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeNetworkChanged(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    connected: c_int,
) {
    with(|b| {
        if connected == 0 && b.running {
            b.last_error = "the network went away".to_string();
        }
    });
}

#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeVersion(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> *mut c_char {
    to_c(format!("{} (Rust)", aropl_core::VERSION))
}

/// Whether an address stands for a name (the fake range): the VpnService
/// uses this to tell a name's stand-in from a real address.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeIsFakeAddress(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    address: *const c_char,
) -> c_int {
    let text = from_c(address);
    match text.parse::<std::net::IpAddr>() {
        Ok(addr) if tun::is_fake(addr) => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_round_trip() {
        let c = to_c("hello".to_string());
        let back = unsafe { from_c(c) };
        assert_eq!(back, "hello");
        unsafe { drop(CString::from_raw(c)) };
    }

    #[test]
    fn null_is_empty() {
        assert_eq!(unsafe { from_c(std::ptr::null()) }, "");
    }

    #[test]
    fn bridge_state_is_recorded() {
        {
            let mut guard = BRIDGE.lock().unwrap();
            *guard = Some(Bridge {
                dir: PathBuf::from("/tmp"),
                cfg: Config::default(),
                last_error: String::new(),
                running: false,
            });
        }
        assert!(with(|b| b.running).unwrap_or(true) == false);
        with(|b| b.running = true);
        assert!(with(|b| b.running).unwrap_or(false));
    }
}
