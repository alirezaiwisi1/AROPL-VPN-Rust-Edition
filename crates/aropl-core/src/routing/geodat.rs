//! The geo files are v2ray's protobuf lists:
//!
//! ```text
//! GeoSiteList { repeated GeoSite entry = 1; }
//! GeoSite     { string country_code = 1; repeated Domain domain = 2; }
//! Domain      { Type type = 1; string value = 2; }
//! GeoIPList   { repeated GeoIP entry = 1; }
//! GeoIP       { string country_code = 1; repeated CIDR cidr = 2; bool reverse_match = 3; }
//! CIDR        { bytes ip = 1; uint32 prefix = 2; }
//! ```
//!
//! Only the wire format is needed, so it is read without a protobuf
//! library, and only the wanted tags are decoded, which keeps loading a
//! large file fast.

use super::matcher::{DomainSet, IPSet, DOMAIN_PLAIN};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

const ERR_TRUNCATED: &str = "truncated protobuf data";

struct Wire<'a> {
    b: &'a [u8],
}

impl<'a> Wire<'a> {
    fn new(b: &'a [u8]) -> Self {
        Wire { b }
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut v: u64 = 0;
        for shift in (0..64).step_by(7) {
            let c = *self.b.first().ok_or_else(|| ERR_TRUNCATED.to_string())?;
            self.b = &self.b[1..];
            v |= ((c & 0x7f) as u64) << shift;
            if c < 0x80 {
                return Ok(v);
            }
        }
        Err("varint overflow".into())
    }

    /// The next field number, its wire type, and (for length-delimited
    /// fields) its bytes; varint values come back in `n`.
    fn next(&mut self) -> Result<(u32, u8, &'a [u8], u64), String> {
        let key = self.varint()?;
        let field = (key >> 3) as u32;
        let typ = (key & 7) as u8;
        let (data, n) = match typ {
            0 => (&[][..], self.varint()?),
            1 => {
                if self.b.len() < 8 {
                    return Err(ERR_TRUNCATED.into());
                }
                self.b = &self.b[8..];
                (&[][..], 0)
            }
            2 => {
                let size = self.varint()? as usize;
                if self.b.len() < size {
                    return Err(ERR_TRUNCATED.into());
                }
                let (data, rest) = self.b.split_at(size);
                self.b = rest;
                (data, 0)
            }
            5 => {
                if self.b.len() < 4 {
                    return Err(ERR_TRUNCATED.into());
                }
                self.b = &self.b[4..];
                (&[][..], 0)
            }
            other => return Err(format!("unsupported protobuf wire type {other}")),
        };
        Ok((field, typ, data, n))
    }
}

/// Calls `f` with the tag and body of every entry of a GeoSiteList or
/// GeoIPList whose tag (lower case) is wanted.
fn entries(
    data: &[u8],
    want: impl Fn(&str) -> bool,
    mut f: impl FnMut(&str, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut list = Wire::new(data);
    while !list.b.is_empty() {
        let (field, typ, entry, _) = list.next()?;
        if field != 1 || typ != 2 {
            continue;
        }
        // The tag is the first field in practice: read it without decoding
        // the rest of an unwanted entry.
        let mut e = Wire::new(entry);
        let mut tag = String::new();
        while !e.b.is_empty() {
            let (f2, t2, value, _) = e.next()?;
            if f2 == 1 && t2 == 2 {
                tag = String::from_utf8_lossy(value).to_lowercase();
                break;
            }
        }
        if want(&tag) {
            f(&tag, entry).map_err(|err| format!("{tag}: {err}"))?;
        }
    }
    Ok(())
}

/// Every tag of a geo file, for messages and dumps.
pub fn tags(path: &Path) -> Result<Vec<String>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    entries(&data, |_| true, |tag, _| {
        out.push(tag.to_string());
        Ok(())
    })?;
    Ok(out)
}

/// The domains of the wanted tags of a geosite file, by tag.
pub fn load_geosite(
    path: &Path,
    wanted: &std::collections::HashSet<String>,
) -> Result<HashMap<String, DomainSet>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut sets: HashMap<String, DomainSet> = HashMap::new();
    entries(&data, |tag| wanted.contains(tag), |tag, body| {
        let set = sets.entry(tag.to_string()).or_default();
        let mut e = Wire::new(body);
        while !e.b.is_empty() {
            let (field, typ, domain, _) = e.next()?;
            if field != 2 || typ != 2 {
                continue;
            }
            let (kind, value) = read_domain(domain)?;
            set.add(kind, &value)?;
        }
        Ok(())
    })?;
    Ok(sets)
}

fn read_domain(data: &[u8]) -> Result<(u8, String), String> {
    let mut d = Wire::new(data);
    let mut kind = DOMAIN_PLAIN;
    let mut value = String::new();
    while !d.b.is_empty() {
        let (field, typ, bytes, n) = d.next()?;
        match (field, typ) {
            (1, 0) => kind = n as u8,
            (2, 2) => value = String::from_utf8_lossy(bytes).to_string(),
            _ => {}
        }
    }
    Ok((kind, value))
}

/// The networks of the wanted tags of a geoip file, by tag.
pub fn load_geoip(
    path: &Path,
    wanted: &std::collections::HashSet<String>,
) -> Result<HashMap<String, IPSet>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut sets: HashMap<String, IPSet> = HashMap::new();
    entries(&data, |tag| wanted.contains(tag), |tag, body| {
        let set = sets.entry(tag.to_string()).or_default();
        let mut e = Wire::new(body);
        while !e.b.is_empty() {
            let (field, typ, cidr, n) = e.next()?;
            match (field, typ) {
                (2, 2) => {
                    let (addr, bits) = read_cidr(cidr)?;
                    set.add_prefix(&format!("{addr}/{bits}"))?;
                }
                (3, 0) if n != 0 => return Err("reverse_match lists are not supported".into()),
                _ => {}
            }
        }
        Ok(())
    })?;
    for set in sets.values_mut() {
        set.finish();
    }
    Ok(sets)
}

fn read_cidr(data: &[u8]) -> Result<(IpAddr, u8), String> {
    let mut ip: &[u8] = &[];
    let mut bits: u64 = 0;
    let mut c = Wire::new(data);
    while !c.b.is_empty() {
        let (field, typ, value, n) = c.next()?;
        match (field, typ) {
            (1, 2) => ip = value,
            (2, 0) => bits = n,
            _ => {}
        }
    }
    let (addr, bits) = match ip.len() {
        4 => (
            IpAddr::V4(Ipv4Addr::new(ip[0], ip[1], ip[2], ip[3])),
            bits,
        ),
        16 => {
            let mut o = [0u8; 16];
            o.copy_from_slice(ip);
            let v6 = Ipv6Addr::from(o);
            match v6.to_ipv4_mapped() {
                Some(v4) if bits >= 96 => (IpAddr::V4(v4), bits - 96),
                _ => (IpAddr::V6(v6), bits),
            }
        }
        _ => return Err(format!("invalid CIDR {ip:?}/{bits}")),
    };
    let max = if addr.is_ipv4() { 32 } else { 128 };
    if bits > max {
        return Err(format!("invalid CIDR {ip:?}/{bits}"));
    }
    Ok((addr, bits as u8))
}

/// Build the protobuf bytes of a small geosite or geoip file, for tests and
/// for the geo-list updater's self-check.
#[doc(hidden)]
pub mod build {
    pub fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    pub fn field_bytes(field: u32, data: &[u8], out: &mut Vec<u8>) {
        varint(((field as u64) << 3) | 2, out);
        varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    pub fn field_varint(field: u32, value: u64, out: &mut Vec<u8>) {
        varint((field as u64) << 3, out);
        varint(value, out);
    }

    pub fn geosite(tag: &str, domains: &[(u8, &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        field_bytes(1, tag.as_bytes(), &mut body);
        for (kind, value) in domains {
            let mut d = Vec::new();
            field_varint(1, *kind as u64, &mut d);
            field_bytes(2, value.as_bytes(), &mut d);
            field_bytes(2, &d, &mut body);
        }
        let mut list = Vec::new();
        field_bytes(1, &body, &mut list);
        list
    }

    pub fn geoip(tag: &str, cidrs: &[(u8, u8, u8, u8, u64)]) -> Vec<u8> {
        let mut body = Vec::new();
        field_bytes(1, tag.as_bytes(), &mut body);
        for (a, b, c, d, bits) in cidrs {
            let mut cidr = Vec::new();
            field_bytes(1, &[*a, *b, *c, *d], &mut cidr);
            field_varint(2, *bits, &mut cidr);
            field_bytes(2, &cidr, &mut body);
        }
        let mut list = Vec::new();
        field_bytes(1, &body, &mut list);
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::matcher::{DOMAIN_FULL, DOMAIN_SUFFIX};
    use std::collections::HashSet;
    use std::io::Write;

    fn temp(name: &str, data: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aropl-geo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(data).unwrap();
        path
    }

    #[test]
    fn reads_geosite_domains() {
        let data = build::geosite(
            "ir",
            &[
                (DOMAIN_SUFFIX, "irnic.ir"),
                (DOMAIN_FULL, "example.ir"),
                (DOMAIN_PLAIN, "digikala"),
            ],
        );
        let path = temp("geosite.dat", &data);
        let wanted: HashSet<String> = ["ir".to_string()].into_iter().collect();
        let sets = load_geosite(&path, &wanted).unwrap();
        let ir = sets.get("ir").expect("tag ir");
        assert_eq!(ir.len(), 3);
        assert!(ir.contains("www.irnic.ir"));
        assert!(ir.contains("example.ir"));
        assert!(ir.contains("digikala.com"));
    }

    #[test]
    fn reads_geoip_prefixes() {
        let data = build::geoip("ir", &[(10, 10, 34, 0, 24), (5, 22, 0, 0, 16)]);
        let path = temp("geoip.dat", &data);
        let wanted: HashSet<String> = ["ir".to_string()].into_iter().collect();
        let sets = load_geoip(&path, &wanted).unwrap();
        let ir = sets.get("ir").expect("tag ir");
        assert_eq!(ir.len(), 2);
        assert!(ir.contains("10.10.34.7".parse().unwrap()));
        assert!(ir.contains("5.22.1.1".parse().unwrap()));
        assert!(!ir.contains("5.23.0.1".parse().unwrap()));
    }

    #[test]
    fn lists_tags() {
        let data = build::geosite("ir", &[(DOMAIN_FULL, "a.ir")]);
        let path = temp("tags.dat", &data);
        assert_eq!(tags(&path).unwrap(), vec!["ir".to_string()]);
    }

    #[test]
    fn truncated_input_errors() {
        let path = temp("bad.dat", &[0x0a, 0x7f, 0x01]);
        let wanted: HashSet<String> = ["ir".to_string()].into_iter().collect();
        assert!(load_geosite(&path, &wanted).is_err());
    }
}
