//! Go-compatible durations: `config.json` writes them as Go duration strings
//! ("15m0s", "240h0m0s") because the file is shared with the Go core, so the
//! format must round-trip byte for byte.

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;
use std::time::Duration as Std;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Duration(pub Std);

impl Duration {
    pub const ZERO: Duration = Duration(Std::ZERO);

    pub fn as_std(self) -> Std {
        self.0
    }

    pub fn from_secs(s: u64) -> Duration {
        Duration(Std::from_secs(s))
    }

    pub fn is_zero(self) -> bool {
        self.0.is_zero()
    }

    /// Seconds as a float, for simple comparisons.
    pub fn secs_f64(self) -> f64 {
        self.0.as_secs_f64()
    }

    /// The Go `time.Duration.String()` format.
    pub fn go_string(self) -> String {
        let d = self.0.as_nanos() as i128;
        if d == 0 {
            return "0s".to_string();
        }
        let (neg, mut u) = if d < 0 { (true, (-d) as u128) } else { (false, d as u128) };
        let mut buf = String::new();
        if neg {
            buf.push('-');
        }
        const NS: u128 = 1;
        const US: u128 = 1_000;
        const MS: u128 = 1_000_000;
        const SEC: u128 = 1_000_000_000;
        const MIN: u128 = 60 * SEC;
        const HOUR: u128 = 60 * MIN;
        if u < SEC {
            // "500ms", "1.5µs", "3ns"
            let (unit, denom) = if u < US {
                ("ns", 1u128)
            } else if u < MS {
                ("µs", US)
            } else {
                ("ms", MS)
            };
            let whole = u / denom;
            let frac = u % denom;
            if frac == 0 {
                return format!("{buf}{whole}{unit}");
            }
            format!("{buf}{whole}.{}{unit}", trim_frac(frac, denom))
        } else {
            let sec = u / SEC;
            let frac = u % SEC;
            u = sec;
            let (hours, minutes, seconds) = (u / 3600, (u % 3600) / 60, u % 60);
            let mut out = buf;
            if hours > 0 {
                out.push_str(&format!("{hours}h"));
                out.push_str(&format!("{minutes}m"));
            } else if minutes > 0 {
                out.push_str(&format!("{minutes}m"));
            }
            if frac == 0 {
                out.push_str(&format!("{seconds}s"));
            } else {
                out.push_str(&format!("{seconds}.{}s", trim_frac(frac, SEC)));
            }
            out
        }
    }

    /// Parse the Go `time.ParseDuration` syntax: a signed sequence of
    /// `<number><unit>` terms, units "ns", "us", "µs", "ms", "s", "m", "h".
    pub fn parse(text: &str) -> Result<Duration, String> {
        let s = text.trim();
        if s.is_empty() {
            return Err("time: invalid duration \"\"".into());
        }
        let (neg, rest) = match s.as_bytes()[0] {
            b'-' => (true, &s[1..]),
            b'+' => (false, &s[1..]),
            _ => (false, s),
        };
        if rest == "0" {
            return Ok(Duration::ZERO);
        }
        let bytes = rest.as_bytes();
        let mut i = 0;
        let mut total_ns: u128 = 0;
        while i < bytes.len() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if start == i {
                return Err(format!("time: invalid duration \"{text}\""));
            }
            let number: f64 = rest[start..i]
                .parse()
                .map_err(|_| format!("time: invalid duration \"{text}\""))?;
            let unit_start = i;
            while i < bytes.len() && !(bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let unit = &rest[unit_start..i];
            let scale: f64 = match unit {
                "ns" => 1.0,
                "us" | "µs" | "μs" => 1_000.0,
                "ms" => 1_000_000.0,
                "s" => 1_000_000_000.0,
                "m" => 60.0 * 1_000_000_000.0,
                "h" => 3600.0 * 1_000_000_000.0,
                "" => return Err(format!("time: missing unit in duration \"{text}\"")),
                _ => return Err(format!("time: unknown unit \"{unit}\" in duration \"{text}\"")),
            };
            total_ns += (number * scale) as u128;
        }
        let ns = if neg { -(total_ns as i128) } else { total_ns as i128 };
        Ok(Duration(Std::from_nanos(ns as u64)))
    }
}

fn trim_frac(frac: u128, denom: u128) -> String {
    let width = match denom {
        1_000 => 3,
        1_000_000 => 6,
        _ => 9,
    };
    let s = format!("{:0width$}", frac, width = width);
    let t = s.trim_end_matches('0').to_string();
    if t.is_empty() {
        "0".to_string()
    } else {
        t
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.go_string())
    }
}

impl Serialize for Duration {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.go_string())
    }
}

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Duration::parse(&text).map_err(de::Error::custom)
    }
}

impl From<Std> for Duration {
    fn from(d: Std) -> Self {
        Duration(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_go() {
        let cases = [
            (Std::ZERO, "0s"),
            (Std::from_millis(500), "500ms"),
            (Std::from_secs(1), "1s"),
            (Std::from_secs(90), "1m30s"),
            (Std::from_secs(15 * 60), "15m0s"),
            (Std::from_secs(3600), "1h0m0s"),
            (Std::from_secs(240 * 3600), "240h0m0s"),
            (Std::from_secs(10 * 24 * 3600), "240h0m0s"),
            (Std::from_millis(1500), "1.5s"),
        ];
        for (d, want) in cases {
            assert_eq!(Duration(d).go_string(), want, "{d:?}");
        }
    }

    #[test]
    fn parses_go_syntax() {
        assert_eq!(Duration::parse("15m").unwrap().as_std(), Std::from_secs(900));
        assert_eq!(Duration::parse("1h30m").unwrap().as_std(), Std::from_secs(5400));
        assert_eq!(Duration::parse("10s").unwrap().as_std(), Std::from_secs(10));
        assert_eq!(Duration::parse("0s").unwrap(), Duration::ZERO);
        assert!(Duration::parse("10").is_err());
        assert!(Duration::parse("5x").is_err());
    }

    #[test]
    fn round_trips() {
        for text in ["0s", "15m0s", "1h0m0s", "240h0m0s", "1m30s", "500ms"] {
            assert_eq!(Duration::parse(text).unwrap().go_string(), text);
        }
    }
}
