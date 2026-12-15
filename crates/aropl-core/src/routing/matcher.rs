//! Name and address sets: membership tests that stay fast on lists with
//! tens of thousands of entries (the geo lists).

use std::net::IpAddr;

/// Matching kinds, as v2ray's geosite files number them.
pub const DOMAIN_PLAIN: u8 = 0; // keyword: appears anywhere in the name
pub const DOMAIN_REGEX: u8 = 1;
pub const DOMAIN_SUFFIX: u8 = 2; // the name or any name under it
pub const DOMAIN_FULL: u8 = 3;

/// Matches host names. Full and suffix names are hash lookups (one per
/// label), so the size of the list does not slow matching; keywords and
/// regular expressions, rare in practice, are checked in turn.
#[derive(Clone, Debug, Default)]
pub struct DomainSet {
    full: std::collections::HashSet<String>,
    suffix: std::collections::HashSet<String>,
    keywords: Vec<String>,
    regexps: Vec<regex::Regex>,
}

impl DomainSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, kind: u8, value: &str) -> Result<(), String> {
        let value = value.trim().trim_end_matches('.').to_lowercase();
        if value.is_empty() {
            return Ok(());
        }
        match kind {
            DOMAIN_FULL => {
                self.full.insert(value);
            }
            DOMAIN_SUFFIX => {
                self.suffix.insert(value);
            }
            DOMAIN_PLAIN => self.keywords.push(value),
            DOMAIN_REGEX => {
                let re = regex::Regex::new(&value)
                    .map_err(|e| format!("regexp {value:?}: {e}"))?;
                self.regexps.push(re);
            }
            other => return Err(format!("unknown domain type {other}")),
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.full.len() + self.suffix.len() + self.keywords.len() + self.regexps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `host` must be lower case and without a trailing dot.
    pub fn contains(&self, host: &str) -> bool {
        if self.full.contains(host) {
            return true;
        }
        let mut name = host;
        loop {
            if self.suffix.contains(name) {
                return true;
            }
            match name.find('.') {
                Some(dot) => name = &name[dot + 1..],
                None => break,
            }
        }
        if self.keywords.iter().any(|k| host.contains(k.as_str())) {
            return true;
        }
        self.regexps.iter().any(|re| re.is_match(host))
    }
}

/// Matches addresses against sorted, merged ranges with a binary search.
#[derive(Clone, Debug, Default)]
pub struct IPSet {
    v4: Vec<([u8; 16], [u8; 16])>,
    v6: Vec<([u8; 16], [u8; 16])>,
}

impl IPSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a prefix given as "a.b.c.d/len" or an address alone.
    pub fn add_prefix(&mut self, prefix: &str) -> Result<(), String> {
        let (addr, bits) = parse_cidr(prefix).ok_or_else(|| format!("{prefix:?} is not a CIDR"))?;
        let range = prefix_range(addr, bits);
        if addr.is_ipv4() {
            self.v4.push(range);
        } else {
            self.v6.push(range);
        }
        Ok(())
    }

    /// Add an address alone, as a single-address range.
    pub fn add_addr(&mut self, addr: IpAddr) {
        let bits = if addr.is_ipv4() { 32 } else { 128 };
        let range = prefix_range(addr, bits);
        if addr.is_ipv4() {
            self.v4.push(range);
        } else {
            self.v6.push(range);
        }
    }

    /// Turn the added prefixes into merged, sorted ranges.
    pub fn finish(&mut self) {
        // v4 addresses sit in the first four bytes, so a "next address" for
        // them stays inside those four.
        self.v4 = merge_ranges(std::mem::take(&mut self.v4), 4);
        self.v6 = merge_ranges(std::mem::take(&mut self.v6), 16);
    }

    /// The number of merged ranges.
    pub fn len(&self) -> usize {
        self.v4.len() + self.v6.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains(&self, addr: IpAddr) -> bool {
        let (a, ranges) = match addr {
            IpAddr::V4(v4) => (v4_as_16(v4), &self.v4),
            IpAddr::V6(v6) => (v6.octets(), &self.v6),
        };
        let i = ranges.partition_point(|(_, hi)| *hi < a);
        i < ranges.len() && ranges[i].0 <= a
    }
}

fn v4_as_16(addr: std::net::Ipv4Addr) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&addr.octets());
    out
}

pub fn parse_cidr(text: &str) -> Option<(IpAddr, u8)> {
    match text.split_once('/') {
        Some((host, bits)) => {
            let addr: IpAddr = host.trim().parse().ok()?;
            let bits: u8 = bits.trim().parse().ok()?;
            if bits > (if addr.is_ipv4() { 32 } else { 128 }) {
                return None;
            }
            Some((addr, bits))
        }
        None => {
            let addr: IpAddr = text.trim().parse().ok()?;
            Some((addr, if addr.is_ipv4() { 32 } else { 128 }))
        }
    }
}

fn prefix_range(addr: IpAddr, bits: u8) -> ([u8; 16], [u8; 16]) {
    let mut lo = match addr {
        IpAddr::V4(v4) => v4_as_16(v4),
        IpAddr::V6(v6) => v6.octets(),
    };
    // Mask: a v4 prefix is stored in the first 4 bytes only.
    let limit: usize = if addr.is_ipv4() { 32 } else { 128 };
    for i in 0..limit as usize {
        if i >= bits as usize {
            lo[i / 8] &= !(1 << (7 - (i % 8)));
        }
    }
    let mut hi = lo;
    for i in bits as usize..limit as usize {
        hi[i / 8] |= 1 << (7 - (i % 8));
    }
    (lo, hi)
}

fn merge_ranges(
    mut ranges: Vec<([u8; 16], [u8; 16])>,
    width: usize,
) -> Vec<([u8; 16], [u8; 16])> {
    ranges.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out: Vec<([u8; 16], [u8; 16])> = Vec::with_capacity(ranges.len());
    for (lo, hi) in ranges {
        if let Some(last) = out.last_mut() {
            if lo <= next_addr(last.1, width) {
                if hi > last.1 {
                    last.1 = hi;
                }
                continue;
            }
        }
        out.push((lo, hi));
    }
    out
}

/// a+1 inside `width` bytes, or a itself when it is the last address.
fn next_addr(mut a: [u8; 16], width: usize) -> [u8; 16] {
    for i in (0..width).rev() {
        a[i] = a[i].wrapping_add(1);
        if a[i] != 0 {
            return a;
        }
    }
    [0xff; 16]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_kinds() {
        let mut set = DomainSet::new();
        set.add(DOMAIN_SUFFIX, "example.com").unwrap();
        set.add(DOMAIN_FULL, "exact.org").unwrap();
        set.add(DOMAIN_PLAIN, "telegra").unwrap();
        assert!(set.contains("example.com"));
        assert!(set.contains("cdn.example.com"));
        assert!(!set.contains("notexample.com"));
        assert!(set.contains("exact.org"));
        assert!(!set.contains("sub.exact.org"));
        assert!(set.contains("telegra.ph"));
        assert_eq!(set.len(), 3);
    }

    #[test]
    fn regex_domains() {
        let mut set = DomainSet::new();
        set.add(DOMAIN_REGEX, r"^ads\..*\.net$").unwrap();
        assert!(set.contains("ads.foo.net"));
        assert!(!set.contains("foo.net"));
    }

    #[test]
    fn prefixes_merge_and_match() {
        let mut set = IPSet::new();
        set.add_prefix("10.0.0.0/8").unwrap();
        set.add_prefix("10.1.0.0/16").unwrap();
        set.add_prefix("192.168.0.0/16").unwrap();
        set.finish();
        assert_eq!(set.len(), 2, "the overlapping prefix merges");
        assert!(set.contains("10.1.2.3".parse().unwrap()));
        assert!(set.contains("192.168.1.1".parse().unwrap()));
        assert!(!set.contains("11.0.0.1".parse().unwrap()));
    }

    #[test]
    fn addresses_boundaries() {
        let mut set = IPSet::new();
        set.add_prefix("198.18.0.0/15").unwrap();
        set.add_prefix("2001:db8::/32").unwrap();
        set.finish();
        assert!(set.contains("198.18.0.1".parse().unwrap()));
        assert!(set.contains("198.19.255.255".parse().unwrap()));
        assert!(!set.contains("198.20.0.0".parse().unwrap()));
        assert!(set.contains("2001:db8::1".parse().unwrap()));
        assert!(!set.contains("2001:db9::1".parse().unwrap()));
    }

    #[test]
    fn adjacent_ranges_merge() {
        let mut set = IPSet::new();
        set.add_prefix("10.0.0.0/24").unwrap();
        set.add_prefix("10.0.1.0/24").unwrap();
        set.finish();
        assert_eq!(set.len(), 1);
    }
}
