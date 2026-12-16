//! Per-destination decisions: through Mozilla's proxy, directly, nowhere,
//! or through WARP alone.

use super::matcher::{DomainSet, IPSet, DOMAIN_FULL, DOMAIN_PLAIN, DOMAIN_REGEX, DOMAIN_SUFFIX};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;

/// Where a connection goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Through Mozilla's proxy (no rule matched).
    Proxy,
    /// Through the local network.
    Direct,
    /// Refused.
    Block,
    /// Through WARP alone while WARP carries the connections; through the
    /// proxy otherwise.
    Warp,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Proxy => "proxy",
            Action::Direct => "direct",
            Action::Block => "block",
            Action::Warp => "warp",
        }
    }
}

pub const GEOSITE_FILE: &str = "geosite.dat";
pub const GEOIP_FILE: &str = "geoip.dat";

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    GeoSite,
    GeoIp,
    /// v2ray's `ext:FILE.dat:TAG`: a tag of another geosite file.
    Ext,
    Domain,
    Full,
    Keyword,
    Regexp,
    Ip,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    kind: Kind,
    /// For Ext: "file.dat:tag"; for Ip: the normalized CIDR.
    value: String,
}

impl Rule {
    fn name(&self) -> String {
        let kind = match self.kind {
            Kind::GeoSite => "geosite",
            Kind::GeoIp => "geoip",
            Kind::Ext => "ext",
            Kind::Domain => "domain",
            Kind::Full => "full",
            Kind::Keyword => "keyword",
            Kind::Regexp => "regexp",
            Kind::Ip => "ip",
        };
        match self.kind {
            Kind::Ip => self.value.clone(),
            _ => format!("{kind}:{}", self.value),
        }
    }
}

/// Read one rule: `geosite:TAG`, `geoip:TAG`, `ext:FILE.dat:TAG`,
/// `domain:NAME`, `full:NAME`, `keyword:TEXT`, `regexp:EXPR`, an IP address
/// or CIDR, or a bare name (as `domain:`).
pub fn parse_rule(text: &str) -> Result<Rule, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("empty rule".into());
    }
    if let Some((kind, value)) = text.split_once(':') {
        match kind.to_lowercase().as_str() {
            "geosite" | "geoip" => {
                if value.is_empty() {
                    return Err(format!("{text:?}: a tag is needed"));
                }
                let k = if kind.eq_ignore_ascii_case("geosite") {
                    Kind::GeoSite
                } else {
                    Kind::GeoIp
                };
                return Ok(Rule {
                    kind: k,
                    value: value.to_lowercase(),
                });
            }
            "ext" => {
                let (file, tag) = value
                    .split_once(':')
                    .ok_or_else(|| format!("{text:?}: ext:FILE.dat:TAG is needed, the file in the routing folder"))?;
                let path = Path::new(file);
                if file.is_empty()
                    || tag.is_empty()
                    || path.file_name().map(|n| n == file).unwrap_or(false) == false
                    || !file.to_lowercase().ends_with(".dat")
                {
                    return Err(format!(
                        "{text:?}: ext:FILE.dat:TAG is needed, the file in the routing folder"
                    ));
                }
                return Ok(Rule {
                    kind: Kind::Ext,
                    value: format!("{}:{}", file, tag.to_lowercase()),
                });
            }
            "domain" | "full" | "keyword" | "regexp" => {
                if value.is_empty() {
                    return Err(format!("{text:?}: a value is needed"));
                }
                let k = match kind.to_lowercase().as_str() {
                    "domain" => Kind::Domain,
                    "full" => Kind::Full,
                    "keyword" => Kind::Keyword,
                    _ => Kind::Regexp,
                };
                let value = if k == Kind::Regexp {
                    value.to_string()
                } else {
                    value.trim_end_matches('.').to_lowercase()
                };
                return Ok(Rule { kind: k, value });
            }
            _ => {}
        }
    }
    if let Some((addr, _bits)) = super::matcher::parse_cidr(text) {
        let normalized = normalize_cidr(text, addr);
        return Ok(Rule {
            kind: Kind::Ip,
            value: normalized,
        });
    }
    if text.contains([' ', '/', ':']) {
        return Err(format!(
            "{text:?} is not a rule (geosite:TAG, geoip:TAG, domain:NAME, full:NAME, keyword:TEXT, regexp:EXPR, an IP, or a CIDR)"
        ));
    }
    Ok(Rule {
        kind: Kind::Domain,
        value: text.trim_end_matches('.').to_lowercase(),
    })
}

/// "10.0.0.1/8" -> "10.0.0.0/8", and a bare address gets /32 or /128.
fn normalize_cidr(text: &str, _addr: IpAddr) -> String {
    match text.split_once('/') {
        Some(_) => {
            let (addr, bits) = super::matcher::parse_cidr(text).expect("checked");
            masked_cidr(addr, bits)
        }
        None => match _addr {
            IpAddr::V4(v4) => format!("{v4}/32"),
            IpAddr::V6(v6) => format!("{v6}/128"),
        },
    }
}

fn masked_cidr(addr: IpAddr, bits: u8) -> String {
    match addr {
        IpAddr::V4(v4) => {
            let mut n = u32::from(v4);
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits as u32) };
            n &= mask;
            format!("{}/{}", std::net::Ipv4Addr::from(n), bits)
        }
        IpAddr::V6(v6) => {
            let mut n = u128::from(v6);
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits as u32) };
            n &= mask;
            format!("{}/{}", std::net::Ipv6Addr::from(n), bits)
        }
    }
}

/// Report the first rule that cannot be read.
pub fn validate(rules: &[String]) -> Result<(), String> {
    for r in rules {
        parse_rule(r)?;
    }
    Ok(())
}

/// One rule list; every set keeps the rule it came from, so a decision can
/// name it.
#[derive(Debug, Default)]
struct Matcher {
    names: Vec<String>,
    sets: Vec<DomainSet>,
    ip_names: Vec<String>,
    ips: Vec<IPSet>,
}

impl Matcher {
    fn match_name(&self, host: &str) -> Option<&str> {
        self.sets
            .iter()
            .position(|s| s.contains(host))
            .map(|i| self.names[i].as_str())
    }

    fn match_addr(&self, addr: IpAddr) -> Option<&str> {
        self.ips
            .iter()
            .position(|s| s.contains(addr))
            .map(|i| self.ip_names[i].as_str())
    }

    fn has_ip_rules(&self) -> bool {
        !self.ips.is_empty()
    }
}

/// What the router is built from.
pub struct RouterConfig<'a> {
    /// Folder of geosite.dat and geoip.dat.
    pub dir: &'a Path,
    pub direct: &'a [String],
    pub block: &'a [String],
    pub warp: &'a [String],
    pub resolve_domains: bool,
}

/// A routing decision and why it was taken.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub action: Action,
    /// The rule that matched, or empty when none did.
    pub rule: String,
    /// The address a name was resolved to, when IP rules applied to it.
    pub resolved: Option<IpAddr>,
}

#[derive(Debug)]
pub struct Router {
    /// The other geosite files that rules name but that are not in the
    /// routing folder yet; their rules are left out.
    pub missing: Vec<String>,
    direct: Matcher,
    block: Matcher,
    warp: Matcher,
    resolve: bool,
    /// What was loaded, for logs and the dashboard.
    pub summary: String,
}

/// Resolve a name for `resolve_domains`.
pub type LookupFn<'a> = &'a dyn Fn(&str) -> Option<Vec<IpAddr>>;

impl Router {
    /// Load the geo lists the rules name and build a router. A rule naming a
    /// tag the file lacks, or a missing file, is an error; another geosite
    /// file (`ext:`) is optional.
    pub fn new(cfg: RouterConfig<'_>) -> Result<Router, String> {
        let lists = [cfg.direct, cfg.block, cfg.warp];
        let mut parsed: [Vec<Rule>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        let mut site_tags: HashSet<String> = HashSet::new();
        let mut ip_tags: HashSet<String> = HashSet::new();
        let mut ext_tags: HashMap<String, HashSet<String>> = HashMap::new();
        for (i, list) in lists.iter().enumerate() {
            for text in list.iter() {
                let rule = parse_rule(text)?;
                match rule.kind {
                    Kind::GeoSite => {
                        site_tags.insert(rule.value.clone());
                    }
                    Kind::GeoIp => {
                        ip_tags.insert(rule.value.clone());
                    }
                    Kind::Ext => {
                        let (file, tag) = rule.value.split_once(':').expect("file:tag");
                        ext_tags
                            .entry(file.to_string())
                            .or_default()
                            .insert(tag.to_string());
                    }
                    _ => {}
                }
                parsed[i].push(rule);
            }
        }
        let sites = if site_tags.is_empty() {
            HashMap::new()
        } else {
            super::geodat::load_geosite(&cfg.dir.join(GEOSITE_FILE), &site_tags)
                .map_err(|e| format!("reading {GEOSITE_FILE}: {e}"))?
        };
        let geoips = if ip_tags.is_empty() {
            HashMap::new()
        } else {
            super::geodat::load_geoip(&cfg.dir.join(GEOIP_FILE), &ip_tags)
                .map_err(|e| format!("reading {GEOIP_FILE}: {e}"))?
        };
        let mut exts: HashMap<String, HashMap<String, DomainSet>> = HashMap::new();
        let mut missing = Vec::new();
        for (file, tags) in &ext_tags {
            let path = cfg.dir.join(file);
            if !path.exists() {
                missing.push(file.clone());
                continue;
            }
            let sets = super::geodat::load_geosite(&path, tags)
                .map_err(|e| format!("reading {file}: {e}"))?;
            exts.insert(file.clone(), sets);
        }
        missing.sort();
        let mut router = Router {
            missing,
            direct: Matcher::default(),
            block: Matcher::default(),
            warp: Matcher::default(),
            resolve: cfg.resolve_domains,
            summary: String::new(),
        };
        let mut summary: Vec<String> = Vec::new();
        for (i, rules) in parsed.iter().enumerate() {
            let mut m = Matcher::default();
            for rule in rules {
                let name = rule.name();
                match rule.kind {
                    Kind::GeoSite => {
                        let set = sites.get(&rule.value).ok_or_else(|| {
                            format!("{GEOSITE_FILE} has no tag {:?}", rule.value)
                        })?;
                        summary.push(format!("{name}={}", set.len()));
                        m.names.push(name);
                        m.sets.push(set.clone());
                    }
                    Kind::Ext => {
                        let (file, tag) = rule.value.split_once(':').expect("file:tag");
                        let Some(sets) = exts.get(file) else { continue };
                        let set = sets
                            .get(tag)
                            .ok_or_else(|| format!("{file} has no tag {tag:?}"))?;
                        summary.push(format!("{name}={}", set.len()));
                        m.names.push(name);
                        m.sets.push(set.clone());
                    }
                    Kind::GeoIp => {
                        let set = geoips
                            .get(&rule.value)
                            .ok_or_else(|| format!("{GEOIP_FILE} has no tag {:?}", rule.value))?;
                        summary.push(format!("{name}={}", set.len()));
                        m.ip_names.push(name);
                        m.ips.push(set.clone());
                    }
                    Kind::Ip => {
                        let mut set = IPSet::new();
                        set.add_prefix(&rule.value)?;
                        set.finish();
                        m.ip_names.push(rule.value.clone());
                        m.ips.push(set);
                    }
                    _ => {
                        let mut set = DomainSet::new();
                        let kind = match rule.kind {
                            Kind::Domain => DOMAIN_SUFFIX,
                            Kind::Full => DOMAIN_FULL,
                            Kind::Keyword => DOMAIN_PLAIN,
                            Kind::Regexp => DOMAIN_REGEX,
                            _ => unreachable!(),
                        };
                        set.add(kind, &rule.value)?;
                        m.names.push(name);
                        m.sets.push(set);
                    }
                }
            }
            match i {
                0 => router.direct = m,
                1 => router.block = m,
                _ => router.warp = m,
            }
        }
        router.summary = summary.join(" ");
        Ok(router)
    }

    /// Where a connection to `host` (a name or an address) goes.
    pub fn decide(&self, host: &str, lookup: Option<LookupFn<'_>>) -> Action {
        self.explain(host, lookup).action
    }

    /// Decide like `decide` and name the rule that matched.
    pub fn explain(&self, host: &str, lookup: Option<LookupFn<'_>>) -> Decision {
        let host = host.trim().trim_matches(['[', ']']).trim_end_matches('.').to_lowercase();
        if let Ok(addr) = host.parse::<IpAddr>() {
            return self.decide_addr(addr);
        }
        if let Some(rule) = self.block.match_name(&host) {
            return Decision {
                action: Action::Block,
                rule: rule.to_string(),
                resolved: None,
            };
        }
        if let Some(rule) = self.direct.match_name(&host) {
            return Decision {
                action: Action::Direct,
                rule: rule.to_string(),
                resolved: None,
            };
        }
        if let Some(rule) = self.warp.match_name(&host) {
            return Decision {
                action: Action::Warp,
                rule: rule.to_string(),
                resolved: None,
            };
        }
        let Some(lookup) = lookup else {
            return Decision {
                action: Action::Proxy,
                rule: String::new(),
                resolved: None,
            };
        };
        if !self.resolve
            || (!self.block.has_ip_rules()
                && !self.direct.has_ip_rules()
                && !self.warp.has_ip_rules())
        {
            return Decision {
                action: Action::Proxy,
                rule: String::new(),
                resolved: None,
            };
        }
        let Some(addrs) = lookup(&host) else {
            return Decision {
                action: Action::Proxy,
                rule: String::new(),
                resolved: None,
            };
        };
        let Some(first) = addrs.first().copied() else {
            return Decision {
                action: Action::Proxy,
                rule: String::new(),
                resolved: None,
            };
        };
        let mut d = self.decide_addr(first);
        d.resolved = Some(first);
        d
    }

    fn decide_addr(&self, addr: IpAddr) -> Decision {
        if let Some(rule) = self.block.match_addr(addr) {
            return Decision {
                action: Action::Block,
                rule: rule.to_string(),
                resolved: None,
            };
        }
        if let Some(rule) = self.direct.match_addr(addr) {
            return Decision {
                action: Action::Direct,
                rule: rule.to_string(),
                resolved: None,
            };
        }
        if let Some(rule) = self.warp.match_addr(addr) {
            return Decision {
                action: Action::Warp,
                rule: rule.to_string(),
                resolved: None,
            };
        }
        Decision {
            action: Action::Proxy,
            rule: String::new(),
            resolved: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::geodat::build;
    use crate::routing::matcher::{DOMAIN_FULL, DOMAIN_PLAIN, DOMAIN_SUFFIX};

    /// The pair of geo files, written once: the tests run in parallel and
    /// share one folder, so writing it per test raced and truncated it.
    fn geo_dir() -> std::path::PathBuf {
        static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        // get_or_init: parallel tests must not write the files while another reads them.
        DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("aropl-router-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(GEOSITE_FILE),
            build::geosite(
                "ir",
                &[
                    (DOMAIN_SUFFIX, "irnic.ir"),
                    (DOMAIN_FULL, "example.ir"),
                    (DOMAIN_PLAIN, "digikala"),
                ],
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join(GEOIP_FILE),
            build::geoip("ir", &[(10, 10, 34, 0, 24), (5, 22, 0, 0, 16)]),
        )
        .unwrap();
        dir
        })
        .clone()
    }

    #[test]
    fn rule_kinds() {
        assert_eq!(parse_rule("geosite:ir").unwrap().value, "ir");
        assert_eq!(parse_rule("GEOSITE:IR").unwrap().value, "ir");
        assert_eq!(parse_rule("Full:Example.COM.").unwrap().kind, Kind::Full);
        assert_eq!(parse_rule("10.0.0.1/8").unwrap().value, "10.0.0.0/8");
        assert_eq!(parse_rule("192.168.1.5").unwrap().value, "192.168.1.5/32");
        assert_eq!(parse_rule("example.com").unwrap().kind, Kind::Domain);
        assert!(parse_rule("ext:iran.dat:ir").is_ok());
        assert!(parse_rule("ext:../x.dat:ir").is_err());
        assert!(parse_rule("has space").is_err());
        assert!(parse_rule("").is_err());
    }

    #[test]
    fn decisions_by_name_and_address() {
        let dir = geo_dir();
        let direct = vec!["geosite:ir".to_string()];
        let block = vec!["domain:blocked.example".to_string()];
        let warp = vec!["domain:t.me".to_string()];
        let router = Router::new(RouterConfig {
            dir: &dir,
            direct: &direct,
            block: &block,
            warp: &warp,
            resolve_domains: false,
        })
        .unwrap();
        assert_eq!(router.decide("www.irnic.ir", None), Action::Direct);
        assert_eq!(router.decide("BLOCKED.example.", None), Action::Block);
        assert_eq!(router.decide("t.me", None), Action::Warp);
        assert_eq!(router.decide("other.example", None), Action::Proxy);
    }

    #[test]
    fn block_wins_over_direct() {
        let dir = geo_dir();
        let direct = vec!["geosite:ir".to_string()];
        let block = vec!["full:example.ir".to_string()];
        let router = Router::new(RouterConfig {
            dir: &dir,
            direct: &direct,
            block: &block,
            warp: &[],
            resolve_domains: false,
        })
        .unwrap();
        let d = router.explain("example.ir", None);
        assert_eq!(d.action, Action::Block);
        assert_eq!(d.rule, "full:example.ir");
    }

    #[test]
    fn ip_rules_apply_to_resolved_names() {
        let dir = geo_dir();
        let direct = vec!["geoip:ir".to_string()];
        let router = Router::new(RouterConfig {
            dir: &dir,
            direct: &direct,
            block: &[],
            warp: &[],
            resolve_domains: true,
        })
        .unwrap();
        let lookup = |host: &str| -> Option<Vec<IpAddr>> {
            match host {
                "inside.example" => Some(vec!["5.22.1.1".parse().unwrap()]),
                "outside.example" => Some(vec!["8.8.8.8".parse().unwrap()]),
                _ => None,
            }
        };
        let d = router.explain("inside.example", Some(&lookup));
        assert_eq!(d.action, Action::Direct);
        assert_eq!(d.resolved, Some("5.22.1.1".parse().unwrap()));
        assert_eq!(
            router.decide("outside.example", Some(&lookup)),
            Action::Proxy
        );
        // Resolving off: names go through the proxy.
        let plain = Router::new(RouterConfig {
            dir: &dir,
            direct: &direct,
            block: &[],
            warp: &[],
            resolve_domains: false,
        })
        .unwrap();
        assert_eq!(plain.decide("inside.example", Some(&lookup)), Action::Proxy);
    }

    #[test]
    fn missing_tag_is_an_error() {
        let dir = geo_dir();
        let direct = vec!["geosite:nosuchtag".to_string()];
        let err = Router::new(RouterConfig {
            dir: &dir,
            direct: &direct,
            block: &[],
            warp: &[],
            resolve_domains: false,
        })
        .unwrap_err();
        assert!(err.contains("has no tag"), "{err}");
    }

    #[test]
    fn missing_ext_file_is_named_not_fatal() {
        let dir = geo_dir();
        let direct = vec!["ext:iran.dat:ir".to_string()];
        let router = Router::new(RouterConfig {
            dir: &dir,
            direct: &direct,
            block: &[],
            warp: &[],
            resolve_domains: false,
        })
        .unwrap();
        assert_eq!(router.missing, vec!["iran.dat".to_string()]);
        assert_eq!(router.decide("anything.example", None), Action::Proxy);
    }
}
