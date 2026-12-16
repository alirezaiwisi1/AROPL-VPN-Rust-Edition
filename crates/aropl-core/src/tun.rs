//! What the phone's VPN interface needs: the range of addresses that stand
//! for names, the interface's own addresses, the addresses a filtering DNS
//! hands out, and the interface configuration for the platform builder.

use std::net::{IpAddr, Ipv4Addr};

/// The addresses that stand for names: 198.18.0.0/15, set aside for
/// benchmarking (RFC 2544), so no real site uses it.
pub const FAKE_PREFIX_LEN: u8 = 15;
pub const FAKE_NETWORK: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 0);
pub const FAKE_NETMASK: Ipv4Addr = Ipv4Addr::new(255, 254, 0, 0);

/// The phone's VPN interface's own addresses: its DNS server is one of them.
pub const VPN_ADDRESS: Ipv4Addr = Ipv4Addr::new(172, 19, 0, 1);
pub const VPN_PREFIX_LEN: u8 = 30;
/// The DNS server apps are given: the tunnel library's `mapdns` answers here.
/// Not VPN_ADDRESS, which the kernel delivers locally instead of to the TUN.
pub const VPN_DNS: Ipv4Addr = Ipv4Addr::new(172, 19, 0, 2);

/// The addresses Iran's filtering DNS gives for blocked names.
const FILTER_NETS: [&str; 2] = ["10.10.34.0/24", "2001:4188:2:600:10:10:34:0/120"];

/// The phone's default MTU.
pub const DEFAULT_MTU: u32 = 1280;
/// The desktop's default MTU.
pub const DEFAULT_MTU_DESKTOP: u32 = 9000;

/// Whether `addr` is in the range of addresses that stand for names.
pub fn is_fake(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => {
            let n = u32::from(v4);
            n & u32::from(FAKE_NETMASK) == u32::from(FAKE_NETWORK)
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_fake(IpAddr::V4(v4)),
            None => false,
        },
    }
}

/// That range as a network and a netmask.
pub fn fake_net() -> (Ipv4Addr, Ipv4Addr) {
    (FAKE_NETWORK, FAKE_NETMASK)
}

/// The `n`-th slice of the fake range, as hev-socks5-tunnel's `mapdns`
/// wants it: each tunnel gets its own eighth of the /15, so two tunnels on
/// the phone cannot hand out the same name an address and read each other's
/// replies. `n` past seven wraps, like the original.
pub fn fake_slice(n: u32) -> (Ipv4Addr, Ipv4Addr) {
    // Parenthesised: Rust shifts after `+`, unlike Go, where the original's
    // `base+n%8<<14` means `base + ((n%8) << 14)`.
    let base = u32::from(FAKE_NETWORK) + ((n % 8) << 14);
    (Ipv4Addr::from(base), Ipv4Addr::new(255, 255, 192, 0))
}

/// A fake address for `index` inside the range: what the interface answers a
/// name with before the real connection is made.
pub fn fake_address(index: u32) -> Option<Ipv4Addr> {
    let span = 1u32 << (32 - FAKE_PREFIX_LEN as u32); // 131072 addresses
    if index >= span - 2 {
        return None;
    }
    let base = u32::from(FAKE_NETWORK) + index;
    Some(Ipv4Addr::from(base))
}

/// Whether `addr` is one of the VPN interface's own.
pub fn is_vpn_address(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => {
            let n = u32::from(v4);
            n & 0xffff_fffc == u32::from(VPN_ADDRESS) & 0xffff_fffc
        }
        IpAddr::V6(_) => false,
    }
}

/// Whether `addr` is a filtering DNS's answer, refused at once through the
/// VPN so the app asks again.
pub fn is_filter_address(addr: IpAddr) -> bool {
    FILTER_NETS.iter().any(|net| {
        let Some((host, bits)) = crate::routing::matcher::parse_cidr(net) else {
            return false;
        };
        match (host, addr) {
            (IpAddr::V4(network), IpAddr::V4(a)) => {
                let mask = u32::MAX << (32 - bits as u32);
                u32::from(a) & mask == u32::from(network) & mask
            }
            (IpAddr::V6(network), IpAddr::V6(a)) => {
                let mask = u128::MAX << (128 - bits as u32);
                u128::from(a) & mask == u128::from(network) & mask
            }
            _ => false,
        }
    })
}

/// Which IP families the tunnel carries: `proxy.ip_version`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpMode {
    /// IPv4 first, IPv6 when IPv4 does not connect.
    Auto,
    /// Both at once.
    Dual,
    Ipv6First,
    Ipv4Only,
    Ipv6Only,
}

impl IpMode {
    pub fn parse(text: &str) -> Result<IpMode, String> {
        match text {
            "" | "auto" => Ok(IpMode::Auto),
            "dual" => Ok(IpMode::Dual),
            "ipv6_first" => Ok(IpMode::Ipv6First),
            "ipv4" => Ok(IpMode::Ipv4Only),
            "ipv6" => Ok(IpMode::Ipv6Only),
            other => Err(format!("unknown IP version mode {other:?}")),
        }
    }

    pub fn carries_v4(self) -> bool {
        !matches!(self, IpMode::Ipv6Only)
    }

    pub fn carries_v6(self) -> bool {
        !matches!(self, IpMode::Ipv4Only)
    }
}

/// The interface the platform builder sets up.
#[derive(Clone, Debug, PartialEq)]
pub struct InterfaceConfig {
    /// The interface's own IPv4 address and prefix length.
    pub address: Ipv4Addr,
    pub prefix_len: u8,
    /// The DNS server handed to apps (the tunnel library's mapdns).
    pub dns: Ipv4Addr,
    pub mtu: u32,
    /// The routes to capture: 0.0.0.0/0 and/or ::/0.
    pub route_v4: bool,
    pub route_v6: bool,
    /// Applications left out of the VPN (Android's per-app routing), by
    /// package name.
    pub excluded_packages: Vec<String>,
    /// True captures only the named packages instead.
    pub only_excluded: bool,
}

/// Build the interface configuration from the settings: `tun.mtu`, the IP
/// version mode, and the app rules.
pub fn interface_config(mtu: u32, mode: IpMode, excluded_packages: &[String]) -> InterfaceConfig {
    let mtu = if mtu == 0 { DEFAULT_MTU } else { mtu };
    InterfaceConfig {
        address: VPN_ADDRESS,
        prefix_len: VPN_PREFIX_LEN,
        dns: VPN_DNS,
        mtu,
        route_v4: mode.carries_v4(),
        route_v6: mode.carries_v6(),
        excluded_packages: excluded_packages.to_vec(),
        only_excluded: false,
    }
}

/// Check a `tun.mtu` value: 0 (automatic) or within the bounds.
pub fn validate_mtu(mtu: u32) -> Result<(), String> {
    if mtu == 0 || (crate::config::MIN_TUN_MTU..=crate::config::MAX_TUN_MTU).contains(&mtu) {
        return Ok(());
    }
    Err(format!(
        "tun.mtu must be 0 or from {} to {}, not {mtu}",
        crate::config::MIN_TUN_MTU,
        crate::config::MAX_TUN_MTU
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_range() {
        assert!(is_fake("198.18.0.1".parse().unwrap()));
        assert!(is_fake("198.19.255.255".parse().unwrap()));
        assert!(!is_fake("198.20.0.0".parse().unwrap()));
        assert!(!is_fake("::1".parse().unwrap()));
        assert_eq!(fake_net(), (FAKE_NETWORK, FAKE_NETMASK));
        assert_eq!(fake_address(0), Some(Ipv4Addr::new(198, 18, 0, 0)));
    }

    #[test]
    fn interface_ranges() {
        assert!(is_vpn_address("172.19.0.1".parse().unwrap()));
        assert!(is_vpn_address("172.19.0.2".parse().unwrap()));
        assert!(!is_vpn_address("172.19.0.4".parse().unwrap()));
    }

    #[test]
    fn filtering_addresses() {
        assert!(is_filter_address("10.10.34.255".parse().unwrap()));
        assert!(!is_filter_address("10.10.35.1".parse().unwrap()));
        assert!(is_filter_address("2001:4188:2:600:10:10:34:1".parse().unwrap()));
    }

    #[test]
    fn ip_modes_pick_routes() {
        assert!(IpMode::parse("ipv4").unwrap().carries_v4());
        assert!(!IpMode::parse("ipv4").unwrap().carries_v6());
        assert!(IpMode::parse("").unwrap().carries_v4());
        assert!(IpMode::parse("").unwrap().carries_v6());
        assert!(IpMode::parse("nonsense").is_err());
        let cfg = interface_config(0, IpMode::Dual, &["com.example".into()]);
        assert_eq!(cfg.mtu, DEFAULT_MTU);
        assert!(cfg.route_v4 && cfg.route_v6);
        assert_eq!(cfg.excluded_packages, vec!["com.example".to_string()]);
    }

    #[test]
    fn fake_slices_are_distinct_and_eighths() {
        // The original adds n%8 << 14 to the base: eight /18s across the /15.
        let (n0, mask0) = fake_slice(0);
        assert_eq!(n0, Ipv4Addr::new(198, 18, 0, 0));
        assert_eq!(mask0, Ipv4Addr::new(255, 255, 192, 0));

        let (n1, _) = fake_slice(1);
        assert_eq!(n1, Ipv4Addr::new(198, 18, 64, 0));

        // Each slice is a /18 inside the /15 the core treats as fake.
        for n in 0..8u32 {
            let (net, mask) = fake_slice(n);
            assert!(is_fake(IpAddr::V4(net)), "slice {n} starts outside the range");
            let n1 = u32::from(net);
            assert_eq!(
                IpAddr::V4(Ipv4Addr::from(n1 + !u32::from(mask))),
                IpAddr::V4(Ipv4Addr::from(n1 | !u32::from(mask)))
            );
            assert!(is_fake(IpAddr::V4(Ipv4Addr::from(n1 | !u32::from(mask)))));
        }

        // Past seven it wraps, as the original's modulo does.
        assert_eq!(fake_slice(8), fake_slice(0));
    }

    #[test]
    fn mtu_bounds() {
        assert!(validate_mtu(0).is_ok());
        assert!(validate_mtu(1280).is_ok());
        assert!(validate_mtu(9000).is_ok());
        assert!(validate_mtu(1279).is_err());
        assert!(validate_mtu(9001).is_err());
    }
}
