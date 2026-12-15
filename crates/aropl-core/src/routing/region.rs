//! The region presets: the country whose sites and networks go directly,
//! like the "region" of v2ray clients.

pub const REGION_IRAN: &str = "ir";
pub const REGION_CHINA: &str = "cn";
pub const REGION_RUSSIA: &str = "ru";
pub const REGION_AFGHANISTAN: &str = "af";
pub const REGION_TURKEY: &str = "tr";
pub const REGION_INDONESIA: &str = "id";
pub const REGION_BRAZIL: &str = "br";
pub const NO_REGION: &str = "";

/// Local and private networks stay off the proxy in every region.
pub const PRIVATE_RULE: &str = "geoip:private";

pub const DEFAULT_GEOSITE_URL: &str =
    "https://raw.githubusercontent.com/Chocolate4U/Iran-v2ray-rules/release/geosite.dat";
pub const DEFAULT_GEOIP_URL: &str =
    "https://raw.githubusercontent.com/Chocolate4U/Iran-v2ray-rules/release/geoip.dat";
const LOYALSOLDIER_GEOSITE_URL: &str =
    "https://github.com/Loyalsoldier/v2ray-rules-dat/releases/latest/download/geosite.dat";
const LOYALSOLDIER_GEOIP_URL: &str =
    "https://github.com/Loyalsoldier/v2ray-rules-dat/releases/latest/download/geoip.dat";

/// bootmortis/iran-hosted-domains' list of sites hosted in Iran, in v2ray's
/// geosite format with the tag `ir`: more names than `geosite:ir`.
pub const IRAN_FILE: &str = "iran.dat";
pub const IRAN_FILE_URL: &str =
    "https://github.com/bootmortis/iran-hosted-domains/releases/latest/download/iran.dat";

/// The valid region codes, no region last.
pub const REGIONS: [&str; 8] = [
    REGION_IRAN,
    REGION_CHINA,
    REGION_RUSSIA,
    REGION_AFGHANISTAN,
    REGION_TURKEY,
    REGION_INDONESIA,
    REGION_BRAZIL,
    NO_REGION,
];

/// The preset direct rules of a region (without the private networks).
fn presets(region: &str) -> Vec<String> {
    let rules: &[&str] = match region {
        REGION_IRAN => &["geosite:ir", "ext:iran.dat:ir", "geoip:ir"],
        REGION_CHINA => &["geosite:cn", "geoip:cn"],
        REGION_RUSSIA => &["geosite:category-ru", "geosite:tld-ru", "geoip:ru"],
        REGION_AFGHANISTAN => &["domain:af", "geoip:af"],
        REGION_TURKEY => &["domain:tr", "geoip:tr"],
        REGION_INDONESIA => &["domain:id", "geoip:id"],
        REGION_BRAZIL => &["domain:br", "geoip:br"],
        _ => &[],
    };
    rules.iter().map(|s| s.to_string()).collect()
}

/// Whether region is a known code.
pub fn validate_region(region: &str) -> Result<(), String> {
    if REGIONS.contains(&region) {
        return Ok(());
    }
    Err(format!(
        "unknown region {region:?} (use one of ir, cn, ru, af, tr, id, br, or \"\" for none)"
    ))
}

/// The preset direct rules of region, private networks included; an unknown
/// region gets only the private networks.
pub fn region_rules(region: &str) -> Vec<String> {
    let mut out = presets(region);
    out.push(PRIVATE_RULE.to_string());
    out
}

/// The usual list set of region: Loyalsoldier's for China, Chocolate4U's
/// otherwise (Iran's rules need its `geosite:ir`).
pub fn region_source(region: &str) -> (&'static str, &'static str) {
    if region == REGION_CHINA {
        (LOYALSOLDIER_GEOSITE_URL, LOYALSOLDIER_GEOIP_URL)
    } else {
        (DEFAULT_GEOSITE_URL, DEFAULT_GEOIP_URL)
    }
}

/// region's preset rules followed by `direct`, without repeating a preset.
pub fn with_region_rules(region: &str, direct: &[String]) -> Vec<String> {
    let mut out = region_rules(region);
    let mut seen: std::collections::HashSet<String> =
        out.iter().map(|r| r.to_lowercase()).collect();
    for r in direct {
        let key = r.trim().to_lowercase();
        if seen.insert(key) {
            out.push(r.clone());
        }
    }
    out
}

/// Replace `from`'s presets in `direct` with `to`'s: the user's own rules
/// stay, after the new presets.
pub fn swap_region_rules(from: &str, to: &str, direct: &[String]) -> Vec<String> {
    let old: std::collections::HashSet<String> =
        region_rules(from).iter().map(|r| r.to_lowercase()).collect();
    let rest: Vec<String> = direct
        .iter()
        .filter(|r| !old.contains(&r.trim().to_lowercase()))
        .cloned()
        .collect();
    with_region_rules(to, &rest)
}

/// Another geosite file that rules name (`ext:FILE.dat:TAG`).
#[derive(Clone, Debug, PartialEq)]
pub struct ExtraFile {
    pub name: &'static str,
    pub url: &'static str,
}

const KNOWN_FILES: [ExtraFile; 1] = [ExtraFile {
    name: IRAN_FILE,
    url: IRAN_FILE_URL,
}];

/// The other geosite files that rules name and the program can download.
pub fn files_for(rules: &[String]) -> Vec<ExtraFile> {
    let mut out = Vec::new();
    for f in KNOWN_FILES.iter() {
        let prefix = format!("ext:{}:", f.name.to_lowercase());
        if rules
            .iter()
            .any(|r| r.trim().to_lowercase().starts_with(&prefix))
        {
            out.push(f.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iran_presets_include_private() {
        let rules = region_rules(REGION_IRAN);
        assert_eq!(rules[0], "geosite:ir");
        assert!(rules.contains(&PRIVATE_RULE.to_string()));
    }

    #[test]
    fn unknown_region_is_rejected() {
        assert!(validate_region("zz").is_err());
        assert!(validate_region(NO_REGION).is_ok());
    }

    #[test]
    fn swap_keeps_user_rules() {
        let direct = with_region_rules(
            REGION_IRAN,
            &["domain:mysite.com".to_string(), "geosite:ir".to_string()],
        );
        assert_eq!(direct.iter().filter(|r| *r == "geosite:ir").count(), 1);
        let swapped = swap_region_rules(REGION_IRAN, REGION_CHINA, &direct);
        assert!(swapped.contains(&"geosite:cn".to_string()));
        assert!(swapped.contains(&"domain:mysite.com".to_string()));
        assert!(!swapped.contains(&"geosite:ir".to_string()));
    }

    #[test]
    fn china_uses_loyalsoldier() {
        assert_eq!(region_source(REGION_CHINA).0, LOYALSOLDIER_GEOSITE_URL);
        assert_eq!(region_source(REGION_IRAN).0, DEFAULT_GEOSITE_URL);
    }

    #[test]
    fn iran_file_is_downloaded_when_named() {
        let rules = region_rules(REGION_IRAN);
        assert_eq!(files_for(&rules).len(), 1);
        assert!(files_for(&["domain:x".to_string()]).is_empty());
    }
}
