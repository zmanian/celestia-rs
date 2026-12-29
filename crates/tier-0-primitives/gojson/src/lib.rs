//! Go JSON decoding for the application. The SDK owns the iterative
//! scanner and value tree. Recursive consumers and protobuf byte fields
//! retain the application adapters below.

pub use cosmos_sdk_json::decode::{
    Kind, MAX_NESTING_DEPTH, Scanned, UNEXPECTED_END, Value, ascii_field_index, check_valid,
    first_value, parse, parse_first, unquote,
};

/// Inputs longer than this run [`on_large_stack`] work on its own thread.
/// Shorter ones nest at most 512 levels, which ordinary recursion handles.
pub const LARGE_INPUT: usize = 1024;

/// Runs `f` on a thread with a 256 MiB stack (reserved, touched only as
/// used) when `input_len` exceeds [`LARGE_INPUT`]: recursive code over a
/// value Go accepts (10 000 levels) needs more than a default thread stack.
pub fn on_large_stack<T: Send>(input_len: usize, f: impl FnOnce() -> T + Send) -> T {
    if input_len <= LARGE_INPUT {
        return f();
    }
    // The closure stays reachable here if the spawn fails (no thread or
    // address space left): it then runs on this stack.
    let job = std::sync::Mutex::new(Some(f));
    let run = || job.lock().ok().and_then(|mut j| j.take()).map(|f| f());
    let out = std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("gojson-deep".into())
            .stack_size(256 << 20)
            .spawn_scoped(s, run)
            .ok()
            .map(|h| match h.join() {
                Ok(v) => v,
                Err(e) => std::panic::resume_unwind(e),
            })
    });
    match out.flatten() {
        Some(v) => v,
        None => match job.into_inner().ok().flatten() {
            Some(f) => f(),
            None => unreachable!("the job ran"),
        },
    }
}

/// Go `base64.StdEncoding.Decode` (padding required, `\r` / `\n` skipped,
/// trailing bits not checked).
#[must_use]
pub fn decode_base64_std(src: &[u8]) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let skip_nl = |si: &mut usize| {
        while *si < src.len() && (src[*si] == b'\n' || src[*si] == b'\r') {
            *si += 1;
        }
    };
    let mut out = Vec::with_capacity(src.len() / 4 * 3);
    let mut si = 0;
    // `decodeQuantum` until the input ends.
    loop {
        let mut dbuf = [0u8; 4];
        let mut dlen = 4;
        let mut j = 0;
        let mut done = false;
        while j < 4 {
            if si == src.len() {
                if j == 0 {
                    return Some(out);
                }
                // j == 1, or padding missing.
                return None;
            }
            let c = src[si];
            si += 1;
            if let Some(v) = val(c) {
                dbuf[j] = v;
                j += 1;
                continue;
            }
            if c == b'\n' || c == b'\r' {
                continue;
            }
            if c != b'=' {
                return None;
            }
            match j {
                0 | 1 => return None,
                2 => {
                    skip_nl(&mut si);
                    if si == src.len() || src[si] != b'=' {
                        return None;
                    }
                    si += 1;
                }
                _ => {}
            }
            skip_nl(&mut si);
            if si < src.len() {
                return None;
            }
            dlen = j;
            done = true;
            break;
        }
        let v = u32::from(dbuf[0]) << 18
            | u32::from(dbuf[1]) << 12
            | u32::from(dbuf[2]) << 6
            | u32::from(dbuf[3]);
        let b = v.to_be_bytes();
        out.extend_from_slice(&b[1..dlen]);
        if done {
            return Some(out);
        }
    }
}

/// `json.Unmarshal(raw, &b)` for a Go `[]byte`: `None` for `null` (a nil
/// slice), standard base64 for a string, one number (0..=255, `null` = 0)
/// per element for an array; `Err` otherwise.
pub fn bytes_value(v: &Value) -> Result<Option<Vec<u8>>, String> {
    match &v.kind {
        Kind::Null => Ok(None),
        Kind::String(s) => decode_base64_std(s.as_bytes())
            .map(Some)
            .ok_or_else(|| "illegal base64 data".to_owned()),
        Kind::Array(items) => items
            .iter()
            .map(|it| match &it.kind {
                Kind::Null => Ok(0),
                Kind::Number(n) => n.parse::<u8>().map_err(|_| {
                    format!("json: cannot unmarshal number {n} into Go value of type uint8")
                }),
                k => Err(format!(
                    "json: cannot unmarshal {} into Go value of type uint8",
                    k.type_name()
                )),
            })
            .collect::<Result<Vec<u8>, String>>()
            .map(Some),
        k => Err(format!(
            "json: cannot unmarshal {} into Go value of type []uint8",
            k.type_name()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(open: &str, close: &str, n: usize, inner: &str) -> String {
        format!("{}{inner}{}", open.repeat(n), close.repeat(n))
    }

    #[test]
    fn depth_limit_is_go_s() {
        for (o, c) in [("[", "]"), ("{\"a\":", "}")] {
            assert_eq!(
                check_valid(nested(o, c, 10_000, "1").as_bytes())
                    .unwrap()
                    .depth,
                10_000
            );
            let e = check_valid(nested(o, c, 10_001, "1").as_bytes()).unwrap_err();
            assert!(e.ends_with("exceeded max depth"), "{e}");
        }
        // Arrays and objects count together; empty containers count too.
        let mixed = format!("{}[]{}", "[{\"a\":".repeat(5_000), "}]".repeat(5_000));
        assert!(check_valid(mixed.as_bytes()).is_err());
        let mixed = format!("{}{{}}{}", "[{\"a\":".repeat(4_999), "}]".repeat(4_999));
        assert_eq!(check_valid(mixed.as_bytes()).unwrap().depth, 9_999);
        // A deep tree builds and drops without recursion.
        let v = parse(nested("[", "]", 10_000, "{}").as_bytes());
        assert!(v.is_err());
        assert!(parse(nested("[", "]", 9_999, "{\"k\":[1,\"x\"]}").as_bytes()).is_err());
        let v = parse(nested("[", "]", 9_998, "{\"k\":[1,\"x\"]}").as_bytes()).unwrap();
        let mut n = 0;
        assert!(v.all(|_| {
            n += 1;
            true
        }));
        assert_eq!(n, 9_998 + 4);
    }

    /// Consecutive Decode calls read adjacent numbers as separate documents.
    #[test]
    fn streaming_numbers_keep_their_scanned_span() {
        for (stream, first, remaining) in [
            ("01", "0", "1"),
            ("  1-2", "1", "-2"),
            (" -2.5e3-0.5", "-2.5e3", "-0.5"),
        ] {
            let value = parse_first(stream.as_bytes()).unwrap();
            assert!(matches!(&value.kind, Kind::Number(n) if n == first));
            assert_eq!(&stream[value.span.clone()], first);
            assert_eq!(&stream[value.span.end..], remaining);
        }
    }

    #[test]
    fn decoder_first_value() {
        assert_eq!(first_value(b"  {\"a\":1} x").unwrap().span, 2..9);
        assert_eq!(first_value(b"1x").unwrap().span, 0..1);
        assert_eq!(first_value(b" \n").unwrap_err(), "EOF");
        assert_eq!(first_value(b"{\"a\":").unwrap_err(), "unexpected EOF");
        assert!(first_value(b"[1,]").is_err());
        assert!(check_valid(b"{\"a\":1} x").is_err());
    }

    #[test]
    fn tree_and_unquote() {
        let v = parse(
            br#" {"a" : [1, -2.5e3, true, null], "a":"\u00e9\ud83d\ude00\ud800x\udc00", "b":{}} "#,
        )
        .unwrap();
        let Kind::Object(m) = &v.kind else { panic!() };
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].0, "a");
        let Kind::Array(items) = &m[0].1.kind else {
            panic!()
        };
        assert!(matches!(&items[1].kind, Kind::Number(n) if n == "-2.5e3"));
        assert!(matches!(&m[1].1.kind, Kind::String(s) if s == "\u{e9}\u{1f600}\u{fffd}x\u{fffd}"));
        assert_eq!(m[2].1.span, 76..78);
        assert_eq!(unquote(b"\"a\xffb\xe2\x82\""), "a\u{fffd}b\u{fffd}\u{fffd}");
        assert_eq!(unquote(b"\"\\ud800\\u0041\""), "\u{fffd}A");
    }

    #[test]
    fn large_stack() {
        assert_eq!(on_large_stack(10, || 1), 1);
        assert_eq!(on_large_stack(1 << 20, || 2), 2);
    }
    #[test]
    fn base64_like_go() {
        assert_eq!(super::decode_base64_std(b""), Some(vec![]));
        assert_eq!(super::decode_base64_std(b"AQI="), Some(vec![1, 2]));
        assert_eq!(super::decode_base64_std(b"AQ=="), Some(vec![1]));
        assert_eq!(super::decode_base64_std(b"A\nQ\r=\n="), Some(vec![1]));
        assert_eq!(super::decode_base64_std(b"AQ"), None);
        assert_eq!(super::decode_base64_std(b"AQ=="), Some(vec![1]));
        assert_eq!(super::decode_base64_std(b"AQ==AAAA"), None);
        assert_eq!(super::decode_base64_std(b"AQ=A"), None);
        assert_eq!(super::decode_base64_std(b"A==="), None);
        assert_eq!(super::decode_base64_std(b"AR=="), Some(vec![1]));
        assert_eq!(super::decode_base64_std(b"-_8="), None);
    }
}
