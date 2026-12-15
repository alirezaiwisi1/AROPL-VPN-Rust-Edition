//! Mozilla's Remote Settings `vpn-serverlist` collection: the records, the
//! JEXL filter expressions Firefox evaluates before offering a location, and
//! choosing a location.

use serde::{Deserialize, Serialize};

pub const REMOTE_SETTINGS_URL: &str =
    "https://firefox.settings.services.mozilla.com/v1/buckets/main/collections/vpn-serverlist/records";
pub const PRODUCT_DETAILS_URL: &str =
    "https://product-details.mozilla.org/1.0/firefox_versions.json";

/// The reserved country code of the recommended (anycast) location.
pub const RECOMMENDED_COUNTRY_CODE: &str = "REC";
/// The port Firefox assumes when a server record omits it.
pub const DEFAULT_SERVER_PORT: u16 = 443;
/// The version used to evaluate filters when the current one is unknown.
pub const DEFAULT_FIREFOX_VERSION: &str = "160.0a1";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Protocol {
    pub name: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    #[serde(
        rename = "templateString",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub template_string: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Server {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub quarantined: bool,
    #[serde(default)]
    pub protocols: Vec<Protocol>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct City {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub servers: Vec<Server>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Country {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub cities: Vec<City>,
    /// Offered only under preconditions in Firefox; this program offers
    /// every location regardless.
    #[serde(default)]
    pub locked: bool,
    #[serde(default, rename = "filter_expression")]
    pub filter_expression: String,
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    data: Vec<serde_json::Value>,
}

/// Read the Remote Settings envelope into countries, dropping records that
/// carry no code or no cities.
pub fn parse(body: &[u8]) -> Result<Vec<Country>, String> {
    let envelope: Envelope = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(envelope.data.len());
    for value in envelope.data {
        let Ok(country) = serde_json::from_value::<Country>(value) else {
            continue;
        };
        if !country.code.is_empty() && !country.cities.is_empty() {
            out.push(country);
        }
    }
    Ok(out)
}

/// The client properties used to evaluate filter expressions.
#[derive(Clone, Debug, Default)]
pub struct Environment {
    pub firefox_version: String,
    pub country: String,
}

/// A record dropped because its filter expression did not match or could not
/// be evaluated.
#[derive(Clone, Debug, PartialEq)]
pub struct FilteredRecord {
    pub code: String,
    pub expression: String,
    pub reason: String,
}

/// Keep the records whose filter expression matches the client; expressions
/// that cannot be evaluated fail closed.
pub fn filter(countries: Vec<Country>, env: &Environment) -> (Vec<Country>, Vec<FilteredRecord>) {
    let mut kept = Vec::with_capacity(countries.len());
    let mut dropped = Vec::new();
    for country in countries {
        let expr = country.filter_expression.trim().to_string();
        if expr.is_empty() {
            kept.push(country);
            continue;
        }
        match evaluate_filter(&expr, env) {
            Err(e) => dropped.push(FilteredRecord {
                code: country.code.clone(),
                expression: expr,
                reason: e,
            }),
            Ok(false) => dropped.push(FilteredRecord {
                code: country.code.clone(),
                expression: expr,
                reason: "filter does not match this client".into(),
            }),
            Ok(true) => kept.push(country),
        }
    }
    (kept, dropped)
}

/// The JEXL subset the collection uses: conjunctions of `env.version
/// |versionCompare("x") <op> n` and `env.country == "xx"` terms.
pub fn evaluate_filter(expr: &str, env: &Environment) -> Result<bool, String> {
    if expr.contains("||") {
        return Err(format!("unsupported filter expression {expr:?}"));
    }
    for raw in expr.split("&&") {
        let mut term = raw.trim();
        while term.starts_with('(') && term.ends_with(')') {
            term = term[1..term.len() - 1].trim();
        }
        if let Some((reference, op, want)) = parse_version_term(term) {
            let version = if env.firefox_version.trim().is_empty() {
                DEFAULT_FIREFOX_VERSION
            } else {
                env.firefox_version.trim()
            };
            if !compare_int(compare_versions(version, &reference), op, want) {
                return Ok(false);
            }
            continue;
        }
        if let Some((op, wanted)) = parse_country_term(term) {
            let equal = env.country.trim().eq_ignore_ascii_case(&wanted);
            let is_equality = op == "==" || op == "===";
            if is_equality != equal {
                return Ok(false);
            }
            continue;
        }
        return Err(format!("unsupported filter expression term {term:?}"));
    }
    Ok(true)
}

fn strip_quotes(s: &str) -> Option<String> {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        Some(s[1..s.len() - 1].to_string())
    } else {
        None
    }
}

fn parse_version_term(term: &str) -> Option<(String, &'static str, i64)> {
    let rest = term.strip_prefix("env.version")?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('|')?.trim_start();
    let rest = rest.strip_prefix("versionCompare")?.trim_start();
    let rest = rest.strip_prefix('(')?;
    let close = rest.find(')')?;
    let reference = strip_quotes(&rest[..close])?;
    let tail = rest[close + 1..].trim();
    let (op, number) = [">=", "<=", "===", "!==", "==", "!=", "<", ">"]
        .into_iter()
        .find_map(|op| tail.strip_prefix(op).map(|n| (op, n.trim())))?;
    let number: i64 = number.parse().ok()?;
    Some((reference, op, number))
}

fn parse_country_term(term: &str) -> Option<(&'static str, String)> {
    let rest = term.strip_prefix("env.country")?.trim_start();
    let (op, tail) = ["===", "!==", "==", "!="]
        .into_iter()
        .find_map(|op| rest.strip_prefix(op).map(|t| (op, t.trim())))?;
    Some((op, strip_quotes(tail)?))
}

fn compare_int(got: i32, op: &str, want: i64) -> bool {
    let got = got as i64;
    match op {
        "<" => got < want,
        "<=" => got <= want,
        ">" => got > want,
        ">=" => got >= want,
        "==" | "===" => got == want,
        "!=" | "!==" => got != want,
        _ => false,
    }
}

/// Compare two toolkit version strings with the semantics of Mozilla's
/// nsIVersionComparator: -1, 0, or 1. A missing string sorts after any
/// string, so "160.0" is newer than "160.0a1".
pub fn compare_versions(a: &str, b: &str) -> i32 {
    let a_parts: Vec<&str> = a.split('.').collect();
    let b_parts: Vec<&str> = b.split('.').collect();
    let n = a_parts.len().max(b_parts.len());
    for i in 0..n {
        let ap = a_parts.get(i).copied().unwrap_or("");
        let bp = b_parts.get(i).copied().unwrap_or("");
        let c = compare_parts(&parse_version_part(ap), &parse_version_part(bp));
        if c != 0 {
            return c;
        }
    }
    0
}

#[derive(Default)]
struct VersionPart {
    num_a: i64,
    str_b: String,
    has_b: bool,
    num_c: i64,
    extra_d: String,
    has_d: bool,
}

fn parse_version_part(part: &str) -> VersionPart {
    let mut vp = VersionPart::default();
    if part.is_empty() {
        return vp;
    }
    if part == "*" {
        vp.num_a = i32::MAX as i64;
        return vp;
    }
    let (num_a, rest) = leading_int(part);
    vp.num_a = num_a;
    if let Some(rest) = rest.strip_prefix('+') {
        vp.num_a += 1;
        vp.str_b = "pre".to_string();
        vp.has_b = true;
        return vp;
    }
    if rest.is_empty() {
        return vp;
    }
    let idx = rest.find(|c: char| c.is_ascii_digit() || c == '+' || c == '-');
    let Some(idx) = idx else {
        vp.str_b = rest.to_string();
        vp.has_b = true;
        return vp;
    };
    if idx > 0 {
        vp.str_b = rest[..idx].to_string();
        vp.has_b = true;
    }
    let (num_c, extra) = leading_int(&rest[idx..]);
    vp.num_c = num_c;
    if !extra.is_empty() {
        vp.extra_d = extra.to_string();
        vp.has_d = true;
    }
    vp
}

fn leading_int(s: &str) -> (i64, &str) {
    let mut end = 0;
    let bytes = s.as_bytes();
    if end < bytes.len() && (bytes[end] == b'-' || bytes[end] == b'+') {
        end += 1;
    }
    let digits_start = end;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == digits_start {
        return (0, s);
    }
    match s[..end].parse::<i64>() {
        Ok(n) => (n, &s[end..]),
        Err(_) => (0, &s[end..]),
    }
}

fn compare_parts(a: &VersionPart, b: &VersionPart) -> i32 {
    let c = a.num_a.cmp(&b.num_a);
    if c != std::cmp::Ordering::Equal {
        return if c.is_lt() { -1 } else { 1 };
    }
    let c = compare_optional(&a.str_b, a.has_b, &b.str_b, b.has_b);
    if c != 0 {
        return c;
    }
    let c = a.num_c.cmp(&b.num_c);
    if c != std::cmp::Ordering::Equal {
        return if c.is_lt() { -1 } else { 1 };
    }
    compare_optional(&a.extra_d, a.has_d, &b.extra_d, b.has_d)
}

/// An absent string sorts after any present one.
fn compare_optional(a: &str, has_a: bool, b: &str, has_b: bool) -> i32 {
    match (has_a, has_b) {
        (false, false) => 0,
        (false, true) => 1,
        (true, false) => -1,
        _ => match a.cmp(b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Greater => 1,
            std::cmp::Ordering::Equal => 0,
        },
    }
}

/// Every endpoint of a country, as `host:port`, for a ping test.
pub fn endpoints(country: &Country) -> Vec<String> {
    let mut out = Vec::new();
    for city in &country.cities {
        for server in &city.servers {
            if server.quarantined {
                continue;
            }
            let port = if server.port == 0 {
                DEFAULT_SERVER_PORT
            } else {
                server.port
            };
            let host = if server.hostname.is_empty() {
                city.code.clone()
            } else {
                server.hostname.clone()
            };
            if !host.is_empty() {
                out.push(format!("{host}:{port}"));
            }
        }
    }
    out
}

/// How a location is chosen: a country code or name, the recommended
/// location, or the lowest measured latency.
#[derive(Clone, Debug, PartialEq)]
pub enum Preference {
    Recommended,
    Country(String),
    Fastest,
}

impl Preference {
    /// `proxy.country`: empty is the recommended location, "fastest" is the
    /// lowest measured latency, anything else is a code or a name.
    pub fn parse(text: &str) -> Preference {
        let t = text.trim();
        if t.is_empty() {
            Preference::Recommended
        } else if t.eq_ignore_ascii_case("fastest") {
            Preference::Fastest
        } else {
            Preference::Country(t.to_string())
        }
    }
}

/// The country a preference names, if the list has it.
pub fn find_country<'a>(countries: &'a [Country], preference: &Preference) -> Option<&'a Country> {
    match preference {
        Preference::Recommended => countries
            .iter()
            .find(|c| c.code.eq_ignore_ascii_case(RECOMMENDED_COUNTRY_CODE)),
        Preference::Country(wanted) => countries.iter().find(|c| {
            c.code.eq_ignore_ascii_case(wanted) || c.name.eq_ignore_ascii_case(wanted)
        }),
        Preference::Fastest => None,
    }
}

/// The location chosen: a country, a city, and a server `host:port`.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub country: String,
    pub city: String,
    pub endpoint: String,
}

/// Choose a location. `latency` returns the measured latency of an endpoint
/// in milliseconds, for `Preference::Fastest` (and to pick a country's
/// fastest city otherwise); endpoints that do not answer are skipped.
pub fn choose(
    countries: &[Country],
    preference: &Preference,
    latency: Option<&dyn Fn(&str) -> Option<u32>>,
) -> Option<Choice> {
    let candidates: Vec<&Country> = match preference {
        // The recommended (anycast) location races too: it is often the
        // fastest of them all.
        Preference::Fastest => countries.iter().collect(),
        _ => {
            let country = find_country(countries, preference)?;
            vec![country]
        }
    };
    let mut best: Option<(u32, Choice)> = None;
    for country in candidates {
        for endpoint in endpoints(country) {
            let measured = latency.and_then(|f| f(&endpoint));
            let Some(ms) = measured else {
                if preference == &Preference::Fastest {
                    continue;
                }
                // Without a measurement, the first endpoint is as good as any.
                return Some(Choice {
                    country: country.name.clone(),
                    city: country.cities.first().map(|c| c.name.clone()).unwrap_or_default(),
                    endpoint,
                });
            };
            if best.as_ref().map(|(b, _)| ms < *b).unwrap_or(true) {
                let city = country
                    .cities
                    .iter()
                    .find(|c| {
                        c.servers.iter().any(|s| {
                            s.port == 0 && endpoint == format!("{}:{}", s.hostname, DEFAULT_SERVER_PORT)
                                || endpoint == format!("{}:{}", s.hostname, s.port)
                        })
                    })
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
                best = Some((
                    ms,
                    Choice {
                        country: country.name.clone(),
                        city,
                        endpoint,
                    },
                ));
            }
        }
    }
    best.map(|(_, choice)| choice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Country> {
        vec![
            Country {
                name: "Recommended".into(),
                code: "REC".into(),
                cities: vec![City {
                    name: "Anycast".into(),
                    code: "any".into(),
                    servers: vec![Server {
                        hostname: "anycast.example".into(),
                        port: 443,
                        quarantined: false,
                        protocols: vec![],
                    }],
                }],
                locked: false,
                filter_expression: String::new(),
            },
            Country {
                name: "Germany".into(),
                code: "DE".into(),
                cities: vec![City {
                    name: "Berlin".into(),
                    code: "ber".into(),
                    servers: vec![
                        Server {
                            hostname: "ber1.example".into(),
                            port: 443,
                            quarantined: false,
                            protocols: vec![],
                        },
                        Server {
                            hostname: "ber2.example".into(),
                            port: 443,
                            quarantined: true,
                            protocols: vec![],
                        },
                    ],
                }],
                locked: false,
                filter_expression: String::new(),
            },
        ]
    }

    #[test]
    fn versions_compare_like_mozilla() {
        assert_eq!(compare_versions("160.0", "160.0a1"), 1);
        assert_eq!(compare_versions("160.0a1", "160.0"), -1);
        assert_eq!(compare_versions("160.0.1", "160.0"), 1);
        assert_eq!(compare_versions("160.0", "160.0"), 0);
        assert_eq!(compare_versions("1.2.3", "1.2.3"), 0);
    }

    #[test]
    fn evaluates_version_terms() {
        let env = Environment {
            firefox_version: "160.0a1".into(),
            country: "DE".into(),
        };
        assert!(evaluate_filter(
            r#"env.version|versionCompare("150.0") >= 0"#,
            &env
        )
        .unwrap());
        assert!(!evaluate_filter(
            r#"env.version|versionCompare("200.0") >= 0"#,
            &env
        )
        .unwrap());
    }

    #[test]
    fn evaluates_country_terms() {
        let env = Environment {
            firefox_version: "160.0".into(),
            country: "de".into(),
        };
        assert!(evaluate_filter(r#"env.country == "DE""#, &env).unwrap());
        assert!(!evaluate_filter(r#"env.country != "DE""#, &env).unwrap());
    }

    #[test]
    fn unsupported_expressions_fail_closed() {
        let env = Environment::default();
        let (kept, dropped) = filter(
            vec![Country {
                code: "AT".into(),
                filter_expression: r#"env.version|versionCompare("10") > 0 || env.country == "AT""#
                    .into(),
                ..Default::default()
            }],
            &env,
        );
        assert!(kept.is_empty());
        assert_eq!(dropped.len(), 1);
        assert!(dropped[0].reason.contains("unsupported"));
    }

    #[test]
    fn parses_the_envelope_and_skips_junk() {
        let body = br#"{"data":[
            {"name":"Germany","code":"DE","cities":[{"name":"Berlin","code":"ber","servers":[{"hostname":"ber.example","port":443}]}]},
            {"name":"No cities","code":"XX","cities":[]},
            {"junk":true}
        ]}"#;
        let countries = parse(body).unwrap();
        assert_eq!(countries.len(), 1);
        assert_eq!(countries[0].code, "DE");
        assert_eq!(endpoints(&countries[0]), vec!["ber.example:443"]);
    }

    #[test]
    fn chooses_by_code_name_and_distance() {
        let countries = sample();
        let by_name = choose(&countries, &Preference::Country("germany".into()), None).unwrap();
        assert_eq!(by_name.endpoint, "ber1.example:443");
        let rec = choose(&countries, &Preference::Recommended, None).unwrap();
        assert_eq!(rec.endpoint, "anycast.example:443");
        let latency = |endpoint: &str| -> Option<u32> {
            match endpoint {
                "ber1.example:443" => Some(120),
                "anycast.example:443" => Some(40),
                _ => None,
            }
        };
        let fastest = choose(&countries, &Preference::Fastest, Some(&latency)).unwrap();
        assert_eq!(fastest.endpoint, "anycast.example:443");
        assert_eq!(fastest.city, "Anycast");
        assert_eq!(Preference::parse(""), Preference::Recommended);
        assert_eq!(Preference::parse("fastest"), Preference::Fastest);
    }
}
