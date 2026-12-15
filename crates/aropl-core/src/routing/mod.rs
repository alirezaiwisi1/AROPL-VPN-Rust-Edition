//! Routing: whether a connection goes through Mozilla's proxy, directly
//! through the local network, or nowhere.

pub mod geodat;
pub mod matcher;
pub mod region;
pub mod router;

pub use matcher::{DomainSet, IPSet};
pub use region::{
    files_for, region_rules, region_source, swap_region_rules, validate_region, with_region_rules,
    ExtraFile, DEFAULT_GEOIP_URL, DEFAULT_GEOSITE_URL, IRAN_FILE, IRAN_FILE_URL, NO_REGION, REGIONS,
    REGION_AFGHANISTAN, REGION_BRAZIL, REGION_CHINA, REGION_INDONESIA, REGION_IRAN, REGION_RUSSIA,
    REGION_TURKEY,
};
pub use router::{parse_rule, validate, Action, Decision, Router, RouterConfig, GEOSITE_FILE, GEOIP_FILE};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::geodat::build;

    /// The whole pipeline on one synthetic geo pair: rules in, decisions out.
    #[test]
    fn end_to_end_decisions() {
        let dir = std::env::temp_dir().join(format!("aropl-rt-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(GEOSITE_FILE),
            build::geosite("ir", &[(matcher::DOMAIN_SUFFIX, "irnic.ir")]),
        )
        .unwrap();
        std::fs::write(
            dir.join(GEOIP_FILE),
            build::geoip("ir", &[(5, 22, 0, 0, 16)]),
        )
        .unwrap();
        let direct = vec!["geosite:ir".to_string(), "geoip:ir".to_string()];
        let router = Router::new(RouterConfig {
            dir: &dir,
            direct: &direct,
            block: &[],
            warp: &[],
            resolve_domains: false,
        })
        .unwrap();
        assert_eq!(router.decide("shop.irnic.ir", None), Action::Direct);
        assert_eq!(router.decide("5.22.9.9", None), Action::Direct);
        assert_eq!(router.decide("example.com", None), Action::Proxy);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
