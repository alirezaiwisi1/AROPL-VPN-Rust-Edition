//! AROPL VPN's Rust core: the settings, the routes, the names, the interface,
//! the server list, and the connection's state — everything that decides
//! what the app does, with no platform code so it can be tested anywhere.

pub mod accounts;
pub mod accounts_manager;
pub mod config;
pub mod control;
pub mod duration;
pub mod evasion;
pub mod guardian;
pub mod hellosplit;
pub mod netcheck;
pub mod resolver;
pub mod routing;
pub mod serverlist;
pub mod state;
pub mod transport;
pub mod tun;

pub use config::{Config, Loaded};
pub use duration::Duration;
pub use routing::{Action, Decision, Router, RouterConfig};
pub use state::{Connection, State};

/// The program's version, shown in the UI and sent in the User-Agent.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The User-Agent used for the control plane, in the shape Firefox sends.
pub fn user_agent() -> String {
    format!("Mozilla/5.0 (Android 14; Mobile; rv:160.0) Gecko/160.0 Firefox/160.0 aropl-rust/{VERSION}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_names_firefox_and_the_build() {
        let ua = user_agent();
        assert!(ua.contains("Firefox/160.0"));
        assert!(ua.contains("aropl-rust/"));
    }

    /// The three settings files a user moves between editions: a Go-written
    /// one must load here and keep every feature switch.
    #[test]
    fn loads_a_go_written_config() {
        let json = r#"{
          "version": 2,
          "proxy": {"listen":"127.0.0.1:10810","transport":"h3","ip_version":"dual",
                    "upstream_connections":5,"max_connections":512,"idle_sleep":"15m0s",
                    "country":"fastest"},
          "accounts": {"switch_threshold_percent":90,"order":[{"id":"a1","enabled":true}]},
          "dashboard": {"enabled":false,"listen":"127.0.0.1:10820"},
          "network": {"warp_enabled":true,"warp_gool":true,"hello_split":"record",
                      "upstream_proxy":"127.0.0.1:1080","upstream_proxy_enabled":true,
                      "upstream_proxy_type":"socks5"},
          "dns": {"servers":["tls://9.9.9.9","1.1.1.1"],"fallback_to_system":false},
          "routing": {"enabled":true,"region":"ir","direct":["geosite:ir"],"block":["domain:ads.example"],
                      "warp":["domain:t.me"],"resolve_domains":true,
                      "geosite_url":"https://example/geosite.dat","geoip_url":"https://example/geoip.dat",
                      "update_interval":"240h0m0s"},
          "system_proxy": {"mode":"tun"},
          "tun": {"programs":[{"name":"steam.exe","udp_only":true}],"quic":true,"mtu":1400},
          "logging": {"verbose":true}
        }"#;
        let cfg: Config = serde_json::from_str(json).expect("a Go config must load");
        cfg.validate().expect("and must validate");
        assert_eq!(cfg.proxy.transport, "h3");
        assert_eq!(cfg.proxy.idle_sleep, Duration::from_secs(900));
        assert!(cfg.network.warp_gool);
        assert_eq!(cfg.routing.update_interval, Duration::from_secs(864000));
        assert_eq!(cfg.tun.mtu, 1400);
        assert!(cfg.tun.quic);
        assert_eq!(cfg.dns.servers, vec!["tls://9.9.9.9", "1.1.1.1"]);
        assert_eq!(cfg.system_proxy.mode, "tun");
        // And it writes back in the same shape.
        let text = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(back, cfg);
    }
}
