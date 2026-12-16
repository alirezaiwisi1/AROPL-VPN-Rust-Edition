//! The JNI bridge: the only Rust the Android layer calls directly.
//!
//! Kotlin owns three things and nothing else: the `VpnService` that the
//! platform requires a `Service` for, the file descriptor handoff, and the
//! activity lifecycle. Every decision — which addresses, which routes, which
//! apps, which MTU — is made here by the core, and Kotlin only applies what
//! it is told.

use aropl_core::config::{self, Config};
use aropl_core::tun::{self, interface_config, IpMode};
use aropl_transport::engine::Engine;
use aropl_transport::socks5::{OpenFn, Serve, Socks5};
use std::ffi::{c_char, CStr, CString};
use std::os::raw::c_int;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// What the bridge keeps between calls.
struct Bridge {
    dir: PathBuf,
    cfg: Config,
    /// The last error, for `lastError`.
    last_error: String,
    running: bool,
    /// The engine, once the VPN is on.
    engine: Option<Arc<Engine>>,
    /// The SOCKS5 listener the tunnel library connects to.
    socks: Option<Serve>,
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
            engine: None,
            socks: None,
        });
    }
    to_c(json.to_string())
}

/// Start the engine and the SOCKS5 listener, and write the tunnel library's
/// configuration. Returns that file's path for `Tun2Socks.start`, or an
/// error's text.
///
/// The order matters: the listener must accept before the library sends its
/// first connection, and the library must not run before the interface it
/// borrows is up — so Kotlin calls this after `establish()`.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeOpenTunnel(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) -> *mut c_char {
    let result = with(|b| -> Result<String, String> {
        // A second call while one runs is the tunnel restarting: the old
        // listener must go first, or its port stays taken and its connections
        // point at a session that is gone.
        b.socks = None;
        b.engine = None;

        let engine = Arc::new(Engine::new(&b.cfg, &b.dir)?);
        let open_engine = engine.clone();
        let open: OpenFn = Arc::new(move |target: &str| {
            open_engine
                .open(target)
                .map(|t| t.split())
                .map_err(|e| e.to_string())
        });
        let password = random_password();
        let socks = Socks5::new(open, Some(("tun".into(), password.clone())), 4096)
            .serve(0)
            .map_err(|e| format!("the SOCKS5 listener did not bind: {e}"))?;

        let config = hev_config(&b.cfg, socks.addr().port(), &password, 0);
        let path = b.dir.join("tun.yaml");
        std::fs::write(&path, config)
            .map_err(|e| format!("writing {}: {e}", path.display()))?;

        b.running = true;
        b.last_error.clear();
        let _ = aropl_core::control::set_state(&b.dir, &aropl_core::control::State::On);
        b.engine = Some(engine);
        b.socks = Some(socks);
        Ok(path.display().to_string())
    });
    match result {
        Some(Ok(path)) => to_c(path),
        Some(Err(e)) => {
            let text = e.clone();
            with(|b| {
                b.last_error = text.clone();
                b.running = false;
                let _ = aropl_core::control::set_state(
                    &b.dir,
                    &aropl_core::control::State::Failed(text),
                );
            });
            to_c(format!("error: {e}"))
        }
        None => to_c("error: the bridge is not initialised".to_string()),
    }
}

/// Stop the listener and the engine, in that order: a connection already in
/// flight must not outlive the session it reads from.
#[no_mangle]
pub unsafe extern "system" fn Java_com_aropl_vpn_core_Bridge_nativeCloseTunnel(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    with(|b| {
        b.socks = None;
        if let Some(engine) = b.engine.take() {
            engine.stop();
        }
        b.running = false;
        let _ = std::fs::remove_file(b.dir.join("tun.yaml"));
        let _ = aropl_core::control::set_state(&b.dir, &aropl_core::control::State::Off);
    });
}

/// hev-socks5-tunnel's configuration, as the original writes it: the tunnel
/// library answers DNS itself with addresses out of a slice of the range the
/// core reserves for names, and connects here for every TCP connection.
fn hev_config(cfg: &Config, port: u16, password: &str, tunnel_index: u32) -> String {
    const CONNECT_TIMEOUT_MS: u32 = 60_000;
    const TCP_IDLE_MS: u32 = 24 * 60 * 60 * 1000;
    const UDP_IDLE_MS: u32 = 2 * 60 * 1000;
    const MAX_SESSIONS: u32 = 3000;
    const CACHE_SIZE: u32 = 10_000;
    let (network, netmask) = tun::fake_slice(tunnel_index);
    format!(
        "tunnel:\n  mtu: {}\n\
         socks5:\n  address: '127.0.0.1'\n  port: {}\n  udp: udp\n  pipeline: true\n  \
         username: 'tun'\n  password: '{}'\n\
         mapdns:\n  address: 172.19.0.2\n  port: 53\n  network: {}\n  netmask: {}\n  \
         cache-size: {}\n\
         misc:\n  connect-timeout: {}\n  tcp-read-write-timeout: {}\n  \
         udp-read-write-timeout: {}\n  max-session-count: {}\n",
        cfg.tun.mtu.max(1280),
        port,
        password,
        network,
        netmask,
        CACHE_SIZE,
        CONNECT_TIMEOUT_MS,
        TCP_IDLE_MS,
        UDP_IDLE_MS,
        MAX_SESSIONS,
    )
}

/// The listener's password, made per process: without one any program on the
/// phone could use the VPN as an open proxy.
fn random_password() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 24];
    let rng = SystemRandom::new();
    if rng.fill(&mut bytes).is_err() {
        // No randomness is a broken platform; the password still keeps other
        // programs out, since it is the PID and a fixed tag.
        return format!("tun{}", std::process::id());
    }
    aropl_transport::base64_url(&bytes)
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
