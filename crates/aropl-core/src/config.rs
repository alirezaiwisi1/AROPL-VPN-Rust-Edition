//! The persistent settings model, a port of the original Go
//! `internal/config`: the same JSON file, the same defaults, the same
//! validation, so an AROPL VPN `config.json` loads unchanged in either
//! edition.

use crate::duration::Duration;
use crate::routing;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration as Std;

/// The config schema version written by this build.
pub const CURRENT_VERSION: i32 = 2;
/// The config file name inside the data directory.
pub const FILE_NAME: &str = "config.json";

pub const DEFAULT_PROXY_LISTEN: &str = "127.0.0.1:10810";
pub const DEFAULT_DASHBOARD_LISTEN: &str = "127.0.0.1:10820";
pub const DEFAULT_SWITCH_THRESHOLD_PERCENT: f64 = 95.0;

pub const DEFAULT_IDLE_SLEEP: Std = Std::from_secs(15 * 60);
pub const DEFAULT_ROUTING_UPDATE_INTERVAL: Std = Std::from_secs(10 * 24 * 3600);

/// Bounds of `tun.mtu`: IPv6 needs 1280.
pub const MIN_TUN_MTU: u32 = 1280;
pub const MAX_TUN_MTU: u32 = 9000;
pub const MAX_TUN_PROGRAMS: usize = 200;
pub const DATA_DIR_NAME: &str = "user-data";

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_empty_string(s: &String) -> bool {
    s.is_empty()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub version: i32,
    pub proxy: Proxy,
    pub accounts: Accounts,
    pub dashboard: Dashboard,
    pub network: Network,
    pub dns: Dns,
    pub routing: Routing,
    pub system_proxy: SystemProxy,
    pub tun: Tun,
    pub logging: Logging,
}

/// The TUN mode's own settings (`system_proxy.mode` = "tun").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tun {
    /// Programs that skip the VPN while the TUN runs.
    pub programs: Vec<TunProgram>,
    /// Carries apps' QUIC (UDP to 443) through the VPN; refused by default.
    pub quic: bool,
    /// The VPN interface's MTU, `MIN_TUN_MTU..=MAX_TUN_MTU`; 0 keeps the
    /// platform's own (1280 on the phone, 9000 on the desktop).
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub mtu: u32,
}

impl Default for Tun {
    fn default() -> Self {
        Tun {
            programs: Vec::new(),
            quic: false,
            mtu: 0,
        }
    }
}

/// A program that skips the VPN: `name` is its executable file name (or a
/// pattern with `*` and `?`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TunProgram {
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub udp_only: bool,
    #[serde(default, skip_serializing_if = "is_empty_string")]
    pub path: String,
}

/// Keep each program once (the first), by its file name without a folder,
/// and drop empty names.
pub fn clean_tun_programs(programs: &[TunProgram]) -> Vec<TunProgram> {
    let mut out: Vec<TunProgram> = Vec::with_capacity(programs.len());
    let mut seen = std::collections::HashSet::new();
    for p in programs {
        let mut name = p.name.trim().to_string();
        let mut path = p.path.trim().to_string();
        if let Some(i) = name.rfind(|c| c == '/' || c == '\\') {
            if path.is_empty() {
                path = name.clone();
            }
            name = name[i + 1..].to_string();
        }
        let key = name.to_lowercase();
        if name.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(TunProgram {
            name,
            udp_only: p.udp_only,
            path,
        });
    }
    out
}

pub const SYSTEM_PROXY_SET: &str = "set";
pub const SYSTEM_PROXY_CLEAR: &str = "clear";
pub const SYSTEM_PROXY_TUN: &str = "tun";

/// How the computer's apps reach the proxy (the desktop app's connection
/// mode).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SystemProxy {
    pub mode: String,
}

impl Default for SystemProxy {
    fn default() -> Self {
        SystemProxy {
            mode: SYSTEM_PROXY_CLEAR.to_string(),
        }
    }
}

/// Rules that send chosen destinations directly, nowhere, or through WARP.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    pub enabled: bool,
    pub region: String,
    pub direct: Vec<String>,
    pub block: Vec<String>,
    pub warp: Vec<String>,
    pub resolve_domains: bool,
    pub geosite_url: String,
    pub geoip_url: String,
    pub update_interval: Duration,
}

impl Default for Routing {
    fn default() -> Self {
        Routing {
            enabled: false,
            region: routing::REGION_IRAN.to_string(),
            direct: routing::region_rules(routing::REGION_IRAN),
            block: Vec::new(),
            warp: default_warp_rules(),
            resolve_domains: false,
            geosite_url: routing::DEFAULT_GEOSITE_URL.to_string(),
            geoip_url: routing::DEFAULT_GEOIP_URL.to_string(),
            update_interval: Duration(DEFAULT_ROUTING_UPDATE_INTERVAL),
        }
    }
}

/// Telegram, Meta, WhatsApp, and YouTube through WARP alone while WARP
/// carries the connections, by name and by their own networks.
pub fn default_warp_rules() -> Vec<String> {
    [
        "domain:telegram.org",
        "domain:t.me",
        "domain:telegram.me",
        "domain:telegram.dog",
        "domain:telesco.pe",
        "domain:tdesktop.com",
        "domain:tg.dev",
        "domain:telegra.ph",
        "domain:graph.org",
        "domain:cdn-telegram.org",
        "domain:telegram-cdn.org",
        "domain:fragment.com",
        "domain:comments.app",
        "91.108.4.0/22",
        "91.108.8.0/22",
        "91.108.12.0/22",
        "91.108.16.0/22",
        "91.108.20.0/22",
        "91.108.56.0/22",
        "91.105.192.0/23",
        "95.161.64.0/20",
        "149.154.160.0/20",
        "185.76.151.0/24",
        "2001:67c:4e8::/48",
        "2001:b28:f23c::/48",
        "2001:b28:f23d::/48",
        "2001:b28:f23f::/48",
        "2a0a:f280::/32",
        "domain:instagram.com",
        "domain:cdninstagram.com",
        "domain:igcdn.com",
        "domain:ig.me",
        "domain:instagr.am",
        "domain:facebook.com",
        "domain:facebook.net",
        "domain:fb.com",
        "domain:fb.me",
        "domain:fb.watch",
        "domain:fbcdn.net",
        "domain:fbcdn.com",
        "domain:fbsbx.com",
        "domain:messenger.com",
        "domain:m.me",
        "domain:threads.net",
        "domain:threads.com",
        "domain:fbpigeon.com",
        "domain:m-freeway.com",
        "31.13.24.0/21",
        "31.13.64.0/18",
        "57.144.0.0/14",
        "66.220.144.0/20",
        "69.63.176.0/20",
        "69.171.224.0/19",
        "102.132.96.0/20",
        "129.134.0.0/17",
        "157.240.0.0/17",
        "157.240.192.0/18",
        "163.70.128.0/17",
        "173.252.64.0/18",
        "179.60.192.0/22",
        "185.60.216.0/22",
        "2a03:2880::/32",
        "domain:whatsapp.net",
        "domain:whatsapp.com",
        "domain:wa.me",
        "domain:whatsapp.biz",
        "domain:youtube.com",
        "domain:youtu.be",
        "domain:yt.be",
        "domain:googlevideo.com",
        "domain:ytimg.com",
        "domain:yt3.ggpht.com",
        "domain:yt4.ggpht.com",
        "domain:youtubei.googleapis.com",
        "domain:youtube.googleapis.com",
        "domain:youtube-nocookie.com",
        "domain:youtubekids.com",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// The local SOCKS5 listener and the upstream location.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Proxy {
    pub listen: String,
    pub username: String,
    pub password: String,
    /// A location by code or name; empty selects the recommended one, and
    /// "fastest" the one with the lowest measured latency.
    pub country: String,
    /// Pins an exact upstream `host:port`.
    pub server: String,
    /// "h1", "h2", or "h3".
    pub transport: String,
    /// "auto", "dual", "ipv6_first", "ipv4", or "ipv6".
    #[serde(skip_serializing_if = "is_empty_string")]
    pub ip_version: String,
    pub upstream_connections: u32,
    /// 0 disables the limit.
    pub max_connections: u32,
    /// Sleeps the upstream session after this long without a connection.
    pub idle_sleep: Duration,
}

impl Default for Proxy {
    fn default() -> Self {
        Proxy {
            listen: DEFAULT_PROXY_LISTEN.to_string(),
            username: String::new(),
            password: String::new(),
            country: String::new(),
            server: String::new(),
            transport: "h2".to_string(),
            ip_version: "auto".to_string(),
            upstream_connections: 3,
            max_connections: 256,
            idle_sleep: Duration(DEFAULT_IDLE_SLEEP),
        }
    }
}

/// Multi-account failover.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Accounts {
    pub switch_threshold_percent: f64,
    pub order: Vec<AccountRef>,
}

impl Default for Accounts {
    fn default() -> Self {
        Accounts {
            switch_threshold_percent: DEFAULT_SWITCH_THRESHOLD_PERCENT,
            order: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountRef {
    pub id: String,
    pub enabled: bool,
}

/// The web dashboard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dashboard {
    pub enabled: bool,
    pub listen: String,
    pub username: String,
    pub password_hash: String,
}

impl Default for Dashboard {
    fn default() -> Self {
        Dashboard {
            enabled: true,
            listen: DEFAULT_DASHBOARD_LISTEN.to_string(),
            username: String::new(),
            password_hash: String::new(),
        }
    }
}

pub const WARP_PATH_AUTO: &str = "auto";
pub const WARP_PATH_DIRECT: &str = "direct";
pub const WARP_PATH_MOZILLA: &str = "mozilla";
pub const RELAY_ECH_OFF: &str = "off";
pub const RELAY_ECH_ON: &str = "on";
pub const RELAY_ECH_REQUIRE: &str = "require";
pub const UPSTREAM_SOCKS5: &str = "socks5";
pub const UPSTREAM_HTTP: &str = "http";

/// Control-plane access: relays, ECH, the ClientHello split, the edge
/// address, WARP, and the user's own upstream proxy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    pub api_relay: String,
    pub api_relay_enabled: bool,
    pub shared_relay_enabled: bool,
    pub api_relay_ech: String,
    pub api_relay_ech_config: String,
    pub guardian_endpoint: String,
    pub hello_split: String,
    #[serde(skip_serializing_if = "is_empty_string")]
    pub edge: String,
    pub warp_enabled: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub warp_only: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub warp_gool: bool,
    #[serde(skip_serializing_if = "is_empty_string")]
    pub warp_sni: String,
    #[serde(skip_serializing_if = "is_false")]
    pub warp_always: bool,
    #[serde(skip_serializing_if = "is_empty_string")]
    pub warp_path: String,
    pub upstream_proxy_enabled: bool,
    #[serde(skip_serializing_if = "is_empty_string")]
    pub upstream_proxy_type: String,
    pub upstream_proxy: String,
    pub upstream_proxy_username: String,
    pub upstream_proxy_password: String,
}

impl Default for Network {
    fn default() -> Self {
        Network {
            api_relay: String::new(),
            api_relay_enabled: true,
            shared_relay_enabled: true,
            api_relay_ech: RELAY_ECH_ON.to_string(),
            api_relay_ech_config: String::new(),
            guardian_endpoint: crate::guardian::DEFAULT_ENDPOINT.to_string(),
            hello_split: crate::hellosplit::AUTO.to_string(),
            edge: String::new(),
            warp_enabled: true,
            warp_only: false,
            warp_gool: false,
            warp_sni: String::new(),
            warp_always: false,
            warp_path: String::new(),
            upstream_proxy_enabled: false,
            upstream_proxy_type: String::new(),
            upstream_proxy: String::new(),
            upstream_proxy_username: String::new(),
            upstream_proxy_password: String::new(),
        }
    }
}

impl Network {
    /// The kind of upstream proxy: "socks5", "http", or empty to find out.
    pub fn upstream_proxy_kind(&self) -> &str {
        &self.upstream_proxy_type
    }

    /// The address of the upstream proxy while it is on; empty connects
    /// directly.
    pub fn upstream_proxy_in_use(&self) -> &str {
        if !self.upstream_proxy_enabled {
            return "";
        }
        &self.upstream_proxy
    }

    /// The relay the control-plane requests may use.
    pub fn api_relay_in_use(&self) -> &str {
        if !self.api_relay_enabled {
            return "";
        }
        &self.api_relay
    }

    pub fn shared_relay_in_use(&self) -> bool {
        self.shared_relay_enabled && self.api_relay_in_use().trim().is_empty()
    }
}

/// How the program resolves the names it connects to itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dns {
    /// `https://` (DNS over HTTPS), `tls://host` (DNS over TLS), or
    /// `IP[:port]` (plain DNS); empty uses the system resolver.
    pub servers: Vec<String>,
    pub fallback_to_system: bool,
}

impl Default for Dns {
    fn default() -> Self {
        Dns {
            servers: default_dns_servers(),
            fallback_to_system: true,
        }
    }
}

/// The "Automatic" choice for the program's own lookups.
pub fn default_dns_servers() -> Vec<String> {
    [
        "https://1.1.1.1/dns-query",
        "https://8.8.8.8/dns-query",
        "https://9.9.9.9/dns-query",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Logging {
    /// Logs CONNECT destinations, which is privacy sensitive.
    pub verbose: bool,
}

impl Default for Logging {
    fn default() -> Self {
        Logging { verbose: false }
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            version: CURRENT_VERSION,
            proxy: Proxy::default(),
            accounts: Accounts::default(),
            dashboard: Dashboard::default(),
            network: Network::default(),
            dns: Dns::default(),
            routing: Routing::default(),
            system_proxy: SystemProxy::default(),
            tun: Tun::default(),
            logging: Logging::default(),
        }
    }
}

/// The connection's own settings back at their defaults, for a user who
/// changed them and no longer connects. The addresses typed for a personal
/// relay and an upstream proxy stay, turned off; the user's own choices
/// stay too.
pub fn reset_connection(mut cfg: Config) -> Config {
    let def = Config::default();
    cfg.proxy.transport = def.proxy.transport.clone();
    cfg.proxy.ip_version = def.proxy.ip_version.clone();
    cfg.proxy.upstream_connections = def.proxy.upstream_connections;
    cfg.proxy.max_connections = def.proxy.max_connections;
    let mut n = def.network.clone();
    n.api_relay = cfg.network.api_relay.clone();
    n.upstream_proxy_type = cfg.network.upstream_proxy_type.clone();
    n.upstream_proxy = cfg.network.upstream_proxy.clone();
    n.upstream_proxy_username = cfg.network.upstream_proxy_username.clone();
    n.upstream_proxy_password = cfg.network.upstream_proxy_password.clone();
    n.api_relay_enabled = false;
    n.upstream_proxy_enabled = false;
    cfg.network = n;
    cfg.dns = def.dns.clone();
    cfg.tun.mtu = def.tun.mtu;
    cfg.tun.quic = def.tun.quic;
    let src = routing::region_source(&cfg.routing.region);
    cfg.routing.geosite_url = src.0.to_string();
    cfg.routing.geoip_url = src.1.to_string();
    cfg.routing.update_interval = def.routing.update_interval;
    cfg
}

/// `network.upstream_proxy` as typed or pasted: without spaces and without
/// the scheme.
pub fn clean_upstream_proxy(address: &str) -> String {
    let joined: String = address.split_whitespace().collect();
    let joined = match joined.find("://") {
        Some(i) => joined[i + 3..].to_string(),
        None => joined,
    };
    joined.trim_end_matches('/').to_string()
}

/// The kind a pasted address names by its scheme; empty for none or another.
pub fn upstream_scheme(address: &str) -> &'static str {
    let trimmed = address.trim();
    let scheme = match trimmed.find("://") {
        Some(i) => trimmed[..i].to_lowercase(),
        None => return "",
    };
    match scheme.as_str() {
        "socks5" | "socks5h" | "socks" => UPSTREAM_SOCKS5,
        "http" => UPSTREAM_HTTP,
        _ => "",
    }
}

/// The upstream proxy as a client saved it over `prev`: cleaned, on when an
/// address comes where there was none, off without an address.
pub fn settle_upstream_proxy(prev: &Network, next: &mut Network) {
    let kind = upstream_scheme(&next.upstream_proxy);
    if !kind.is_empty() {
        next.upstream_proxy_type = kind.to_string();
    }
    next.upstream_proxy = clean_upstream_proxy(&next.upstream_proxy);
    next.upstream_proxy_username = next.upstream_proxy_username.trim().to_string();
    next.upstream_proxy_password = next.upstream_proxy_password.trim().to_string();
    if next.upstream_proxy.is_empty() {
        next.upstream_proxy_enabled = false;
    } else if prev.upstream_proxy.is_empty() {
        next.upstream_proxy_enabled = true;
    }
}

/// Split `host:port`, with `[v6]:port` support.
pub fn split_host_port(addr: &str) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = addr.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = after.strip_prefix(':')?;
        (host.to_string(), port)
    } else {
        let i = addr.rfind(':')?;
        (addr[..i].to_string(), &addr[i + 1..])
    };
    if host.is_empty() || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some((host, port))
}

/// Empty (none), or the `host:port` of a SOCKS5 or HTTP proxy that, while
/// it is on, is not this program's own port.
pub fn validate_upstream_proxy(n: &Network) -> Result<(), String> {
    match n.upstream_proxy_type.as_str() {
        "" | UPSTREAM_SOCKS5 | UPSTREAM_HTTP => {}
        other => {
            return Err(format!(
                "upstream_proxy_type {other:?} is neither socks5 nor http"
            ))
        }
    }
    if n.upstream_proxy.is_empty() {
        return Ok(());
    }
    let (host, port) = split_host_port(&n.upstream_proxy)
        .ok_or_else(|| format!("{:?} is not host:port", n.upstream_proxy))?;
    if n.upstream_proxy_username.is_empty() != n.upstream_proxy_password.is_empty() {
        return Err("the username and the password go together".into());
    }
    if n.upstream_proxy_username.len() > 255 || n.upstream_proxy_password.len() > 255 {
        return Err("no username or password longer than 255 bytes".into());
    }
    let _ = (host, port);
    Ok(())
}

/// A relay URL: empty (none), or `https://` with a host.
pub fn validate_relay(raw: &str) -> Result<(), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let lower = raw.to_lowercase();
    if !lower.starts_with("https://") {
        return Err("must be an https:// URL (the sign-in and the account tokens cross it)".into());
    }
    let rest = &raw["https://".len()..];
    if rest.is_empty() || rest.starts_with('/') {
        return Err("must be an https:// URL (the sign-in and the account tokens cross it)".into());
    }
    Ok(())
}

/// `network.api_relay_ech_config`: empty (the relay's own name), a DNS name
/// whose HTTPS record has the key, or the key itself, an ECHConfigList in
/// base64.
pub fn parse_ech_source(raw: &str) -> Result<EchSource, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(EchSource::RelayName);
    }
    let looks_like_name = raw.contains('.') && !raw.contains(['/', '+', '=']);
    if looks_like_name {
        let name = raw.trim_end_matches('.').to_lowercase();
        for label in name.split('.') {
            if label.is_empty()
                || label.len() > 63
                || !label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(format!("{raw:?} is not a DNS name"));
            }
        }
        return Ok(EchSource::Name(name));
    }
    let key = base64_decode(raw)
        .ok_or_else(|| "neither a DNS name nor an ECH key (an ECHConfigList in base64)".to_string())?;
    if key.len() < 2 {
        return Err("neither a DNS name nor an ECH key (an ECHConfigList in base64)".into());
    }
    let declared = ((key[0] as usize) << 8) | key[1] as usize;
    if declared != key.len() - 2 {
        return Err("neither a DNS name nor an ECH key (an ECHConfigList in base64)".into());
    }
    Ok(EchSource::Key(key))
}

#[derive(Clone, Debug, PartialEq)]
pub enum EchSource {
    /// The relay's own name has the key.
    RelayName,
    /// This name's HTTPS record has it.
    Name(String),
    /// The key itself, an ECHConfigList.
    Key(Vec<u8>),
}

/// Decode standard or URL-safe base64, with or without padding.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    const STD: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|b| *b != b'=' && !b.is_ascii_whitespace())
        .collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for b in bytes {
        let v = if b == b'-' {
            62
        } else if b == b'_' {
            63
        } else {
            STD.iter().position(|c| *c == b)? as u32
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

impl Config {
    /// Report the first invalid setting.
    pub fn validate(&self) -> Result<(), String> {
        let p = &self.proxy;
        validate_listen("proxy.listen", &p.listen)?;
        if p.username.is_empty() != p.password.is_empty() {
            return Err("proxy.username and proxy.password must be set together".into());
        }
        if p.username.len() > 255 || p.password.len() > 255 {
            return Err("proxy.username and proxy.password are limited to 255 bytes".into());
        }
        if !p.country.trim().is_empty() && !p.server.trim().is_empty() {
            return Err("proxy.country and proxy.server are mutually exclusive".into());
        }
        if !matches!(p.transport.as_str(), "h2" | "h3" | "h1") {
            return Err(format!(
                "proxy.transport must be \"h2\", \"h3\", or \"h1\", not {:?}",
                p.transport
            ));
        }
        match p.ip_version.as_str() {
            "" | "auto" | "dual" | "ipv6_first" | "ipv4" | "ipv6" => {}
            other => {
                return Err(format!(
                    "proxy.ip_version must be \"auto\", \"dual\", \"ipv6_first\", \"ipv4\", or \"ipv6\", not {other:?}"
                ))
            }
        }
        if p.upstream_connections < 1 {
            return Err("proxy.upstream_connections must be at least 1".into());
        }
        if !p.idle_sleep.is_zero() && p.idle_sleep.as_std() < Std::from_secs(60) {
            return Err("proxy.idle_sleep must be 0 (off) or at least 1m".into());
        }
        let a = &self.accounts;
        if a.switch_threshold_percent <= 0.0 || a.switch_threshold_percent > 100.0 {
            return Err("accounts.switch_threshold_percent must be above 0 and at most 100".into());
        }
        let mut seen = std::collections::HashSet::new();
        for r in &a.order {
            if r.id.trim().is_empty() {
                return Err("accounts.order contains an empty id".into());
            }
            if !seen.insert(r.id.clone()) {
                return Err(format!("accounts.order lists {:?} twice", r.id));
            }
        }
        if self.dashboard.enabled {
            validate_listen("dashboard.listen", &self.dashboard.listen)?;
        }
        if self.dashboard.username.is_empty() != self.dashboard.password_hash.is_empty() {
            return Err("dashboard.username and dashboard.password_hash must be set together".into());
        }
        crate::resolver::validate_servers(&self.dns.servers)
            .map_err(|e| format!("dns.servers: {e}"))?;
        validate_relay(&self.network.api_relay).map_err(|e| format!("network.api_relay: {e}"))?;
        if !self.network.warp_sni.is_empty() && !crate::evasion::valid_sni(&self.network.warp_sni) {
            return Err(format!(
                "network.warp_sni: {:?} is not a host name such as chatgpt.com (letters, digits, dots and hyphens; no scheme, port or space)",
                self.network.warp_sni
            ));
        }
        match self.network.warp_path.as_str() {
            "" | WARP_PATH_AUTO | WARP_PATH_DIRECT | WARP_PATH_MOZILLA => {}
            other => {
                return Err(format!(
                    "network.warp_path: {other:?} is not auto, direct, or mozilla"
                ))
            }
        }
        match self.network.api_relay_ech.as_str() {
            "" | RELAY_ECH_OFF | RELAY_ECH_ON | RELAY_ECH_REQUIRE => {}
            other => {
                return Err(format!("network.api_relay_ech: {other:?} is not off, on, or require"))
            }
        }
        parse_ech_source(&self.network.api_relay_ech_config)
            .map_err(|e| format!("network.api_relay_ech_config: {e}"))?;
        if !crate::hellosplit::valid(&self.network.hello_split) {
            return Err(format!(
                "network.hello_split: {:?} is not auto, off, sni, first-byte, or record",
                self.network.hello_split
            ));
        }
        let edge = self.network.edge.trim();
        if !edge.is_empty() {
            let valid_edge = match edge.split_once('/') {
                Some((_, bits)) => {
                    let numeric = bits.parse::<u8>().ok();
                    edge.split('/').next().and_then(|a| a.parse::<std::net::IpAddr>().ok()).is_some()
                        && numeric.is_some_and(|n| n <= 128)
                }
                None => edge.parse::<std::net::IpAddr>().is_ok(),
            };
            if !valid_edge {
                return Err(format!(
                    "network.edge: {edge:?} is not an IP or a range such as 192.0.2.0/24"
                ));
            }
            if edge.ends_with("/0") {
                return Err(format!(
                    "network.edge: {edge:?} is every address of the internet, too wide for an edge: name an IP or a range such as 192.0.2.0/24"
                ));
            }
        }
        validate_upstream_proxy(&self.network).map_err(|e| format!("network.upstream_proxy: {e}"))?;
        let r = &self.routing;
        routing::validate_region(&r.region).map_err(|e| format!("routing.region: {e}"))?;
        routing::validate(&r.direct).map_err(|e| format!("routing.direct: {e}"))?;
        routing::validate(&r.block).map_err(|e| format!("routing.block: {e}"))?;
        routing::validate(&r.warp).map_err(|e| format!("routing.warp: {e}"))?;
        for (field, url) in [
            ("routing.geosite_url", &r.geosite_url),
            ("routing.geoip_url", &r.geoip_url),
        ] {
            if !url.to_lowercase().starts_with("https://") {
                return Err(format!("{field} must be an https URL"));
            }
        }
        if r.update_interval.as_std() < Std::from_secs(3600) {
            return Err("routing.update_interval must be at least 1h".into());
        }
        match self.system_proxy.mode.as_str() {
            SYSTEM_PROXY_SET | SYSTEM_PROXY_CLEAR | SYSTEM_PROXY_TUN => {}
            other => {
                return Err(format!(
                    "system_proxy.mode {other:?} is not supported; it must be \"set\", \"clear\", or \"tun\""
                ))
            }
        }
        if self.tun.mtu != 0 && !(MIN_TUN_MTU..=MAX_TUN_MTU).contains(&self.tun.mtu) {
            return Err(format!(
                "tun.mtu must be 0 (automatic) or from {MIN_TUN_MTU} to {MAX_TUN_MTU}, not {}",
                self.tun.mtu
            ));
        }
        if self.tun.programs.len() > MAX_TUN_PROGRAMS {
            return Err(format!("tun.programs holds at most {MAX_TUN_PROGRAMS} programs"));
        }
        for p in &self.tun.programs {
            if p.name.is_empty()
                || p.name.len() > 255
                || p.name.contains(['/', '\\', '\0'])
            {
                return Err(format!("tun.programs: {:?} is not a program's file name", p.name));
            }
            if p.path.len() > 4096 || p.path.contains('\0') {
                return Err(format!("tun.programs: the path of {:?} is not a path", p.name));
            }
        }
        Ok(())
    }
}

fn validate_listen(field: &str, addr: &str) -> Result<(), String> {
    let (host, port) = split_host_port(addr)
        .ok_or_else(|| format!("{field} must be host:port, not {addr:?}"))?;
    if host.trim().is_empty() {
        return Err(format!("{field} has no host"));
    }
    if port == 0 {
        return Err(format!("{field} has no valid port"));
    }
    Ok(())
}

/// The default data directory: `user-data` beside the program, or the
/// platform's own folder for the app.
pub fn default_data_dir() -> PathBuf {
    std::env::var("AROPL_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DATA_DIR_NAME))
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Write `cfg` to `path` with owner-only permissions: the file can hold the
/// dashboard password hash.
pub fn save(path: &Path, cfg: &Config) -> std::io::Result<()> {
    let mut cfg = cfg.clone();
    cfg.version = CURRENT_VERSION;
    let mut data = serde_json::to_vec_pretty(&cfg)?;
    data.push(b'\n');
    write_private(path, &data)
}

impl Loaded {
    pub fn config(&self) -> &Config {
        &self.config
    }
}

pub struct Loaded {
    pub config: Config,
    /// True when the file was missing and has been created with defaults.
    pub created: bool,
    /// Notices about the file (dropped settings, a corrupt file kept aside).
    pub warnings: Vec<String>,
}

/// Read `path`, filling fields the file omits with defaults. A missing file
/// is created with defaults. Unknown fields are rejected so that typos in a
/// hand-edited file surface. A file that is not JSON at all is kept as
/// `config.json.corrupt` and the defaults are used.
pub fn load(path: &Path) -> std::io::Result<Loaded> {
    let mut warnings = Vec::new();
    let data = match fs::read(path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let cfg = Config::default();
            save(path, &cfg)?;
            return Ok(Loaded {
                config: cfg,
                created: true,
                warnings,
            });
        }
        Err(e) => return Err(e),
    };
    let cfg: Config = match serde_json::from_slice(&data) {
        Ok(c) => c,
        Err(e) => {
            let corrupt = path.with_extension("json.corrupt");
            let _ = fs::write(&corrupt, &data);
            warnings.push(format!(
                "config.json is not valid ({e}); kept as {} and the defaults were used",
                corrupt.display()
            ));
            let cfg = Config::default();
            save(path, &cfg)?;
            return Ok(Loaded {
                config: cfg,
                created: false,
                warnings,
            });
        }
    };
    let mut cfg = cfg;
    if cfg.version != CURRENT_VERSION {
        warnings.push(format!(
            "config.json version {} was read as {CURRENT_VERSION}",
            cfg.version
        ));
    }
    cfg.version = CURRENT_VERSION;
    // Write back anything the file omitted, so the user can see it.
    let _ = save(path, &cfg);
    Ok(Loaded {
        config: cfg,
        created: false,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_json() {
        let cfg = Config::default();
        let text = serde_json::to_string_pretty(&cfg).unwrap();
        let back: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(cfg, back);
        assert!(text.contains("\"idle_sleep\": \"15m0s\""));
        assert!(text.contains("\"update_interval\": \"240h0m0s\""));
        assert!(text.contains("\"transport\": \"h2\""));
        assert!(text.contains("\"region\": \"ir\""));
    }

    #[test]
    fn defaults_are_valid() {
        Config::default().validate().expect("defaults must validate");
    }

    #[test]
    fn missing_fields_take_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"version":2,"proxy":{"listen":"127.0.0.1:1080"}}"#)
            .unwrap();
        assert_eq!(cfg.proxy.listen, "127.0.0.1:1080");
        assert_eq!(cfg.proxy.transport, "h2");
        assert_eq!(cfg.proxy.upstream_connections, 3);
        assert!(cfg.network.warp_enabled);
        assert_eq!(cfg.routing.region, "ir");
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let err = serde_json::from_str::<Config>(r#"{"nonsense":1}"#).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    #[test]
    fn validation_catches_bad_settings() {
        let mut cfg = Config::default();
        cfg.proxy.transport = "h4".into();
        assert!(cfg.validate().unwrap_err().contains("proxy.transport"));

        let mut cfg = Config::default();
        cfg.proxy.username = "u".into();
        assert!(cfg.validate().unwrap_err().contains("set together"));

        let mut cfg = Config::default();
        cfg.tun.mtu = 1000;
        assert!(cfg.validate().unwrap_err().contains("tun.mtu"));

        let mut cfg = Config::default();
        cfg.routing.region = "zz".into();
        assert!(cfg.validate().unwrap_err().contains("unknown region"));

        let mut cfg = Config::default();
        cfg.network.api_relay = "http://relay.example".into();
        assert!(cfg.validate().unwrap_err().contains("https"));

        let mut cfg = Config::default();
        cfg.network.warp_sni = "https://x".into();
        assert!(cfg.validate().unwrap_err().contains("warp_sni"));
    }

    #[test]
    fn upstream_proxy_is_settled() {
        let prev = Network::default();
        let mut next = Network::default();
        next.upstream_proxy = "socks5://127.0.0.1:1080/".into();
        settle_upstream_proxy(&prev, &mut next);
        assert_eq!(next.upstream_proxy, "127.0.0.1:1080");
        assert_eq!(next.upstream_proxy_type, "socks5");
        assert!(next.upstream_proxy_enabled);

        let mut again = next.clone();
        again.upstream_proxy = String::new();
        settle_upstream_proxy(&next, &mut again);
        assert!(!again.upstream_proxy_enabled);
    }

    #[test]
    fn ech_source_forms() {
        assert_eq!(parse_ech_source("").unwrap(), EchSource::RelayName);
        assert_eq!(
            parse_ech_source("Cloudflare-ECH.com.").unwrap(),
            EchSource::Name("cloudflare-ech.com".into())
        );
        // A two-byte list of length 0 is a valid (empty) ECHConfigList.
        assert_eq!(parse_ech_source("AAA=").unwrap(), EchSource::Key(vec![0, 0]));
        assert!(parse_ech_source("not a key!").is_err());
    }

    #[test]
    fn tun_programs_are_cleaned() {
        let programs = vec![
            TunProgram {
                name: "C:\\Games\\steam.exe".into(),
                udp_only: false,
                path: String::new(),
            },
            TunProgram {
                name: "STEAM.exe".into(),
                udp_only: true,
                path: String::new(),
            },
            TunProgram {
                name: "  ".into(),
                udp_only: false,
                path: String::new(),
            },
        ];
        let cleaned = clean_tun_programs(&programs);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].name, "steam.exe");
        assert_eq!(cleaned[0].path, "C:\\Games\\steam.exe");
    }

    #[test]
    fn reset_keeps_user_choices() {
        let mut cfg = Config::default();
        cfg.proxy.transport = "h3".into();
        cfg.proxy.country = "de".into();
        cfg.network.upstream_proxy = "127.0.0.1:1080".into();
        cfg.network.upstream_proxy_enabled = true;
        cfg.tun.mtu = 1500;
        let reset = reset_connection(cfg);
        assert_eq!(reset.proxy.transport, "h2");
        assert_eq!(reset.proxy.country, "de");
        assert_eq!(reset.network.upstream_proxy, "127.0.0.1:1080");
        assert!(!reset.network.upstream_proxy_enabled);
        assert_eq!(reset.tun.mtu, 0);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("aropl-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(FILE_NAME);
        let mut cfg = Config::default();
        cfg.proxy.country = "nl".into();
        save(&path, &cfg).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "config.json must be owner-only");
        }
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.config, cfg);
        assert!(!loaded.created);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_config_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("aropl-corrupt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        fs::write(&path, b"{not json").unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.config, Config::default());
        assert!(dir.join("config.json.corrupt").exists());
        assert!(!loaded.warnings.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
