//! REST API: grpc-gateway (v1, gogo JSONPb) routes derived from the
//! `google.api.http` bindings of the generated method table.
//!
//! A request is matched against the HTTP bindings, turned into the method's
//! protobuf request (path parameters, query parameters and the JSON body,
//! as `runtime.PopulateQueryParameters` does), answered by the gRPC query
//! path and rendered as Go's `jsonpb` with `OrigName` and `EmitDefaults`
//! ([`crate::jsonpb`]). Unmatched routes get grpc-gateway's 501.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use celestia_proto::services::{self, HttpRule, Method};
use celestia_proto::wire_table::ty;
use serde_json::{Map, Value, json};

use crate::jsonpb;

/// Services celestia-appd does not register on the gateway
/// (`RegisterGRPCGatewayRoutes` is not called for them).
const NOT_ON_GATEWAY: &[&str] = &[
    "/celestia.minfee.v1.Query/",
    "/celestia.fibre.v1.Fibre/",
    "/celestia.core.v1.gas_estimation.",
    "/cosmos.base.reflection.",
    "/cosmos.mint.v1beta1.",
    "/cosmos.store.streaming.",
    "/ibc.applications.fee.",
    "/celestia.forwarding.v1.",
    "/ibc.lightclients.wasm.",
];

const BROADCAST_TX: &str = "/cosmos.tx.v1beta1.Service/BroadcastTx";

/// An HTTP request.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    /// HTTP method.
    pub method: &'a str,
    /// URL path (still percent-encoded).
    pub path: &'a str,
    /// Raw query string.
    pub query: &'a str,
    /// `x-cosmos-block-height` header.
    pub height: Option<&'a str>,
    /// Request body.
    pub body: &'a [u8],
}

/// An HTTP response.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// HTTP status.
    pub status: u16,
    /// JSON body.
    pub body: Value,
}

/// Stable response metadata emitted by the Go REST gateway.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResponseMetadata {
    /// The gRPC codec content type is present after a handler is entered.
    pub content_type: bool,
    /// The committed height used by the query handler.
    pub height: Option<i64>,
}

/// A response plus the transport details needed to match grpc-gateway.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailedReply {
    /// Status and decoded JSON body returned by [`handle`].
    pub reply: Reply,
    /// Stable gRPC metadata forwarded by grpc-gateway.
    pub metadata: ResponseMetadata,
    /// Response descriptor used by jsonpb to preserve declaration order.
    pub(crate) response_type: Option<&'static str>,
    /// Whether grpc-gateway's error JSON formatting applies.
    pub(crate) error: bool,
}

impl From<Reply> for DetailedReply {
    fn from(reply: Reply) -> Self {
        Self {
            reply,
            metadata: ResponseMetadata::default(),
            response_type: None,
            error: true,
        }
    }
}

/// A gRPC call: `(path, request bytes, height)` → response bytes or a gRPC
/// status (code, message).
pub type Call<'a> =
    &'a mut dyn FnMut(&str, &[u8], i64) -> Result<(Vec<u8>, i64), (grpc_query::Code, String)>;

/// A gRPC call that retains response metadata on handler errors.
pub type CallWithMetadata<'a> =
    &'a mut dyn FnMut(
        &str,
        &[u8],
        i64,
    ) -> Result<(Vec<u8>, i64), (grpc_query::Code, String, Option<i64>)>;

/// `runtime.HTTPStatusFromCode` (grpc-gateway v1).
#[must_use]
pub fn http_status(code: grpc_query::Code) -> u16 {
    use grpc_query::Code as C;
    match code {
        C::Ok => 200,
        C::Canceled => 408,
        C::InvalidArgument | C::FailedPrecondition | C::OutOfRange => 400,
        C::DeadlineExceeded => 504,
        C::NotFound => 404,
        C::AlreadyExists | C::Aborted => 409,
        C::PermissionDenied => 403,
        C::Unauthenticated => 401,
        C::ResourceExhausted => 429,
        C::Unimplemented => 501,
        C::Unavailable => 503,
        C::Unknown | C::Internal | C::DataLoss => 500,
    }
}

fn error_reply(code: grpc_query::Code, message: &str) -> Reply {
    Reply {
        status: http_status(code),
        body: json!({"code": code as i32, "message": message, "details": []}),
    }
}

fn not_implemented() -> Reply {
    error_reply(grpc_query::Code::Unimplemented, "Not Implemented")
}

/// Percent-decodes a URL component (`+` is kept in paths, a space in
/// queries).
#[must_use]
pub fn percent_decode(s: &str, plus_space: bool) -> String {
    String::from_utf8_lossy(&percent_decoded_bytes(s, plus_space)).into_owned()
}

// A numeric conversion error quotes the bytes before JSON serialization.
fn percent_decoded_bytes(s: &str, plus_space: bool) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' if plus_space => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Matches `segments` against a binding pattern; returns the bound
/// variables.
fn match_pattern(pattern: &str, segments: &[&str]) -> Option<Vec<(String, String)>> {
    let pat: Vec<&str> = pattern.trim_start_matches('/').split('/').collect();
    let mut vars = Vec::new();
    let mut i = 0;
    for (pi, p) in pat.iter().enumerate() {
        if let Some(var) = p.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
            match var.split_once('=') {
                Some((name, "**")) => {
                    // Deep wildcard: one or more segments, leaving enough
                    // for the (literal) rest of the pattern.
                    let rest = pat.len() - pi - 1;
                    if segments.len() < i + 1 + rest {
                        return None;
                    }
                    let end = segments.len() - rest;
                    vars.push((name.to_owned(), segments[i..end].join("/")));
                    i = end;
                }
                Some(_) => return None,
                None => {
                    let seg = segments.get(i)?;
                    if seg.is_empty() {
                        return None;
                    }
                    vars.push((var.to_owned(), (*seg).to_owned()));
                    i += 1;
                }
            }
        } else {
            if segments.get(i) != Some(p) {
                return None;
            }
            i += 1;
        }
    }
    (i == segments.len()).then_some(vars)
}

/// Bound path variables.
type Vars = Vec<(String, String)>;

fn on_gateway(m: &Method) -> bool {
    !NOT_ON_GATEWAY.iter().any(|p| m.path.starts_with(p))
}

/// The route for `method` + `path`: grpc-gateway v1 tries routes in
/// registration order (declaration order) and takes the first match.
fn route(method: &str, path: &str) -> Option<(&'static Method, &'static HttpRule, Vars)> {
    let decoded = gostr::from_go_vec(percent_decoded_bytes(path, false));
    let segments: Vec<&str> = decoded.trim_start_matches('/').split('/').collect();
    let mut best: Option<(usize, &'static Method, &'static HttpRule, Vars)> = None;
    for m in services::METHODS.iter().filter(|m| on_gateway(m)) {
        for rule in m.http.iter().filter(|r| r.method == method) {
            if let Some(vars) = match_pattern(rule.pattern, &segments) {
                let order = m.order as usize;
                if best.as_ref().is_none_or(|(o, ..)| order < *o) {
                    best = Some((order, m, rule, vars));
                }
            }
        }
    }
    best.map(|(_, m, r, v)| (m, r, v))
}

/// The gateway tries padded standard base64, then the URL alphabet.
/// The second error wins if neither alphabet matches.
fn gateway_bytes(v: &[u8]) -> Result<Vec<u8>, String> {
    go_compat_base64::STD
        .decode(v)
        .or_else(|_| go_compat_base64::URL.decode(v))
        .map_err(|failure| failure.to_string())
}

/// Gogo-only enums the gateway cannot resolve by name: it falls back to
/// `strconv.ParseInt`.
const NUMERIC_ENUM_PACKAGES: &[&str] = &["cosmos.gov.v1beta1."];

/// Protobuf enums for which grpc-gateway accepts both the symbolic JSON name
/// and its decimal value in a query parameter.
const NUMERIC_OR_NAMED_ENUM_PACKAGES: &[&str] = &["cosmos.gov.v1."];

/// grpc-gateway v1 uses the same base-zero conversion for path and
/// query integers. JSONPb receives the resulting value in decimal.
fn param_value(msg: &str, field: &services::Field, value: &str) -> Result<Value, String> {
    let raw = gostr::to_go_bytes(value);
    let signed = |bits| go_compat_strconv::parse_int(&raw, 0, bits).map_err(|err| err.to_string());
    let unsigned =
        |bits| go_compat_strconv::parse_uint(&raw, 0, bits).map_err(|err| err.to_string());
    match field.ty {
        // Pass the bytes through pbjson using its canonical spelling.
        ty::BYTES => return Ok(Value::String(STANDARD.encode(gateway_bytes(&raw)?))),
        ty::BOOL => {
            return go_compat_strconv::parse_bool(&raw)
                .map(Value::Bool)
                .map_err(|err| err.to_string());
        }
        ty::INT32 | ty::SINT32 | ty::SFIXED32 => return Ok(Value::from(signed(32)?)),
        ty::INT64 | ty::SINT64 | ty::SFIXED64 => return Ok(Value::String(signed(64)?.to_string())),
        ty::UINT32 | ty::FIXED32 => return Ok(Value::from(unsigned(32)?)),
        ty::UINT64 | ty::FIXED64 => return Ok(Value::String(unsigned(64)?.to_string())),
        _ => {}
    }
    let text = String::from_utf8_lossy(&raw);
    let value = text.as_ref();
    Ok(match field.ty {
        ty::DOUBLE | ty::FLOAT => value
            .parse::<f64>()
            .map_or_else(|_| Value::String(value.to_owned()), |n| json!(n)),
        ty::ENUM
            if NUMERIC_OR_NAMED_ENUM_PACKAGES
                .iter()
                .any(|p| msg.starts_with(p)) =>
        {
            value
                .parse::<i64>()
                .map_or_else(|_| Value::String(value.to_owned()), |number| json!(number))
        }
        ty::ENUM if NUMERIC_ENUM_PACKAGES.iter().any(|p| msg.starts_with(p)) => {
            let n: i64 = value
                .parse()
                .map_err(|_| format!("strconv.ParseInt: parsing {value:?}: invalid syntax"))?;
            json!(n)
        }
        _ => Value::String(value.to_owned()),
    })
}

/// Sets `path` (dotted field names) in `obj` per the schema of `msg`.
fn set_field(
    obj: &mut Map<String, Value>,
    msg: &str,
    path: &[&str],
    value: &str,
) -> Result<(), String> {
    set_field_as(obj, msg, path, value, false)
}

// Walk the descriptor once, retaining the complete path for gateway diagnostics.
fn set_field_as(
    mut obj: &mut Map<String, Value>,
    mut msg: &str,
    path: &[&str],
    value: &str,
    path_param: bool,
) -> Result<(), String> {
    for (index, name) in path.iter().enumerate() {
        let Some(field) = services::message(msg).and_then(|schema| schema.field(name)) else {
            // grpc-gateway ignores unknown query keys at any depth.
            return Ok(());
        };
        let Some(next) = path.get(index + 1) else {
            return set_leaf(obj, msg, field, value, path_param);
        };
        if field.repeated || field.ty == ty::BYTES {
            return Err(format!("unexpected repeated field in {}", path.join(".")));
        }
        if field.ty != ty::MESSAGE {
            return Err(format!(
                "unexpected nested field {next} in {}",
                path[..=index].join(".")
            ));
        }
        let entry = obj
            .entry(field.name)
            .or_insert_with(|| Value::Object(Map::new()));
        let Value::Object(inner) = entry else {
            return Err(format!(
                "non-aggregate type in the mid of path: {}",
                path.join(".")
            ));
        };
        obj = inner;
        msg = field.type_name;
    }
    Ok(())
}

fn set_leaf(
    obj: &mut Map<String, Value>,
    msg: &str,
    field: &services::Field,
    value: &str,
    path_param: bool,
) -> Result<(), String> {
    let key = field.name.to_owned();
    if path_param && field.repeated {
        let values = value
            .split(',')
            .map(|part| param_value(msg, field, part))
            .collect::<Result<Vec<_>, _>>()?;
        obj.insert(key, Value::Array(values));
        return Ok(());
    }
    // PopulateQueryParameters takes the first value of a scalar key.
    if !path_param && !field.repeated && obj.contains_key(&key) {
        return Ok(());
    }
    let parsed = param_value(msg, field, value)?;
    if field.repeated {
        match obj.entry(key).or_insert_with(|| Value::Array(Vec::new())) {
            Value::Array(items) => items.push(parsed),
            other => *other = Value::Array(vec![parsed]),
        }
    } else {
        obj.insert(key, parsed);
    }
    Ok(())
}

// Gogo JSONPb uses encoding/json for a byte slice. Its strings use
// only the standard alphabet. Arrays can also represent byte slices.
fn body_bytes(value: &mut Value) -> Result<(), String> {
    let bytes = if let Value::String(text) = value {
        go_compat_base64::STD
            .decode(text.as_bytes())
            .map_err(|failure| failure.to_string())?
    } else {
        use cosmos_sdk_json::decode;
        let raw = value.take().to_string();
        decode::bytes_value(&decode::parse(raw.as_bytes())?)?.unwrap_or_default()
    };
    *value = Value::String(STANDARD.encode(bytes));
    Ok(())
}

// JSONPb chooses the JSON spelling before decoding its value and walks
// fields in descriptor order. Unknown fields and nulls leave the defaults.
fn normalize_body(msg: &str, obj: &mut Map<String, Value>) -> Result<(), String> {
    let is_any = msg == "google.protobuf.Any";
    let schema_name = if is_any {
        // Any inlines the packed message. Keep its discriminator for the
        // generated registry, which also diagnoses unknown type URLs.
        let Some(url) = obj.get("@type").and_then(Value::as_str) else {
            return Ok(());
        };
        url.rsplit('/').next().unwrap_or(url)
    } else {
        msg
    };
    // Well-known types can have a custom JSON representation.
    if schema_name.starts_with("google.protobuf.") {
        return Ok(());
    }
    let Some(schema) = services::message(schema_name) else {
        return Ok(());
    };
    let mut raw = std::mem::take(obj);
    if is_any && let Some(url) = raw.remove("@type") {
        obj.insert("@type".to_owned(), url);
    }
    for field in schema.fields {
        let Some(mut value) = raw
            .remove(field.json_name)
            .or_else(|| raw.remove(field.name))
        else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let normalize = |item: &mut Value| match (field.ty, item) {
            (ty::BYTES, v) => body_bytes(v),
            (ty::MESSAGE, Value::Object(inner)) => normalize_body(field.type_name, inner),
            _ => Ok(()),
        };
        if field.repeated {
            if let Value::Array(items) = &mut value {
                items.iter_mut().try_for_each(normalize)?;
            }
        } else {
            normalize(&mut value)?;
        }
        obj.insert(field.name.to_owned(), value);
    }
    Ok(())
}

/// Handles one REST request.
pub fn handle(req: &Request<'_>, call: Call<'_>) -> Reply {
    handle_with_metadata(req, &mut |path, data, height| {
        call(path, data, height).map_err(|(code, message)| (code, message, None))
    })
    .reply
}

/// Handles one REST request while retaining metadata from failed handlers.
pub fn handle_with_metadata(req: &Request<'_>, call: CallWithMetadata<'_>) -> DetailedReply {
    let Some((method, rule, vars)) = route(req.method, req.path) else {
        return not_implemented().into();
    };
    // Go registers BroadcastTx directly on the gateway mux. Unlike app query
    // routes, it does not pass through the metadata-forwarding query handler.
    let forward_metadata = method.path != BROADCAST_TX;
    let mut obj = Map::new();
    if rule.body == "*" {
        match serde_json::from_slice::<Value>(req.body) {
            Ok(Value::Object(mut body)) => {
                if let Err(e) = normalize_body(method.input, &mut body) {
                    return error_reply(grpc_query::Code::InvalidArgument, &e).into();
                }
                obj = body;
            }
            Ok(Value::Null) => {}
            Ok(_) | Err(_) if req.body.is_empty() => {}
            Ok(_) => {
                return error_reply(grpc_query::Code::InvalidArgument, "unexpected request body")
                    .into();
            }
            Err(e) => {
                return error_reply(grpc_query::Code::InvalidArgument, &e.to_string()).into();
            }
        }
    }
    for (name, value) in &vars {
        let path: Vec<&str> = name.split('.').collect();
        if let Err(e) = set_field_as(&mut obj, method.input, &path, value, true) {
            return error_reply(
                grpc_query::Code::InvalidArgument,
                &format!("type mismatch, parameter: {name}, error: {e}"),
            )
            .into();
        }
    }
    if rule.body != "*" {
        for pair in req.query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let k = percent_decode(k, true);
            if vars.iter().any(|(n, _)| *n == k) {
                continue;
            }
            let v = gostr::from_go_vec(percent_decoded_bytes(v, true));
            let path: Vec<&str> = k.split('.').collect();
            if let Err(e) = set_field(&mut obj, method.input, &path, &v) {
                return error_reply(grpc_query::Code::InvalidArgument, &e).into();
            }
        }
    }
    let data = match celestia_proto::registry::json_to_any_value(
        &format!("/{}", method.input),
        Value::Object(obj),
    ) {
        Some(Ok(d)) => d,
        Some(Err(e)) => return error_reply(grpc_query::Code::InvalidArgument, &e).into(),
        None => return not_implemented().into(),
    };
    let height = match crate::parse_height(req.height) {
        Ok(h) => h,
        Err((c, m)) => return error_reply(c, &m).into(),
    };
    match call(method.path, &data, height) {
        Ok((bytes, height)) => {
            match celestia_proto::registry::any_value_to_json(
                &format!("/{}", method.output),
                &bytes,
            ) {
                Some(Ok(mut v)) => {
                    jsonpb::go_style(&mut v, method.output);
                    DetailedReply {
                        reply: Reply {
                            status: 200,
                            body: v,
                        },
                        metadata: ResponseMetadata {
                            content_type: forward_metadata && height >= 0,
                            height: (forward_metadata && height >= 0).then_some(height),
                        },
                        response_type: Some(method.output),
                        error: false,
                    }
                }
                Some(Err(e)) => error_reply(grpc_query::Code::Internal, &e).into(),
                None => error_reply(grpc_query::Code::Internal, "unknown response type").into(),
            }
        }
        Err((code, message, height)) => {
            let mut reply = DetailedReply::from(error_reply(code, &message));
            reply.metadata = ResponseMetadata {
                content_type: forward_metadata && height.is_some(),
                height: if forward_metadata { height } else { None },
            };
            reply
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message as _;

    fn broadcast_request(body: &[u8]) -> Request<'_> {
        Request {
            method: "POST",
            path: "/cosmos/tx/v1beta1/txs",
            query: "",
            height: None,
            body,
        }
    }

    #[test]
    fn broadcast_tx_success_does_not_forward_query_metadata() {
        let request = broadcast_request(br#"{"tx_bytes":"AQ==","mode":"BROADCAST_MODE_SYNC"}"#);
        let reply = handle_with_metadata(&request, &mut |path, _, _| {
            assert_eq!(path, BROADCAST_TX);
            Ok((
                celestia_proto::cosmos::tx::v1beta1::BroadcastTxResponse::default().encode_to_vec(),
                20,
            ))
        });

        assert_eq!(reply.reply.status, 200);
        assert_eq!(reply.metadata, ResponseMetadata::default());
    }

    #[test]
    fn broadcast_tx_error_does_not_forward_query_metadata() {
        let request = broadcast_request(br#"{"tx_bytes":"AQ==","mode":"BROADCAST_MODE_SYNC"}"#);
        let reply = handle_with_metadata(&request, &mut |path, _, _| {
            assert_eq!(path, BROADCAST_TX);
            Err((
                grpc_query::Code::InvalidArgument,
                "rejected".to_owned(),
                Some(20),
            ))
        });

        assert_eq!(reply.reply.status, 400);
        assert_eq!(reply.metadata, ResponseMetadata::default());
    }

    #[test]
    fn ordinary_query_still_forwards_metadata() {
        let request = Request {
            method: "GET",
            path: "/cosmos/bank/v1beta1/params",
            query: "",
            height: None,
            body: &[],
        };
        let reply = handle_with_metadata(&request, &mut |path, _, _| {
            assert_eq!(path, "/cosmos.bank.v1beta1.Query/Params");
            Ok((
                celestia_proto::cosmos::bank::v1beta1::QueryParamsResponse::default()
                    .encode_to_vec(),
                20,
            ))
        });

        assert_eq!(reply.reply.status, 200);
        assert_eq!(
            reply.metadata,
            ResponseMetadata {
                content_type: true,
                height: Some(20),
            }
        );
    }

    #[test]
    fn response_json_preserves_valid_reserved_unicode_after_invalid_bytes() {
        use celestia_proto::cosmos::gov::v1::{Proposal, QueryProposalsResponse};

        let request = Request {
            method: "GET",
            path: "/cosmos/gov/v1/proposals",
            query: "proposal_status=PROPOSAL_STATUS_UNSPECIFIED",
            height: None,
            body: &[],
        };
        let summary = gostr::from_go_bytes(b"bad \x80 \xf4\x8f\xbe\x80").into_owned();
        let reply = handle_with_metadata(&request, &mut |path, _, _| {
            assert_eq!(path, "/cosmos.gov.v1.Query/Proposals");
            Ok((
                QueryProposalsResponse {
                    proposals: vec![Proposal {
                        summary: summary.clone(),
                        ..Default::default()
                    }],
                    pagination: None,
                }
                .encode_to_vec(),
                20,
            ))
        });
        let body: Value = serde_json::from_slice(&crate::reply_body_bytes(&reply)).unwrap();
        assert_eq!(body["proposals"][0]["summary"], "bad \u{fffd} \u{10ff80}");
    }

    #[test]
    fn routes_from_bindings() {
        let (m, _, vars) =
            route("GET", "/cosmos/bank/v1beta1/balances/celestia1abc/by_denom").unwrap();
        assert_eq!(m.path, "/cosmos.bank.v1beta1.Query/Balance");
        assert_eq!(
            vars,
            vec![("address".to_owned(), "celestia1abc".to_owned())]
        );
        // An encoded slash is decoded before matching (Go's mux sees the
        // decoded path), so a single-segment variable does not match.
        assert!(route("GET", "/cosmos/bank/v1beta1/denoms_metadata/ibc%2FABC").is_none());
        let (m, _, vars) = route("GET", "/ibc/apps/transfer/v1/denom_traces/a/b").unwrap();
        assert_eq!(m.path, "/ibc.applications.transfer.v1.Query/DenomTrace");
        assert_eq!(vars[0].1, "a/b");
        assert!(route("GET", "/cosmos/mint/v1beta1/params").is_none());
    }

    #[test]
    fn go_base64_errors() {
        assert_eq!(gateway_bytes(b"AAEC").unwrap(), vec![0, 1, 2]);
        assert_eq!(gateway_bytes(b"AQ==").unwrap(), vec![1]);
        assert_eq!(
            gateway_bytes(b"celestia10d07y265gmmuvt4z0w9aw880jnsr700jtgz4v7").unwrap_err(),
            "illegal base64 data at input byte 44"
        );
    }

    // Both query alphabets must reach the bank handler with the same binary key.
    #[test]
    fn go_decoder_gateway_passes_decoded_query_bytes_to_the_handler() {
        use celestia_proto::cosmos::bank::v1beta1::{
            QueryAllBalancesRequest, QueryAllBalancesResponse,
        };
        for query in ["pagination.key=%2B%2F9%3D", "pagination.key=-%0A_9%3D"] {
            let request = Request {
                method: "GET",
                path: "/cosmos/bank/v1beta1/balances/osmo1test",
                query,
                height: None,
                body: &[],
            };
            let reply = handle(&request, &mut |_, data, _| {
                let parsed = QueryAllBalancesRequest::decode(data).unwrap();
                assert_eq!(parsed.pagination.unwrap().key, [251, 255]);
                Ok((QueryAllBalancesResponse::default().encode_to_vec(), 20))
            });
            assert_eq!(reply.status, 200, "{reply:?}");
        }
    }

    // The gateway preserves bytes when a client wraps a padded transaction.
    #[test]
    fn go_decoder_body_passes_noncanonical_pad_bits_to_the_handler() {
        use celestia_proto::cosmos::tx::v1beta1::{BroadcastTxRequest, BroadcastTxResponse};
        let req = broadcast_request(br#"{"tx_bytes":"Z\rh=\n=","mode":"BROADCAST_MODE_SYNC"}"#);
        let reply = handle(&req, &mut |path, data, _| {
            assert_eq!(path, BROADCAST_TX);
            let parsed = BroadcastTxRequest::decode(data).unwrap();
            assert_eq!(parsed.tx_bytes, b"f");
            Ok((BroadcastTxResponse::default().encode_to_vec(), 20))
        });
        assert_eq!(reply.status, 200, "{reply:?}");
    }

    // JSONPb body bytes accept numeric arrays and reject the query-only URL alphabet.
    #[test]
    fn jsonpb_bytes_accept_arrays_and_only_standard_base64() {
        use celestia_proto::cosmos::tx::v1beta1::BroadcastTxRequest;
        let req = broadcast_request(br#"{"tx_bytes":[1,2,3]}"#);
        let reply = handle(&req, &mut |_, data, _| {
            assert_eq!(
                BroadcastTxRequest::decode(data).unwrap().tx_bytes,
                [1, 2, 3]
            );
            Ok((Vec::new(), 20))
        });
        assert_eq!(reply.status, 200);
        for (body, offset) in [
            (r#"{"tx_bytes":"-_8="}"#, 0),
            (r#"{"tx_bytes":"AQ"}"#, 0),
            (r#"{"tx_bytes":"AQ=Z"}"#, 2),
        ] {
            let req = broadcast_request(body.as_bytes());
            let reply = handle(&req, &mut |_, _, _| {
                panic!("invalid bytes reached dispatch")
            });
            assert_eq!(reply.status, 400);
            assert_eq!(
                reply.body["message"],
                format!("illegal base64 data at input byte {offset}")
            );
        }
    }

    #[test]
    fn request_body_bytes_use_go_base64_errors() {
        let reply = handle(
            &Request {
                method: "POST",
                path: "/cosmos/tx/v1beta1/txs",
                query: "",
                height: None,
                body: br#"{"tx_bytes":"%%%","mode":"BROADCAST_MODE_SYNC"}"#,
            },
            &mut |_, _, _| panic!("invalid bytes must fail before dispatch"),
        );
        assert_eq!(
            reply,
            Reply {
                status: 400,
                body: json!({
                    "code": 3,
                    "message": "illegal base64 data at input byte 0",
                    "details": []
                }),
            }
        );
    }

    fn balances_request(query: &str) -> Request<'_> {
        Request {
            method: "GET",
            path: "/cosmos/bank/v1beta1/balances/celestia1test",
            query,
            height: None,
            body: &[],
        }
    }

    // PopulateQueryParameters parses only the first occurrence of each scalar.
    #[test]
    fn gateway_boolean_syntax_and_repeated_values() {
        use celestia_proto::cosmos::bank::v1beta1::{
            QueryAllBalancesRequest, QueryAllBalancesResponse,
        };
        for (query, expected) in [
            ("resolve_denom=1", true),
            ("resolve_denom=T", true),
            ("resolve_denom=True", true),
            ("resolve_denom=TRUE&resolve_denom=yes", true),
            ("resolve_denom=f&resolve_denom=true", false),
            ("resolve_denom=0&pagination.unknown=x", false),
        ] {
            let reply = handle(&balances_request(query), &mut |_, data, _| {
                let request = QueryAllBalancesRequest::decode(data).unwrap();
                assert_eq!(request.resolve_denom, expected);
                Ok((QueryAllBalancesResponse::default().encode_to_vec(), 20))
            });
            assert_eq!(reply.status, 200, "{query}: {reply:?}");
        }
    }

    // Go rejects a nested scalar before dispatch and preserves the full dotted path.
    #[test]
    fn gateway_query_errors_keep_the_invalid_path_or_value() {
        for (query, message) in [
            (
                "pagination.limit.foo=x",
                "unexpected nested field foo in pagination.limit",
            ),
            (
                "pagination.key.index=0",
                "unexpected repeated field in pagination.key.index",
            ),
            (
                "resolve_denom=yes&resolve_denom=true",
                r#"strconv.ParseBool: parsing "yes": invalid syntax"#,
            ),
            (
                "resolve_denom=%FF",
                r#"strconv.ParseBool: parsing "\xff": invalid syntax"#,
            ),
        ] {
            let reply = handle(&balances_request(query), &mut |_, _, _| {
                panic!("invalid query reached the handler")
            });
            assert_eq!(reply.status, 400);
            assert_eq!(reply.body["message"], message);
        }
    }

    // JSONPb prefers the JSON name in either order, including when its value is null.
    #[test]
    fn gateway_body_uses_json_name_before_decoding_the_value() {
        use celestia_proto::cosmos::tx::v1beta1::{BroadcastTxRequest, BroadcastTxResponse};
        for (body, expected) in [
            (r#"{"tx_bytes":"AQ==","txBytes":"Ag=="}"#, &[2][..]),
            (r#"{"txBytes":"Ag==","tx_bytes":"invalid"}"#, &[2][..]),
            (r#"{"txBytes":null,"tx_bytes":"AQ=="}"#, &[][..]),
            (r#"{"mode":null,"extra":{"tx_bytes":"!"}}"#, &[][..]),
            ("null", &[][..]),
        ] {
            let reply = handle(&broadcast_request(body.as_bytes()), &mut |_, data, _| {
                let request = BroadcastTxRequest::decode(data).unwrap();
                assert_eq!(request.tx_bytes, expected);
                assert_eq!(request.mode, 0);
                Ok((BroadcastTxResponse::default().encode_to_vec(), 20))
            });
            assert_eq!(reply.status, 200, "{body}: {reply:?}");
        }
    }

    // JSONPb ignores unknown members and leaves null scalars at their defaults.
    #[test]
    fn gateway_body_normalizes_nested_messages() {
        let mut body = json!({
            "pagination": {"limit":null, "unknown":true, "key":"Z\rh=\n=", "countTotal":true},
            "resolve_denom":null, "unknown":12
        });
        normalize_body(
            "cosmos.bank.v1beta1.QueryAllBalancesRequest",
            body.as_object_mut().unwrap(),
        )
        .unwrap();
        assert_eq!(
            body,
            json!({"pagination":{"key":"Zg==", "count_total":true}})
        );
    }

    // An inline Any keeps its discriminator and uses the packed message's schema.
    #[test]
    fn gateway_body_preserves_packed_messages() {
        use celestia_proto::cosmos::bank::v1beta1::MsgSend;
        let url = "/cosmos.bank.v1beta1.MsgSend";
        let mut body = json!({"@type":url, "fromAddress":"from", "to_address":"to", "other":7});
        normalize_body("google.protobuf.Any", body.as_object_mut().unwrap()).unwrap();
        let any: celestia_proto::any::Any = serde_json::from_value(body).unwrap();
        assert_eq!(any.type_url, url);
        let msg = MsgSend::decode(any.value.as_slice()).unwrap();
        assert_eq!(msg.from_address, "from");
        assert_eq!(msg.to_address, "to");
    }

    #[test]
    fn query_params_follow_the_schema() {
        let mut obj = Map::new();
        let msg = "cosmos.bank.v1beta1.QueryAllBalancesRequest";
        set_field(&mut obj, msg, &["pagination", "limit"], "2").unwrap();
        set_field(&mut obj, msg, &["pagination", "count_total"], "true").unwrap();
        set_field(&mut obj, msg, &["resolveDenom"], "true").unwrap();
        set_field(&mut obj, msg, &["nope"], "x").unwrap();
        assert_eq!(
            Value::Object(obj),
            json!({"pagination": {"limit": "2", "count_total": true}, "resolve_denom": true})
        );
    }

    /// grpc-gateway parses before marshaling the typed protobuf request.
    #[test]
    fn proposal_paths_use_the_gateway_integer_base() {
        let msg = "cosmos.gov.v1.QueryProposalRequest";
        let field = services::message(msg)
            .unwrap()
            .field("proposal_id")
            .unwrap();
        for (raw, decimal) in [
            ("0x2a", "42"),
            ("0b1010", "10"),
            ("042", "34"),
            ("1_000", "1000"),
        ] {
            assert_eq!(param_value(msg, field, raw), Ok(json!(decimal)));
        }
        assert_eq!(
            param_value(msg, field, "08"),
            Err(r#"strconv.ParseUint: parsing "08": invalid syntax"#.into())
        );
        assert_eq!(
            param_value(msg, field, "18446744073709551616x"),
            Err(r#"strconv.ParseUint: parsing "18446744073709551616x": value out of range"#.into())
        );
        let msg = "cosmos.bank.v1beta1.QueryAllBalancesRequest";
        let mut obj = Map::new();
        set_field(&mut obj, msg, &["pagination", "limit"], "010").unwrap();
        set_field(&mut obj, msg, &["pagination", "limit"], "0x20").unwrap();
        assert_eq!(obj["pagination"]["limit"], "8");
    }

    /// The IBC gateway splits path slices before converting each element.
    #[test]
    fn repeated_path_numbers_reach_the_protobuf_request() {
        use celestia_proto::ibc::core::channel::v1::QueryUnreceivedPacketsRequest;
        let request = Request {
            method: "GET",
            path: "/ibc/core/channel/v1/channels/channel-0/ports/transfer/packet_commitments/0x2a,042,1_000/unreceived_packets",
            query: "",
            height: None,
            body: &[],
        };
        let reply = handle(&request, &mut |path, bytes, _| {
            assert_eq!(path, "/ibc.core.channel.v1.Query/UnreceivedPackets");
            let parsed = QueryUnreceivedPacketsRequest::decode(bytes).unwrap();
            assert_eq!(parsed.packet_commitment_sequences, [42, 34, 1000]);
            Ok((Vec::new(), 1))
        });
        assert_eq!(reply.status, 200);
        let invalid = Request {
            path: "/ibc/core/channel/v1/channels/channel-0/ports/transfer/packet_commitments/1,08,/unreceived_packets",
            ..request
        };
        let reply = handle(&invalid, &mut |_, _, _| {
            panic!("invalid packet sequence reached dispatch")
        });
        assert_eq!(reply.status, 400);
        assert!(
            reply.body["message"]
                .as_str()
                .unwrap()
                .contains(r#"parsing "08": invalid syntax"#)
        );
    }

    /// Percent decoding preserves the raw Go string even for invalid UTF-8.
    #[test]
    fn numeric_path_errors_quote_the_original_bytes() {
        for (path, quoted) in [
            ("/cosmos/gov/v1/proposals/%FF", r#""\xff""#),
            ("/cosmos/gov/v1/proposals/%F4%8F%BF%BF", r#""\U0010ffff""#),
        ] {
            let request = Request {
                method: "GET",
                path,
                query: "",
                height: None,
                body: &[],
            };
            let reply = handle(&request, &mut |_, _, _| {
                panic!("invalid proposal ID reached dispatch")
            });
            assert_eq!(reply.status, 400);
            assert_eq!(
                reply.body["message"],
                format!(
                    "type mismatch, parameter: proposal_id, error: strconv.ParseUint: parsing {quoted}: invalid syntax"
                )
            );
        }
    }

    #[test]
    fn governance_v1_query_enum_accepts_number_and_name() {
        let msg = "cosmos.gov.v1.QueryProposalsRequest";
        let field = services::message(msg)
            .unwrap()
            .field("proposal_status")
            .unwrap();
        assert_eq!(param_value(msg, field, "2").unwrap(), json!(2));
        assert_eq!(
            param_value(msg, field, "PROPOSAL_STATUS_VOTING_PERIOD").unwrap(),
            json!("PROPOSAL_STATUS_VOTING_PERIOD")
        );
    }

    #[test]
    fn go_rest_height_boundaries() {
        check_go_rest_height_boundaries(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../conformance/mainnet-rpc/rest-boundaries/v10.5.0/rest-heights.json"
        )));
    }

    /// The same 42 cases recorded from the target oracle (celestia-app
    /// v11.0.0) by `rest-boundaries/record.sh`, at the same height 20.
    #[test]
    fn target_go_rest_height_boundaries() {
        check_go_rest_height_boundaries(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../conformance/mainnet-rpc/v11.0.0/rest-heights/rest-heights.json"
        )));
    }

    fn check_go_rest_height_boundaries(fixture: &str) {
        let fixture: Value = serde_json::from_str(fixture).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 42);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let heights = case["heights"].as_array().unwrap();
            // net/http trims optional whitespace and grpc-gateway ignores a
            // repeated metadata value rather than choosing one of them.
            let height =
                (heights.len() == 1).then(|| heights[0].as_str().unwrap().trim().to_owned());
            let expected_body = case["body"].as_str().unwrap();
            let expected_json: Value = serde_json::from_str(expected_body).unwrap();
            let expected_message = expected_json["message"].as_str().unwrap_or_default();
            let req = Request {
                method: "GET",
                path: case["path"].as_str().unwrap(),
                query: "",
                height: height.as_deref(),
                body: &[],
            };
            let mut calls = 0;
            let reply = handle_with_metadata(&req, &mut |path, _, requested_height| {
                calls += 1;
                let resolved_height = if requested_height == 0 {
                    20
                } else {
                    requested_height
                };
                if requested_height > 20 {
                    return Err((grpc_query::Code::Unknown, expected_message.to_owned(), None));
                }
                if path == "/cosmos.bank.v1beta1.Query/Params" {
                    let response = celestia_proto::cosmos::bank::v1beta1::QueryParamsResponse {
                        params: Some(celestia_proto::cosmos::bank::v1beta1::Params {
                            default_send_enabled: true,
                            ..Default::default()
                        }),
                    };
                    Ok((response.encode_to_vec(), resolved_height))
                } else {
                    Err((
                        grpc_query::Code::InvalidArgument,
                        expected_message.to_owned(),
                        Some(resolved_height),
                    ))
                }
            });
            assert_eq!(
                reply.reply.status,
                u16::try_from(case["status"].as_u64().unwrap()).unwrap(),
                "{name}"
            );
            assert_eq!(
                crate::reply_body_bytes(&reply),
                expected_body.as_bytes(),
                "{name}"
            );
            let grpc_headers: Vec<_> = case["headers"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|pair| {
                    let pair = pair.as_array().unwrap();
                    pair[0]
                        .as_str()
                        .unwrap()
                        .to_ascii_lowercase()
                        .starts_with("grpc-metadata-")
                        .then(|| {
                            (
                                pair[0].as_str().unwrap().to_ascii_lowercase(),
                                pair[1].as_str().unwrap().to_owned(),
                            )
                        })
                })
                .collect();
            assert_eq!(
                reply.metadata.content_type,
                grpc_headers
                    .iter()
                    .any(|(name, _)| name == "grpc-metadata-content-type"),
                "{name}"
            );
            assert_eq!(
                reply.metadata.height.map(|height| height.to_string()),
                grpc_headers
                    .iter()
                    .find(|(name, _)| name == "grpc-metadata-x-cosmos-block-height")
                    .map(|(_, value)| value.clone()),
                "{name}"
            );
            if name.starts_with("unknown:") {
                assert_eq!(calls, 0, "unknown routes must precede height parsing");
            }
        }
    }
}
