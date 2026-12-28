//! Go `time.Time` / `time.Duration` helpers over protobuf `Timestamp` /
//! `Duration`, and the SDK's sortable time encoding (`sdk.FormatTimeBytes`,
//! also the `collections`/`sdk.TimeKey` key codec).
//!
//! Instants are handled as `i128` nanoseconds since the Unix epoch, which
//! covers Go's whole `time.Time` range without overflow.

use std::fmt::Write as _;

use protobuf_wkt::{Duration, Timestamp};

use cosmos_sdk_types::time as utc;
pub use cosmos_sdk_types::time::{
    GO_ZERO_UNIX_SECONDS, SORTABLE_TIME_FORMAT, SORTABLE_TIME_LEN, parse_rfc3339_nano,
};

const NANOS_PER_SEC: i128 = 1_000_000_000;

/// Nanoseconds since the Unix epoch.
#[must_use]
pub fn to_nanos(ts: &Timestamp) -> i128 {
    utc::unix_nanos(ts.seconds, ts.nanos)
}

/// Inverse of [`to_nanos`] (normalized: `0 <= nanos < 1e9`).
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "callers pass nanos built from i64 seconds, so seconds fit i64; nanos is below 1e9"
)]
pub fn from_nanos(n: i128) -> Timestamp {
    Timestamp {
        seconds: n.div_euclid(NANOS_PER_SEC) as i64,
        nanos: n.rem_euclid(NANOS_PER_SEC) as i32,
    }
}

/// Duration in nanoseconds (Go `time.Duration` is `int64` nanoseconds; a
/// gogoproto `stdduration` is decoded into it with overflow checking).
#[must_use]
pub fn duration_nanos(d: &Duration) -> i128 {
    utc::unix_nanos(d.seconds, d.nanos)
}

/// Go `Duration` from nanoseconds.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the input is i64 nanos, so seconds fit i64 and the remainder is below 1e9"
)]
pub fn duration_from_nanos(n: i64) -> Duration {
    let n = i128::from(n);
    // Go's Duration proto encoding keeps seconds and nanos with the same sign.
    Duration {
        seconds: (n / NANOS_PER_SEC) as i64,
        nanos: (n % NANOS_PER_SEC) as i32,
    }
}

/// Go `t.Add(d)`.
#[must_use]
pub fn add(ts: &Timestamp, d_nanos: i128) -> Timestamp {
    from_nanos(to_nanos(ts) + d_nanos)
}

/// Go `a.Sub(b)` in nanoseconds: saturates to the `time.Duration` range.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the value is clamped to the i64 range before the cast"
)]
pub fn sub(a: &Timestamp, b: &Timestamp) -> i64 {
    (to_nanos(a) - to_nanos(b)).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// Go `t.IsZero()` (`0001-01-01T00:00:00Z`).
#[must_use]
pub fn is_zero(ts: &Timestamp) -> bool {
    ts.seconds == GO_ZERO_UNIX_SECONDS && ts.nanos == 0
}

/// Go's zero `time.Time` as a protobuf timestamp (what gogoproto `stdtime`
/// decodes an absent non-nullable timestamp field into).
#[must_use]
pub fn go_zero() -> Timestamp {
    Timestamp {
        seconds: GO_ZERO_UNIX_SECONDS,
        nanos: 0,
    }
}

/// Broken-down UTC time (year, month, day, hour, minute, second, nanos).
#[must_use]
pub fn to_civil(ts: &Timestamp) -> (i64, u32, u32, u32, u32, u32, u32) {
    utc::to_civil(ts.seconds, ts.nanos)
}

/// Format the sortable SDK timestamp for store keys.
#[must_use]
pub fn format_time_bytes(ts: &Timestamp) -> Vec<u8> {
    utc::sortable(ts.seconds, ts.nanos).into_bytes()
}

/// Format UTC events with Go's RFC 3339 nanoseconds and trimmed zeros.
#[must_use]
pub fn format_rfc3339_nano(ts: &Timestamp) -> String {
    utc::format_rfc3339_nano(ts.seconds, ts.nanos)
}

/// Go's string representation for a UTC time.
#[must_use]
pub fn go_time_string(ts: &Timestamp) -> String {
    utc::go_time_string(ts.seconds, ts.nanos)
}

/// Go `time.Duration(n).String()` (`72h3m0.5s`, `1.5ms`, `0s`); `n` is
/// clamped to the `int64` range.
#[must_use]
pub fn go_duration_string(n: i128) -> String {
    let dur = i64::try_from(n).unwrap_or(if n < 0 { i64::MIN } else { i64::MAX });
    let mut rem = dur.unsigned_abs();
    let mut out = String::new();
    if rem < 1_000_000_000 {
        if rem == 0 {
            return "0s".to_owned();
        }
        let (prec, unit) = if rem < 1_000 {
            (0, "ns")
        } else if rem < 1_000_000 {
            (3, "\u{b5}s")
        } else {
            (6, "ms")
        };
        let (frac, rest) = fmt_frac(rem, prec);
        let _ = write!(out, "{rest}{frac}{unit}");
    } else {
        let (frac, secs) = fmt_frac(rem, 9);
        rem = secs;
        let sec = format!("{}{frac}s", rem % 60);
        rem /= 60;
        if rem > 0 {
            let m = format!("{}m", rem % 60);
            rem /= 60;
            if rem > 0 {
                let _ = write!(out, "{rem}h");
            }
            out.push_str(&m);
        }
        out.push_str(&sec);
    }
    if dur < 0 {
        out.insert(0, '-');
    }
    out
}

/// Go `fmtFrac`: the fractional digits of `v / 10^prec` without trailing
/// zeros (with a leading '.' when non-empty) and the integer part.
fn fmt_frac(mut v: u64, prec: u32) -> (String, u64) {
    let mut digits = Vec::new();
    let mut print = false;
    for _ in 0..prec {
        let digit = v % 10;
        print = print || digit != 0;
        if print {
            digits.push(char::from(b'0' + u8::try_from(digit).unwrap_or(0)));
        }
        v /= 10;
    }
    let mut s = String::new();
    if print {
        s.push('.');
        s.extend(digits.iter().rev());
    }
    (s, v)
}

/// Parse a four-digit-year SDK timestamp from a store key.
#[must_use]
pub fn parse_time_bytes(bytes: &[u8]) -> Option<Timestamp> {
    utc::parse_time_bytes(bytes).map(|(seconds, nanos)| Timestamp { seconds, nanos })
}

/// Go `t.Add(d)` for a protobuf duration.
#[must_use]
pub fn add_duration(ts: &Timestamp, d: &Duration) -> Timestamp {
    add(ts, duration_nanos(d))
}

/// Orders two instants.
#[must_use]
pub fn cmp(a: &Timestamp, b: &Timestamp) -> std::cmp::Ordering {
    to_nanos(a).cmp(&to_nanos(b))
}

/// Go `a.Before(b)`.
#[must_use]
pub fn before(a: &Timestamp, b: &Timestamp) -> bool {
    to_nanos(a) < to_nanos(b)
}

/// Go `a.After(b)`.
#[must_use]
pub fn after(a: &Timestamp, b: &Timestamp) -> bool {
    to_nanos(a) > to_nanos(b)
}

/// Go `time.Unix(0, 0).UTC()`.
#[must_use]
pub fn unix_epoch() -> Timestamp {
    Timestamp::default()
}

/// Go `t.UTC().Format(time.RFC3339)` (no fractional seconds).
#[must_use]
pub fn format_rfc3339(ts: &Timestamp) -> String {
    utc::format_rfc3339(ts.seconds, ts.nanos)
}

/// Go's `time.quote`.
fn time_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        if (c as u32) >= 0x80 || c < ' ' {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                let _ = core::fmt::Write::write_fmt(&mut out, format_args!("\\x{b:02x}"));
            }
        } else {
            if c == '"' || c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out.push('"');
    out
}

/// Go's `time.ParseDuration` (nanoseconds).
#[expect(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "mirrors Go's time.ParseDuration step by step, with its short names"
)]
pub fn parse_duration(orig: &str) -> Result<i64, String> {
    const LIMIT: u64 = 1 << 63;
    let invalid = || format!("time: invalid duration {}", time_quote(orig));
    let mut s = orig;
    let mut neg = false;
    if let Some(c) = s.chars().next()
        && (c == '-' || c == '+')
    {
        neg = c == '-';
        s = &s[1..];
    }
    if s == "0" {
        return Ok(0);
    }
    if s.is_empty() {
        return Err(invalid());
    }
    let mut d: u64 = 0;
    while !s.is_empty() {
        let b0 = s.as_bytes()[0];
        if !(b0 == b'.' || b0.is_ascii_digit()) {
            return Err(invalid());
        }
        // leadingInt
        let pl = s.len();
        let mut v: u64 = 0;
        let mut i = 0;
        let bytes = s.as_bytes();
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            if v > LIMIT / 10 {
                return Err(invalid());
            }
            v = v * 10 + u64::from(bytes[i] - b'0');
            if v > LIMIT {
                return Err(invalid());
            }
            i += 1;
        }
        s = &s[i..];
        let pre = pl != s.len();
        let mut post = false;
        let mut f: u64 = 0;
        let mut scale = 1f64;
        if s.as_bytes().first() == Some(&b'.') {
            s = &s[1..];
            let pl = s.len();
            let bytes = s.as_bytes();
            let mut i = 0;
            let mut overflow = false;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                if !overflow {
                    if f > (LIMIT - 1) / 10 {
                        overflow = true;
                    } else {
                        let y = f * 10 + u64::from(bytes[i] - b'0');
                        if y > LIMIT {
                            overflow = true;
                        } else {
                            f = y;
                            scale *= 10.0;
                        }
                    }
                }
                i += 1;
            }
            s = &s[i..];
            post = pl != s.len();
        }
        if !pre && !post {
            return Err(invalid());
        }
        let i = s
            .bytes()
            .position(|c| c == b'.' || c.is_ascii_digit())
            .unwrap_or(s.len());
        if i == 0 {
            return Err(format!(
                "time: missing unit in duration {}",
                time_quote(orig)
            ));
        }
        let u = &s[..i];
        s = &s[i..];
        let unit: u64 = match u {
            "ns" => 1,
            "us" | "\u{b5}s" | "\u{3bc}s" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => {
                return Err(format!(
                    "time: unknown unit {} in duration {}",
                    time_quote(u),
                    time_quote(orig)
                ));
            }
        };
        if v > LIMIT / unit {
            return Err(invalid());
        }
        v *= unit;
        if f > 0 {
            #[expect(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "Go adds the fraction with the same float64 math; checked below"
            )]
            let add = (f as f64 * (unit as f64 / scale)) as u64;
            v = v.wrapping_add(add);
            if v > LIMIT {
                return Err(invalid());
            }
        }
        d = d.wrapping_add(v);
        if d > LIMIT {
            return Err(invalid());
        }
    }
    if neg {
        #[expect(
            clippy::cast_possible_wrap,
            reason = "d is at most 1 << 63; the wrapping negation gives i64::MIN like Go"
        )]
        return Ok((d as i64).wrapping_neg());
    }
    if d > LIMIT - 1 {
        return Err(invalid());
    }
    #[expect(
        clippy::cast_possible_wrap,
        reason = "d is below 1 << 63 after the check above"
    )]
    Ok(d as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sortable_format_matches_go() {
        // 2026-10-13T05:29:15.701265606Z (devnet fibre floor).
        let ts = Timestamp {
            seconds: 1_791_869_355,
            nanos: 701_265_606,
        };
        assert_eq!(
            format_time_bytes(&ts),
            b"2026-10-13T05:29:15.701265606".to_vec()
        );
        assert_eq!(parse_time_bytes(&format_time_bytes(&ts)), Some(ts));
        assert_eq!(
            format_time_bytes(&go_zero()),
            b"0001-01-01T00:00:00.000000000".to_vec()
        );
        assert_eq!(
            format_time_bytes(&Timestamp::default()),
            b"1970-01-01T00:00:00.000000000".to_vec()
        );
        assert_eq!(parse_time_bytes(b"2026-02-30T00:00:00.000000000"), None);
    }

    #[test]
    fn arithmetic() {
        let a = Timestamp {
            seconds: 10,
            nanos: 900_000_000,
        };
        let b = add(&a, 200_000_000);
        assert_eq!(
            b,
            Timestamp {
                seconds: 11,
                nanos: 100_000_000
            }
        );
        assert_eq!(sub(&b, &a), 200_000_000);
        assert_eq!(add(&a, -11 * NANOS_PER_SEC).seconds, -1);
        assert_eq!(
            sub(
                &go_zero(),
                &Timestamp {
                    seconds: i64::MAX / 2,
                    nanos: 0
                }
            ),
            i64::MIN
        );
        assert_eq!(format_rfc3339_nano(&a), "1970-01-01T00:00:10.9Z");
        assert_eq!(
            format_rfc3339_nano(&Timestamp::default()),
            "1970-01-01T00:00:00Z"
        );
        assert_eq!(
            duration_nanos(&duration_from_nanos(-1_500_000_000)),
            -1_500_000_000
        );
    }
}
