//! Go `encoding/json` / gogoproto `jsonpb` behaviors that end up in
//! consensus state (packet commitments, acknowledgements): Go's string
//! escaping (HTML-safe), `float64` number formatting, `sdk.MustSortJSON`,
//! and `jsonpb`'s "first value only" decoding.

use serde_json::Value;

/// Go `encoding/json` string encoding (Go 1.26, HTML-safe: `json.Marshal`'s default), including the
/// surrounding quotes, of the Go string `s` (Go form, `gostr`): each invalid UTF-8 byte is written
/// as `\ufffd`. Returns a Go form (bytes via `gostr::to_go_bytes`).
#[must_use]
pub fn escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    cosmos_sdk_json::json_bytes(&mut out, &gostr::to_go_bytes(s), gostr::push_char);
    out
}

/// Go's `encoding/json` `float64` formatting.
#[must_use]
pub fn format_float(f: f64) -> String {
    cosmos_sdk_json::float64(f).unwrap_or_else(|| f.to_string())
}

/// `json.Marshal` of a decoded `interface{}` value: object keys sorted (Go
/// maps), numbers as `float64`.
#[must_use]
pub fn marshal_sorted(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => format_float(n.as_f64().unwrap_or_default()),
        Value::String(s) => escape_string(s),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(marshal_sorted).collect::<Vec<_>>().join(",")
        ),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", escape_string(k), marshal_sorted(&m[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// The text Go's JSON decoder reads from `bz`, as a Go form: invalid UTF-8
/// inside a string decodes to U+FFFD (`encoding/json` `unquote`), and
/// anywhere else stays an invalid character (a syntax error either way).
#[must_use]
pub fn go_json_input(bz: &[u8]) -> String {
    gostr::lossy(&gostr::from_go_bytes(bz)).into_owned()
}

/// `sdk.MustSortJSON`: re-marshals JSON with sorted keys.
pub fn sort_json(bz: &[u8]) -> Result<String, String> {
    let text = cosmos_sdk_json::normalize(bz)?;
    Ok(gostr::canonical(&text).into_owned())
}

/// Values nested deeper than this are not converted to `serde_json`
/// (whose recursive code they would strain): no message the `jsonpb`
/// decoders of this crate's callers read nests that deep (Go fails such
/// an input on an unknown field or a type mismatch, or at the interface
/// registry's 10 nested `Any`s), so the call fails either way.
pub const SERDE_DEPTH_MAX: usize = 128;

/// A `gojson` tree as a `serde_json` value (Go's unquoted strings; a
/// number out of `float64` range is an error, as for every `jsonpb`
/// numeric field).
fn to_serde(v: &gojson::Value) -> Result<Value, String> {
    fn conv(v: &gojson::Value, depth: usize) -> Result<Value, String> {
        use gojson::Kind;
        if depth > SERDE_DEPTH_MAX {
            return Err("exceeded max depth".into());
        }
        Ok(match &v.kind {
            Kind::Null => Value::Null,
            Kind::Bool(b) => Value::Bool(*b),
            Kind::Number(n) => {
                let number =
                    serde_json::from_str::<serde_json::Number>(n).map_err(|e| e.to_string())?;
                if number.is_f64() {
                    // serde_json's default float parser can be one ULP
                    // off. Go's `strconv.ParseFloat` is correctly rounded,
                    // and so is Rust's.
                    n.parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                        .map(Value::Number)
                        .ok_or_else(|| "number out of range".to_owned())?
                } else {
                    Value::Number(number)
                }
            }
            // JSON unquoting returns ordinary UTF-8. Normalize immediately
            // into the lossless representation used for Go strings by the
            // rest of the application, including gostr's reserved scalars.
            Kind::String(s) => Value::String(gostr::canonical(s).into_owned()),
            Kind::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|x| conv(x, depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            Kind::Object(members) => {
                let mut m = serde_json::Map::new();
                for (k, x) in members {
                    // Keys are Go strings too (see `Kind::String`).
                    m.insert(gostr::canonical(k).into_owned(), conv(x, depth + 1)?);
                }
                Value::Object(m)
            }
        })
    }
    conv(v, 0)
}

/// Decodes the first JSON value of `bz` as `json.Decoder` does (`jsonpb`
/// reads one value and ignores whatever follows): Go's scanner (10 000
/// nested levels) and string unquoting (a lone surrogate escape or invalid
/// UTF-8 inside a string is U+FFFD); values deeper than
/// [`SERDE_DEPTH_MAX`] are an error.
pub fn first_value(bz: &[u8]) -> Result<Value, String> {
    to_serde(&gojson::parse_first(bz)?)
}

/// `base64.StdEncoding.DecodeString` as `encoding/json` uses it for `[]byte`
/// (padding required; `\r` and `\n` are ignored).
#[must_use]
pub fn decode_base64_std(s: &str) -> Option<Vec<u8>> {
    gojson::decode_base64_std(s.as_bytes())
}

/// A string-only protobuf message decoded with `jsonpb` (unknown fields
/// rejected, `null` leaves a field unset, non-string values are errors).
pub fn decode_string_fields(bz: &[u8], fields: &[&str]) -> Result<Vec<String>, String> {
    let v = first_value(bz)?;
    let mut out = vec![String::new(); fields.len()];
    match v {
        Value::Null => return Ok(out),
        Value::Object(map) => {
            for (k, val) in map {
                let Some(i) = fields.iter().position(|f| *f == k) else {
                    return Err(format!("unknown field {k:?}"));
                };
                match val {
                    Value::Null => {}
                    Value::String(s) => out[i] = s,
                    _ => return Err(format!("cannot unmarshal into string field {k}")),
                }
            }
        }
        _ => return Err("cannot unmarshal into message".into()),
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generic Go JSON accepts deeper containers than the typed protobuf decoder.
    #[test]
    fn sorted_json_uses_the_go_depth_for_untyped_values() {
        let depth = gojson::MAX_NESTING_DEPTH;
        let nested = |s: &str| format!("{}{s}{}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(sort_json(nested("-0.0").as_bytes()).unwrap(), nested("-0"));
        assert!(sort_json(nested("[]").as_bytes()).is_err());
    }

    /// The two shortest encodings of each value differ only in their last digit.
    #[test]
    fn sorted_json_rounds_halfway_numbers_to_even() {
        assert_eq!(
            sort_json(b"[1000000000000000.25,-1344988459144.15625]").unwrap(),
            "[1000000000000000.2,-1344988459144.1562]"
        );
    }

    #[test]
    fn go_compatible_output() {
        assert_eq!(
            escape_string("a<b>&\"\n\u{1}"),
            "\"a\\u003cb\\u003e\\u0026\\\"\\n\\u0001\""
        );
        // Go 1.26 `json.Marshal("\b\f\x01<\u2028")`.
        assert_eq!(
            escape_string("\u{8}\u{c}\u{1}<\u{2028}"),
            r#""\b\f\u0001\u003c\u2028""#
        );
        assert_eq!(format_float(1.0), "1");
        assert_eq!(format_float(1e21), "1e+21");
        assert_eq!(format_float(1.5e-7), "1.5e-7");
        assert_eq!(format_float(0.5), "0.5");
        assert_eq!(
            sort_json(br#"{"b":1,"a":{"d":"x","c":[true,null]}}"#).unwrap(),
            r#"{"a":{"c":[true,null],"d":"x"},"b":1}"#
        );
        // Go reads numbers with `strconv.ParseFloat` (correctly rounded):
        // the nearest float64 of both literals is 777739888888888950784
        // (found by the `ibc_msgs` fuzz target: sorting was not stable).
        for literal in ["777739888888889000000", "777739888888888888888.77777"] {
            assert_eq!(
                sort_json(literal.as_bytes()).unwrap(),
                "777739888888889000000",
                "{literal}"
            );
        }
        assert_eq!(
            first_value(b"[777739888888889000000, 1e23, 18446744073709551616, 3]").unwrap(),
            serde_json::json!([
                777_739_888_888_888_950_784_f64,
                1e23,
                18_446_744_073_709_551_616_f64,
                3
            ])
        );
        assert!(sort_json(b"1e999").is_err());
        // A char of gostr's reserved set (here U+10FFA6) is an ordinary
        // char for Go, in an object key as in a string value: it is
        // written as its UTF-8 (found by the `ibc_msgs` fuzz target).
        let reserved = "{\"\u{10FFA6}\":\"\u{10FFA6}\"}";
        let sorted = sort_json(reserved.as_bytes()).unwrap();
        assert_eq!(gostr::to_go_bytes(&sorted), reserved.as_bytes());
        // Invalid UTF-8 next to it decodes to U+FFFD.
        let sorted = sort_json(b"{\"\xe9.\xf4\x8f\xbe\xa6\xff\":1}").unwrap();
        assert_eq!(
            gostr::to_go_bytes(&sorted),
            "{\"\u{FFFD}.\u{10FFA6}\u{FFFD}\":1}".as_bytes()
        );
        assert_eq!(decode_base64_std("AQ=="), Some(vec![1]));
        assert_eq!(decode_base64_std("AQ"), None);
        assert_eq!(decode_base64_std("YWJj"), Some(b"abc".to_vec()));
        assert_eq!(first_value(b"{\"a\":1} trailing").unwrap()["a"], 1);
        assert_eq!(
            decode_string_fields(br#"{"denom":"x","memo":null}"#, &["denom", "memo"]).unwrap(),
            vec!["x".to_owned(), String::new()]
        );
        assert!(decode_string_fields(br#"{"zz":"x"}"#, &["denom"]).is_err());
        // Go's unquoting (v10.4.0 oracle, `json_ics20`): a lone surrogate
        // escape is U+FFFD; serde_json rejected it.
        assert_eq!(
            decode_string_fields(br#"{"denom":"a\ud800b"}"#, &["denom"]).unwrap(),
            vec!["a\u{fffd}b".to_owned()]
        );
        let reserved =
            decode_string_fields("{\"denom\":\"\u{10ffff}\"}".as_bytes(), &["denom"]).unwrap();
        assert_eq!(
            gostr::to_go_bytes(&reserved[0]).as_ref(),
            "\u{10ffff}".as_bytes()
        );
        let deep = format!("{}1{}", "[".repeat(129), "]".repeat(129));
        assert!(first_value(deep.as_bytes()).is_err());
        assert!(first_value(b"1e400").is_err());
        assert!(decode_string_fields(br#"{"denom":1}"#, &["denom"]).is_err());
    }
}
