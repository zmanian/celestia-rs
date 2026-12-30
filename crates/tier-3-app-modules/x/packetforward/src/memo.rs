//! Packet-forward memo adapters for the shared Go JSON decoder and
//! receive middleware. Celestia switches to v8.2.1-celestia from app
//! version 12. The application still owns the ante limits and packet store.

use cosmos_sdk_ibc::forward::{self, Middleware, Receive, ReceiveRules};
use gojson::Value;

/// The Go form of a decoded (valid UTF-8) JSON string.
fn go(s: &str) -> String {
    gostr::from_go_bytes(s.as_bytes()).into_owned()
}

/// `json.Marshal`'s `appendCompact` (HTML escaping on) of a marshaler's
/// output `raw`: the scanner's error for invalid JSON (10 000 levels at
/// most), else `raw` without insignificant whitespace (a Go form).
pub fn compact(raw: &[u8]) -> Result<String, String> {
    gojson::check_valid(raw)?;
    Ok(gostr::from_go_vec(cosmos_sdk_json::compact(raw)))
}

/// `json.Marshal(metadata.Next)` for a `JSONObject` decoded from `v` (a
/// value of `src`).
fn marshal_next(v: &Value, src: &[u8]) -> Result<String, String> {
    cosmos_sdk_ibc::forward::marshal_next(v, src).map(gostr::from_go_vec)
}

/// The keeper's retry path: `json.Unmarshal(memo, metadata.Next)` (`Err`:
/// its error) and then `json.Marshal(metadata.Next)` (the inner result).
pub fn unmarshal_next(memo: &str) -> Result<Result<String, String>, String> {
    let src = gostr::to_go_bytes(memo);
    let v = gojson::parse(&src)?;
    Ok(marshal_next(&v, &src))
}

pub use sdk::time::parse_duration;

pub use cosmos_sdk_ibc::forward::{MemoRules as Pfm, go_f64_to_i64};

/// The fork's limit on a forward memo at receive:
/// `transfertypes.MaximumMemoLength`, in Go bytes.
pub const MAX_FORWARD_MEMO_LENGTH: usize = x_transfer::relay::MAXIMUM_MEMO_LENGTH;

/// celestia-app v12 `maxPFMForwardTimeout`: 24 hours, in nanoseconds.
const FORWARD_TIMEOUT_NS_MAX: i64 = 86_400_000_000_000;

/// celestia-app v12 `maxPFMForwardRetries`.
const FORWARD_RETRIES_MAX: u8 = 10;

/// Forwarding metadata with the next memo in the node's lossless Go string form.
pub type ForwardMetadata = forward::ForwardMetadata<String>;

fn local_metadata(m: forward::ForwardMetadata) -> ForwardMetadata {
    ForwardMetadata {
        receiver: go(&m.receiver),
        port: go(&m.port),
        channel: go(&m.channel),
        timeout: m.timeout,
        retries: m.retries,
        next: m.next.map(|result| result.map(gostr::from_go_vec)),
    }
}

/// Use both modules of the executing release. Version 1 uses v9 rules
/// outside the legacy v6 driver. Future versions keep the v12 gate.
pub(super) const fn for_app(app: u64) -> Middleware {
    use sdk::version::{MAINLINE_RULES_FROM, Release, is_v12};

    const LEGACY: Middleware = Middleware::for_modules(Release::executing(9).modules())
        .expect("v9 middleware outside the legacy driver");
    const MAINLINE: Middleware =
        Middleware::for_modules(Release::executing(MAINLINE_RULES_FROM).modules())
            .expect("v12 packet-forward and IBC releases");
    if is_v12(app) {
        return MAINLINE;
    }
    match Middleware::for_modules(Release::executing(app).modules()) {
        Some(keeper) => keeper,
        None => LEGACY,
    }
}

/// Standalone memo callers select the v11 or v12 comparison build.
const fn middleware(pfm: Pfm) -> Middleware {
    match pfm {
        Pfm::Upstream => for_app(11),
        Pfm::Fork => for_app(12),
    }
}

/// The memo's routing decision.
#[derive(Debug, Clone, PartialEq)]
pub enum Memo {
    /// Not a forward (`json.Unmarshal` into a map failed or `forward` is
    /// missing / null): the packet goes to the transfer app.
    NotForward,
    /// `json.Unmarshal(memo, &PacketMetadata{})` failed.
    ParseError(String),
    /// `forward` decoded to a nil pointer (Go then panics in `Validate`).
    NilForward,
    /// The forward metadata.
    Forward(ForwardMetadata),
}

/// Classifies a transfer memo as upstream PFM's `OnRecvPacket` does.
#[must_use]
pub fn classify(memo: &str) -> Memo {
    classify_as(memo, Pfm::Upstream)
}

/// Classifies a transfer memo as `pfm`'s `OnRecvPacket` decodes it.
#[must_use]
pub fn classify_as(memo: &str, pfm: Pfm) -> Memo {
    let src = gostr::to_go_bytes(memo);
    match forward_root(&src) {
        None => Memo::NotForward,
        Some(root) => decode_metadata(&root, &src, pfm),
    }
}

/// What `OnRecvPacket` does with a memo before it receives any funds.
#[derive(Debug, Clone, PartialEq)]
pub enum Recv {
    /// Not a forward: the packet goes to the transfer app.
    NotForward,
    /// An error acknowledgement with this error (upstream puts it in the
    /// acknowledgement; the fork logs it).
    Error(String),
    /// Upstream only: `forward` decoded to nil and Go panics.
    NilForwardPanic,
    /// Valid forward metadata.
    Forward(ForwardMetadata),
}

/// `OnRecvPacket` from the map decode to `metadata.Validate()`, for `pfm`.
#[must_use]
pub fn on_recv(memo: &str, pfm: Pfm) -> Recv {
    on_recv_with(memo, middleware(pfm))
}

/// Keep the Go string representation while selecting the caller's
/// middleware and IBC host directly.
#[must_use]
pub fn on_recv_with(memo: &str, keeper: Middleware) -> Recv {
    receive(memo, keeper.receive_rules())
}

/// The v3.13.0 legacy driver runs PFM only at app versions 2 and 3.
/// Both link ibc-go v6.3.0. Use the declared modules here because the
/// modern driver falls back to v9 rules at these heights.
#[must_use]
pub fn on_recv_v6(memo: &str) -> Recv {
    const RULES: ReceiveRules = ReceiveRules::for_modules(
        sdk::version::Release::for_app_version(2)
            .expect("legacy forwarding release")
            .modules(),
    )
    .expect("v6 packet-forward receiver");
    receive(memo, RULES)
}

fn receive(memo: &str, rules: ReceiveRules) -> Recv {
    match rules.on_recv(&gostr::to_go_bytes(memo)) {
        Receive::NotForward => Recv::NotForward,
        Receive::NilForwardPanic => Recv::NilForwardPanic,
        Receive::Error(error) => Recv::Error(go(&error)),
        Receive::Forward(metadata) => Recv::Forward(local_metadata(metadata)),
    }
}

/// celestia-app v12 `checkForwardLimits`: an error if the middleware would
/// forward `memo` with a timeout or retries above the limits. A memo that
/// it would not forward, or rejects itself, passes.
pub fn check_forward_limits(memo: &str) -> Result<(), String> {
    if gostr::go_len(memo) > MAX_FORWARD_MEMO_LENGTH {
        return Ok(());
    }
    let Memo::Forward(metadata) = classify_as(memo, Pfm::Fork) else {
        return Ok(());
    };
    if metadata.timeout > FORWARD_TIMEOUT_NS_MAX {
        return Err(format!(
            "forward timeout {} is longer than {}",
            sdk::time::go_duration_string(i128::from(metadata.timeout)),
            sdk::time::go_duration_string(i128::from(FORWARD_TIMEOUT_NS_MAX)),
        ));
    }
    match metadata.retries {
        Some(retries) if retries > FORWARD_RETRIES_MAX => Err(format!(
            "forward retries {retries} are more than {FORWARD_RETRIES_MAX}"
        )),
        _ => Ok(()),
    }
}

/// `RetryTimeout`'s `metadata.Next` for the memo of the timed-out packet:
/// `None` for the empty memo. Upstream decodes it (`Err`: the decode
/// error) and re-encodes it when it forwards; the fork keeps it as is.
pub fn retry_next(memo: &str, pfm: Pfm) -> Result<Option<Result<String, String>>, String> {
    pfm.retry_next(&gostr::to_go_bytes(memo))
        .map(|next| next.map(|item| item.map(gostr::from_go_vec)))
}

/// `json.Unmarshal(memo, &map[string]interface{})` and the forward check:
/// the decoded memo when PFM treats it as a forward memo. Valid JSON
/// nested at most 10 000 levels, an object (`null` leaves a nil map),
/// every number a `float64`.
fn forward_root(src: &[u8]) -> Option<Value> {
    gojson::parse(src)
        .ok()
        .filter(|root| cosmos_sdk_ibc::forward::forward_field(root).is_some())
}

/// `json.Unmarshal(memo, &PacketMetadata{})` of a forward memo.
fn decode_metadata(root: &Value, src: &[u8], pfm: Pfm) -> Memo {
    match pfm.decode_metadata(root, src) {
        Ok(Some(metadata)) => Memo::Forward(local_metadata(metadata)),
        Ok(None) => Memo::NilForward,
        Err(error) => Memo::ParseError(go(&error)),
    }
}

/// Upstream `ForwardMetadata.Validate`.
pub fn validate(m: &ForwardMetadata) -> Result<(), String> {
    validate_as(m, Pfm::Upstream)
}

/// `pfm`'s `ForwardMetadata.Validate`. The fork also requires the next
/// memo to be JSON (`json.Valid`, at most 10 000 nested levels).
pub fn validate_as(m: &ForwardMetadata, pfm: Pfm) -> Result<(), String> {
    let keeper = middleware(pfm);
    let next = m
        .next
        .as_ref()
        .and_then(|memo| memo.as_ref().ok())
        .map(|memo| gostr::to_go_bytes(memo));
    keeper
        .validate_route(
            &gostr::to_go_bytes(&m.receiver),
            &gostr::to_go_bytes(&m.port),
            &gostr::to_go_bytes(&m.channel),
            next.as_deref(),
        )
        .map_err(|error| keeper.validation_message(error, &m.port, &m.channel))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keeper follows each release, including the two legacy driver fallbacks.
    #[test]
    fn every_executing_release_selects_its_recorded_keeper() {
        use sdk::version::Release;
        for app in 2..=12 {
            let modules = Release::executing(app).modules();
            assert_eq!(Some(for_app(app)), Middleware::for_modules(modules));
        }
        assert_eq!(for_app(1), for_app(9));
        assert_eq!(for_app(0), for_app(10));
        assert_eq!(for_app(13), for_app(12));
    }

    /// Hosted chains use the source path of the IBC module they link.
    #[test]
    fn forwarding_identifier_error_uses_the_executing_host() {
        use cosmos_sdk_ibc::{IbcVersion, forward::PacketForwardVersion};
        const GAIA: Middleware = Middleware::for_releases(
            PacketForwardVersion::UpstreamV10_6_0,
            IbcVersion::UpstreamV10_7_0,
        )
        .expect("Gaia v29 packet-forward host");
        let memo =
            r#"{"forward":{"receiver":"alice","port":"transfer","channel":"ch","next":null}}"#;
        let message = concat!(
            "failed to validate metadata: identifier ch has invalid length: 2, ",
            "must be between 8-64 characters: invalid identifier ",
        );
        for (keeper, module) in [
            (GAIA, "cosmos/ibc-go/v10@v10.7.0"),
            (middleware(Pfm::Upstream), "celestiaorg/ibc-go/v8@v8.7.2"),
            (
                middleware(Pfm::Fork),
                "celestiaorg/ibc-go/v8@v8.8.0-celestia",
            ),
        ] {
            let error = format!("{message}[{module}/modules/core/24-host/validate.go:49]");
            assert_eq!(on_recv_with(memo, keeper), Recv::Error(error));
        }
    }

    #[test]
    fn classify_memos() {
        assert_eq!(classify(""), Memo::NotForward);
        assert_eq!(classify("hello"), Memo::NotForward);
        assert_eq!(classify("[1]"), Memo::NotForward);
        assert_eq!(classify(r#"{"forward":null}"#), Memo::NotForward);
        assert_eq!(classify(r#"{"Forward":{}}"#), Memo::NotForward);
        let Memo::Forward(m) = classify(
            r#"{"forward":{"receiver":"r","port":"transfer","channel":"channel-0","timeout":"1m","retries":2,"next":{"b":1,"a":"<x>","b":2}}}"#,
        ) else {
            panic!("expected forward");
        };
        assert_eq!(m.timeout, 60_000_000_000);
        assert_eq!(m.retries, Some(2));
        assert_eq!(
            m.next.clone().unwrap().unwrap(),
            "{\"a\":\"\\u003cx\\u003e\",\"b\":2}"
        );
        assert_eq!(
            classify(r#"{"forward":{"receiver":1}}"#),
            Memo::ParseError(
                "json: cannot unmarshal number into Go struct field ForwardMetadata.forward.receiver of type string".into()
            )
        );
        assert_eq!(
            classify(r#"{"forward":{"retries":300}}"#),
            Memo::ParseError(
                "json: cannot unmarshal number 300 into Go struct field ForwardMetadata.forward.retries of type uint8".into()
            )
        );
        assert_eq!(
            classify(r#"{"forward":"x"}"#),
            Memo::ParseError(
                "json: cannot unmarshal string into Go struct field PacketMetadata.forward of type types.ForwardMetadata".into()
            )
        );
        assert_eq!(
            classify(r#"{"forward":{"timeout":null}}"#),
            Memo::ParseError("invalid duration".into())
        );
    }

    /// The order of the final occurrences determines the forwarded bytes.
    #[test]
    fn repeated_memo_keys_move_to_the_end() {
        let next = unmarshal_next(r#"{"a":1,"b":2,"c":3,"b":4,"a":5}"#)
            .unwrap()
            .unwrap();
        assert_eq!(next, r#"{"c":3,"b":4,"a":5}"#);
    }

    /// Objects in the next memo keep their last-key order at every depth.
    #[test]
    fn ordered_next_retains_duplicate_positions_and_go_strings() {
        let next = r#"{"z":1,"b":[{"a":"old","y":2,"a":"\udbff\udfa6"}],"z":-0.0}"#;
        let encoded = unmarshal_next(next).unwrap().unwrap();
        assert_eq!(
            gostr::to_go_bytes(&encoded),
            "{\"b\":[{\"y\":2,\"a\":\"\u{10ffa6}\"}],\"z\":-0}".as_bytes()
        );
    }

    /// Forwarded objects use Go number encoding even when they contain arrays.
    #[test]
    fn next_object_rounds_halfway_numbers_to_even() {
        let memo = r#"{"n":[1000000000000000.25,-1344988459144.15625]}"#;
        assert_eq!(
            unmarshal_next(memo).unwrap().unwrap(),
            r#"{"n":[1000000000000000.2,-1344988459144.1562]}"#
        );
    }

    #[test]
    fn next_primitives() {
        let next = |s: &str| unmarshal_next(s).unwrap();
        assert_eq!(next(r#""{\"a\": [1, 2]}""#).unwrap(), r#"{"a":[1,2]}"#);
        assert_eq!(next("[1.50, 2]").unwrap(), "[1.50,2]");
        assert_eq!(
            next(r#""abc""#).unwrap_err(),
            "json: error calling MarshalJSON for type *types.JSONObject: invalid character 'a' looking for beginning of value"
        );
        assert_eq!(
            next(r#"{"x":1.0,"y":{"z":1e21}}"#).unwrap(),
            r#"{"x":1,"y":{"z":1e+21}}"#
        );
        // An object with a number out of float64 range stays a primitive.
        assert_eq!(next(r#"{"x": 1e400}"#).unwrap(), r#"{"x":1e400}"#);
        assert_eq!(
            next("null").unwrap_err(),
            "json: error calling MarshalJSON for type *types.JSONObject: unexpected end of JSON input"
        );
        assert!(unmarshal_next("{").is_err());
    }

    /// Go's 10 000-level limit (checked against the v10.4.0 oracle,
    /// `json_pfm`): a deeper memo is no forward; recursion runs on a large
    /// stack.
    #[test]
    fn deep_memos() {
        let fwd = r#""forward":{"receiver":"r","port":"transfer","channel":"channel-0""#;
        let deep = |d: usize| format!("{}1{}", "[".repeat(d), "]".repeat(d));
        assert!(matches!(
            classify(&format!("{{{fwd}}},\"x\":{}}}", deep(9_999))),
            Memo::Forward(_)
        ));
        assert_eq!(
            classify(&format!("{{{fwd}}},\"x\":{}}}", deep(10_000))),
            Memo::NotForward
        );
        let next = format!("{}{{}}{}", "{\"a\":".repeat(9_997), "}".repeat(9_997));
        let Memo::Forward(m) = classify(&format!("{{{fwd},\"next\":{next}}}}}")) else {
            panic!("expected forward");
        };
        assert_eq!(m.next, Some(Ok(next)));
        assert!(unmarshal_next(&deep(10_001)).is_err());
        // Numbers the map decode cannot hold; `EqualFold` field names.
        assert_eq!(
            classify(&format!("{{{fwd}}},\"x\":1e400}}")),
            Memo::NotForward
        );
        let Memo::Forward(m) = classify(&format!("{{{fwd},\"retrie\u{17f}\":3}}}}")) else {
            panic!("expected forward");
        };
        assert_eq!(m.retries, Some(3));
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("1h30m"), Ok(5_400_000_000_000));
        assert_eq!(parse_duration("1.5s"), Ok(1_500_000_000));
        assert_eq!(parse_duration("-2ms"), Ok(-2_000_000));
        assert_eq!(parse_duration("0"), Ok(0));
        assert_eq!(
            parse_duration(""),
            Err("time: invalid duration \"\"".into())
        );
        assert_eq!(
            parse_duration("1"),
            Err("time: missing unit in duration \"1\"".into())
        );
        assert_eq!(
            parse_duration("1x"),
            Err("time: unknown unit \"x\" in duration \"1x\"".into())
        );
        assert_eq!(go_f64_to_i64(1.9), 1);
        assert_eq!(go_f64_to_i64(1e30), i64::MIN);
    }
}

/// The Celestia fork's memo handling (celestiaorg/ibc-apps #3), from its Go
/// tests (`types/duration_test.go`, `memo_handling_test.go`), next to
/// upstream v8.2.0 for the same memos.
#[cfg(test)]
mod fork_tests {
    use super::*;

    const RECEIVER: &str = "cosmos16plylpsgxechajltx9yeseqexzdzut9g8vla4k";

    /// `forwardMemo`: a forward memo to channel-0 with the given extra
    /// fields of the forward object (each starting with a comma).
    fn forward_memo(fields: &str) -> String {
        format!(
            r#"{{"forward":{{"receiver":"{RECEIVER}","port":"transfer","channel":"channel-0"{fields}}}}}"#
        )
    }

    fn forwarded(memo: &str, pfm: Pfm) -> ForwardMetadata {
        match on_recv(memo, pfm) {
            Recv::Forward(m) => m,
            other => panic!("{memo}: expected a forward, got {other:?}"),
        }
    }

    fn rejected(memo: &str, pfm: Pfm) -> bool {
        matches!(on_recv(memo, pfm), Recv::Error(_))
    }

    /// The Go bytes of the forwarded packet's memo (empty: no memo).
    fn next_memo(memo: &str, pfm: Pfm) -> Vec<u8> {
        match forwarded(memo, pfm).next {
            None => Vec::new(),
            Some(Ok(s)) => gostr::to_go_bytes(&s).into_owned(),
            Some(Err(e)) => panic!("{memo}: {e}"),
        }
    }

    /// `TestDurationUnmarshalNumberRange`,
    /// `TestPacketMetadataOutOfRangeTimeout`: a numeric timeout is accepted
    /// only in `[-2^63, 2^63)` as a `float64`. Upstream converts any
    /// `float64` (amd64 gives `MinInt64` out of range).
    #[test]
    fn timeout_range() {
        let cases: &[(&str, Option<i64>)] = &[
            ("0", Some(0)),
            ("-1", Some(-1)),
            ("1.9", Some(1)),
            ("9223372036854774784", Some(9_223_372_036_854_774_784)),
            // Rounds down to 2^63 - 1024 as a float64.
            ("9223372036854775295", Some(9_223_372_036_854_774_784)),
            // Rounds to 2^63.
            ("9223372036854775807", None),
            ("9223372036854775808", None),
            ("-9223372036854775808", Some(i64::MIN)),
            // Rounds to -2^63.
            ("-9223372036854775809", Some(i64::MIN)),
            ("-9223372036854777856", None),
            ("1e19", None),
            ("-1e19", None),
            ("1e308", None),
            (r#""1s""#, Some(1_000_000_000)),
            (r#""1e19""#, None),
            ("null", None),
            ("true", None),
        ];
        for (timeout, want) in cases {
            let memo = forward_memo(&format!(r#","timeout":{timeout}"#));
            match want {
                Some(ns) => assert_eq!(forwarded(&memo, Pfm::Fork).timeout, *ns, "{memo}"),
                None => assert!(rejected(&memo, Pfm::Fork), "{memo}"),
            }
        }
        // A number that does not fit a float64 fails the map decode: not a
        // forward memo at all.
        let memo = forward_memo(r#","timeout":1e400"#);
        assert_eq!(on_recv(&memo, Pfm::Fork), Recv::NotForward);
        assert_eq!(on_recv(&memo, Pfm::Upstream), Recv::NotForward);
        // Upstream forwards an out-of-range timeout as `MinInt64`.
        for timeout in ["1e19", "-1e19", "9223372036854775807"] {
            let memo = forward_memo(&format!(r#","timeout":{timeout}"#));
            assert_eq!(forwarded(&memo, Pfm::Upstream).timeout, i64::MIN, "{memo}");
        }
        // Keys match without case; a decode error stops at the first bad
        // value, wherever a later key would put the field.
        for fields in [
            r#","timeout":"1s","TIMEOUT":1e19"#,
            r#","Timeout":1e19,"timeout":5"#,
        ] {
            assert!(rejected(&forward_memo(fields), Pfm::Fork), "{fields}");
        }
        assert_eq!(
            forwarded(
                &forward_memo(r#","Timeout":1e19,"timeout":5"#),
                Pfm::Upstream
            )
            .timeout,
            5
        );
        assert!(rejected(
            &forward_memo(r#","timeout":1e19,"tImeout":"2ns""#),
            Pfm::Fork
        ));
        assert_eq!(
            forwarded(&forward_memo(r#","timeout":"1s","tImeout":2"#), Pfm::Fork).timeout,
            2
        );
    }

    /// `TestOnRecvPacket_ForwardDecodesToNil`: a later key that folds to
    /// `forward` and is null leaves no forward metadata. The fork answers
    /// with an error acknowledgement; upstream dereferences nil.
    #[test]
    fn forward_decodes_to_nil() {
        let fwd = format!(r#"{{"receiver":"{RECEIVER}","port":"transfer","channel":"channel-0"}}"#);
        for memo in [
            format!(r#"{{"forward":{fwd},"Forward":null}}"#),
            format!(r#"{{"forward":{fwd},"FORWARD":null}}"#),
            format!(r#"{{"Forward":null,"forward":{fwd},"fORWARD":null}}"#),
            format!(r#"{{"forward":{fwd},"forward":{fwd},"Forward":null}}"#),
        ] {
            assert!(rejected(&memo, Pfm::Fork), "{memo}");
            assert_eq!(
                on_recv(&memo, Pfm::Upstream),
                Recv::NilForwardPanic,
                "{memo}"
            );
        }
        // The map decode sees the exact key only: not a forward.
        let memo = format!(r#"{{"Forward":{fwd},"forward":null}}"#);
        for pfm in [Pfm::Upstream, Pfm::Fork] {
            assert_eq!(on_recv(&memo, pfm), Recv::NotForward);
        }
        // `forward` of another type is a decode error in both.
        for memo in [
            r#"{"forward":"x"}"#,
            r#"{"forward":5}"#,
            r#"{"forward":[]}"#,
            r#"{"forward":true}"#,
        ] {
            assert!(rejected(memo, Pfm::Fork), "{memo}");
            assert!(rejected(memo, Pfm::Upstream), "{memo}");
        }
    }

    /// `TestForwardedMemoIsNextAsSent`: the fork forwards `next` as the
    /// sender's bytes (a JSON string: its unquoted content, which must be
    /// JSON). Upstream re-encodes it.
    #[test]
    fn forwarded_memo_is_next_as_sent() {
        // (next value, fork memo, upstream memo; None: error ack).
        let q = |s: &str| serde_json::to_string(s).unwrap();
        let cases: Vec<(String, Option<&str>, Option<&str>)> = vec![
            (
                r#"{"forward":{"receiver":"r2"}}"#.into(),
                Some(r#"{"forward":{"receiver":"r2"}}"#),
                Some(r#"{"forward":{"receiver":"r2"}}"#),
            ),
            (
                r#"{ "b" : 1,  "a" : [ 1 , 2 ] }"#.into(),
                Some(r#"{ "b" : 1,  "a" : [ 1 , 2 ] }"#),
                Some(r#"{"b":1,"a":[1,2]}"#),
            ),
            (
                "  \t{\"a\":1}\n ".into(),
                Some(r#"{"a":1}"#),
                Some(r#"{"a":1}"#),
            ),
            (
                r#"{"a":"<&>"}"#.into(),
                Some(r#"{"a":"<&>"}"#),
                Some(r#"{"a":"\u003c\u0026\u003e"}"#),
            ),
            (
                r#"{"a":"\u003c\ud800"}"#.into(),
                Some(r#"{"a":"\u003c\ud800"}"#),
                Some("{\"a\":\"\\u003c\u{fffd}\"}"),
            ),
            (
                "{\"a\":\"\u{2028}\"}".into(),
                Some("{\"a\":\"\u{2028}\"}"),
                Some(r#"{"a":"\u2028"}"#),
            ),
            (
                r#"{"a":1,"a":2}"#.into(),
                Some(r#"{"a":1,"a":2}"#),
                Some(r#"{"a":2}"#),
            ),
            (
                r#"{"a":1e20,"b":1.0}"#.into(),
                Some(r#"{"a":1e20,"b":1.0}"#),
                Some(r#"{"a":100000000000000000000,"b":1}"#),
            ),
            ("1e20".into(), Some("1e20"), Some("1e20")),
            ("-0".into(), Some("-0"), Some("-0")),
            ("[ 1 ]".into(), Some("[ 1 ]"), Some("[1]")),
            ("true".into(), Some("true"), Some("true")),
            (
                q(r#"{ "a" : "<" }"#),
                Some(r#"{ "a" : "<" }"#),
                Some(r#"{"a":"\u003c"}"#),
            ),
            (q("null"), Some("null"), Some("null")),
            (q(r#""x""#), Some(r#""x""#), Some(r#""x""#)),
            (q(" [1] "), Some(" [1] "), Some("[1]")),
            (q("hello"), None, Some("")),
            (q(""), None, Some("")),
            (
                r#"{"a":1},"next":{"b":2}"#.into(),
                Some(r#"{"b":2}"#),
                Some(r#"{"b":2}"#),
            ),
            (
                r#""hello","NEXT":{"b":2}"#.into(),
                Some(r#"{"b":2}"#),
                Some(r#"{"b":2}"#),
            ),
            (r#"{"b":2},"Next":"hello""#.into(), None, Some("")),
            ("null".into(), Some(""), Some("")),
            (r#"{"a":1},"next":null"#.into(), Some(""), Some("")),
        ];
        for (next, fork, upstream) in cases {
            let memo = forward_memo(&format!(r#","next":{next}"#));
            match fork {
                Some(want) => assert_eq!(
                    String::from_utf8(next_memo(&memo, Pfm::Fork)).unwrap(),
                    want,
                    "fork: {memo}"
                ),
                None => assert!(rejected(&memo, Pfm::Fork), "fork: {memo}"),
            }
            // Upstream accepts every form here and fails only when it
            // forwards (`Some("")` marks a marshal error or no memo).
            let m = forwarded(&memo, Pfm::Upstream);
            let got = match m.next {
                None | Some(Err(_)) => String::new(),
                Some(Ok(s)) => s,
            };
            assert_eq!(Some(got.as_str()), upstream, "upstream: {memo}");
        }
    }

    /// Bytes that are not UTF-8 stay as sent in an object `next`; a string
    /// `next` is unquoted as Go does (invalid UTF-8 becomes U+FFFD).
    #[test]
    fn forwarded_memo_keeps_go_bytes() {
        let memo = |next: &[u8]| {
            let mut b = forward_memo(",\"next\":").into_bytes();
            let tail = b.split_off(b.len() - 2);
            b.extend_from_slice(next);
            b.extend_from_slice(&tail);
            gostr::from_go_vec(b)
        };
        assert_eq!(
            next_memo(&memo(b"{\"a\":\"\xff\"}"), Pfm::Fork),
            b"{\"a\":\"\xff\"}"
        );
        assert_eq!(
            next_memo(&memo(b"\"\\\"\xff\\\"\""), Pfm::Fork),
            "\"\u{fffd}\"".as_bytes()
        );
        assert!(rejected(&memo(b"\"\xff\""), Pfm::Fork));
    }

    /// `Validate` uses `json.Valid`, with its limit of 10 000 nested
    /// levels, on a string `next`.
    #[test]
    fn string_next_nesting_limit() {
        let nested = |d: usize| format!("{}{}", "[".repeat(d), "]".repeat(d));
        let memo = |d: usize| forward_memo(&format!(r#","next":"{}""#, nested(d)));
        assert_eq!(
            next_memo(&memo(10_000), Pfm::Fork),
            nested(10_000).into_bytes()
        );
        assert!(rejected(&memo(10_001), Pfm::Fork));
    }

    /// A forward memo of [`MAX_FORWARD_MEMO_LENGTH`] Go bytes is decoded;
    /// a longer one gets the error acknowledgement before it is decoded.
    /// Other memos are not limited.
    #[test]
    fn forward_memo_length() {
        let padded = |len: usize, c: char| {
            let base = forward_memo("");
            let fixed = base.len() + r#","pad":"""#.len();
            let n = (len - fixed) / c.len_utf8();
            let memo = format!(
                r#"{},"pad":"{}{}"}}"#,
                &base[..base.len() - 1],
                c.to_string().repeat(n),
                "x".repeat((len - fixed) % c.len_utf8())
            );
            assert_eq!(gostr::go_len(&memo), len);
            memo
        };
        for c in ['x', '\u{e9}'] {
            let at = padded(MAX_FORWARD_MEMO_LENGTH, c);
            assert!(matches!(on_recv(&at, Pfm::Fork), Recv::Forward(_)));
            let over = padded(MAX_FORWARD_MEMO_LENGTH + 2, c);
            assert!(rejected(&over, Pfm::Fork));
            assert!(matches!(on_recv(&over, Pfm::Upstream), Recv::Forward(_)));
        }
        let over = padded(MAX_FORWARD_MEMO_LENGTH + 1, 'x');
        assert!(rejected(&over, Pfm::Fork));
        // Any error ack, even for a memo that would fail to decode anyway.
        let bad = format!(r#"{{"forward":5,"pad":"{}"}}"#, "x".repeat(40 << 10));
        assert!(rejected(&bad, Pfm::Fork));

        let big = "x".repeat(40 << 10);
        for memo in [
            format!(r#"{{"pad":"{big}"}}"#),
            format!(r#"{{"forward":null,"pad":"{big}"}}"#),
            format!(r#"{{"Forward":{{}},"pad":"{big}"}}"#),
            big.clone(),
        ] {
            for pfm in [Pfm::Upstream, Pfm::Fork] {
                assert_eq!(on_recv(&memo, pfm), Recv::NotForward);
            }
        }
    }

    /// `TestRetryResendsMemoAsIs`: the fork sends the memo of a timed-out
    /// packet again as is, without decoding it. Upstream decodes and
    /// re-encodes it, and fails on a memo that does not decode.
    #[test]
    fn retry_resends_memo_as_is() {
        let deep = |d: usize| format!("{}1{}", r#"{"a":"#.repeat(d), "}".repeat(d));
        let lists = |d: usize| format!("{}{}", "[".repeat(d), "]".repeat(d));
        let big = forward_memo(&format!(r#","pad":"{}""#, "x".repeat(40 << 10)));
        let memos = [
            forward_memo(""),
            " { \"a\" : 1 } ".into(),
            r#"{"a":"<&>"}"#.into(),
            r#""x""#.into(),
            "null".into(),
            "5".into(),
            "hello".into(),
            r#"{"a":1,"a":2}"#.into(),
            deep(3000),
            lists(10_001),
            r#"{"a":"\x"}"#.into(),
            big,
            gostr::from_go_vec(b"{\"a\":\"\xff\"}".to_vec()),
        ];
        for memo in &memos {
            assert_eq!(
                retry_next(memo, Pfm::Fork),
                Ok(Some(Ok(memo.clone()))),
                "{memo:.80}"
            );
        }
        assert_eq!(retry_next("", Pfm::Fork), Ok(None));
        assert_eq!(retry_next("", Pfm::Upstream), Ok(None));
        // Upstream.
        assert_eq!(
            retry_next(r#"{"a":"<&>"}"#, Pfm::Upstream),
            Ok(Some(Ok(r#"{"a":"\u003c\u0026\u003e"}"#.into())))
        );
        assert!(retry_next("hello", Pfm::Upstream).is_err());
        assert!(retry_next(&lists(10_001), Pfm::Upstream).is_err());
        assert!(matches!(
            retry_next("null", Pfm::Upstream),
            Ok(Some(Err(_)))
        ));
    }
}
