//! Messages that another chain registers ([`celestia_proto::extension`]).

#![expect(clippy::unwrap_used, reason = "test code: failures fail the test")]

use std::sync::atomic::{AtomicUsize, Ordering};

use celestia_proto::cosmos::authz::v1beta1::{Grant, MsgGrant};
use celestia_proto::cosmos::tx::v1beta1::{AuthInfo, Fee, TxBody, TxRaw};
use celestia_proto::wire_table::{self, FieldInfo};
use celestia_proto::{Any, extension};
use prost::Message;
use prost_reflect::DescriptorPool;
use x_ante::signing::SignerData;
use x_ante::{aminojson, txview};

const PROTO: &str = r#"
syntax = "proto3";
package other.v1;

import "amino/amino.proto";
import "cosmos/base/v1beta1/coin.proto";
import "cosmos/msg/v1/msg.proto";
import "cosmos_proto/cosmos.proto";
import "gogoproto/gogo.proto";
import "google/protobuf/any.proto";

message MsgCall {
  option (cosmos.msg.v1.signer) = "sender";
  option (amino.name) = "other/MsgCall";
  string sender = 1;
  bytes call = 2 [ (amino.encoding) = "inline_json" ];
  repeated cosmos.base.v1beta1.Coin funds = 3 [
    (gogoproto.nullable) = false,
    (amino.dont_omitempty) = true,
    (amino.encoding) = "legacy_coins"
  ];
}

message NotSent { string sender = 1; }

message Data {
  option (cosmos_proto.implements_interface) = "cosmos.tx.v1beta1.TxExtensionOptionI";
  bytes data = 1;
}

message CallAuthorization {
  option (cosmos_proto.implements_interface) = "cosmos.authz.v1beta1.Authorization";
  option (amino.name) = "other/CallAuthorization";
  repeated Grant grants = 1 [ (gogoproto.nullable) = false ];
  message Grant {
    google.protobuf.Any limit = 1 [ (cosmos_proto.accepts_interface) = "other.v1.LimitI" ];
  }
}

message CallLimit {
  option (cosmos_proto.implements_interface) = "other.v1.LimitI";
  option (amino.name) = "other/CallLimit";
  uint64 calls = 1;
  uint64 left = 2;
}

message Node {
  option (cosmos.msg.v1.signer) = "name";
  Node next = 1;
  string name = 2;
}

message MsgBatch {
  option (cosmos.msg.v1.signer) = "lead";
  option (cosmos.msg.v1.signer) = "others";
  Node lead = 1;
  repeated Node others = 2;
}
"#;

/// The encoded descriptors of [`PROTO`] with `extra` at its end.
fn compile(extra: &str) -> Result<Vec<u8>, protox::Error> {
    // Tests run at the same time.
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../proto");
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("extension-{count}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("other.proto"), format!("{PROTO}{extra}")).unwrap();
    let includes = [
        dir,
        format!("{root}/cosmos-sdk").into(),
        format!("{root}/third_party").into(),
    ];
    let mut compiler = protox::Compiler::new(includes)?;
    compiler.include_imports(true).open_file("other.proto")?;
    Ok(compiler.encode_file_descriptor_set())
}

fn register(extra: &str) -> Result<(), String> {
    extension::register(compile(extra).unwrap().leak())
}

/// `MsgCall` in bytes, also with what no Celestia type can express.
fn call(json: &str) -> Vec<u8> {
    #[derive(Clone, PartialEq, prost::Message)]
    struct MsgCall {
        #[prost(string, tag = "1")]
        sender: String,
        #[prost(bytes = "vec", tag = "2")]
        call: Vec<u8>,
    }
    MsgCall {
        sender: x_auth::bech32(&[7; 20]).unwrap(),
        call: json.into(),
    }
    .encode_to_vec()
}

fn tx(type_url: &str, value: Vec<u8>) -> Vec<u8> {
    raw_tx(&TxBody {
        messages: vec![Any {
            type_url: type_url.into(),
            value,
        }],
        ..TxBody::default()
    })
}

fn raw_tx(body: &TxBody) -> Vec<u8> {
    let auth_info = AuthInfo {
        fee: Some(Fee::default()),
        ..AuthInfo::default()
    };
    TxRaw {
        body_bytes: body.encode_to_vec(),
        auth_info_bytes: auth_info.encode_to_vec(),
        signatures: vec![],
    }
    .encode_to_vec()
}

/// Only what implements the interface can be an extension option.
#[test]
fn registered_extension_options_are_decoded() {
    register("").unwrap();
    let decode = |type_url: &str| {
        let option = Any {
            type_url: type_url.into(),
            value: vec![0x0a, 1, 7],
        };
        txdecode::default_tx_decode(&raw_tx(&TxBody {
            non_critical_extension_options: vec![option],
            ..TxBody::default()
        }))
    };
    let decoded = decode("/other.v1.Data").unwrap_or_else(|e| panic!("{}", e.log));
    assert_eq!(decoded.body.non_critical_extension_options.len(), 1);
    for other in [
        "/other.v1.NotSent",
        "/other.v1.MsgCall",
        "/other.v1.Missing",
    ] {
        assert!(decode(other).is_err(), "{other}");
    }
    // It cannot be sent as a message.
    assert!(txdecode::default_tx_decode(&tx("/other.v1.Data", vec![])).is_err());
}

/// A grant can have a registered authorization, and that what implements the
/// interface that it names.
#[test]
fn registered_authorizations_are_decoded() {
    register("").unwrap();
    let any = |type_url: &str, value: Vec<u8>| Any {
        type_url: type_url.into(),
        value,
    };
    // Field 1 with a message in it.
    let within = |bytes: &[u8]| {
        let length = u8::try_from(bytes.len()).unwrap();
        assert!(length < 0x80);
        [&[0x0a, length], bytes].concat()
    };
    let grant = |authorization: Any| {
        MsgGrant {
            granter: x_auth::bech32(&[7; 20]).unwrap(),
            grantee: x_auth::bech32(&[8; 20]).unwrap(),
            grant: Some(Grant {
                authorization: Some(authorization),
                expiration: None,
            }),
        }
        .encode_to_vec()
    };
    let limited = |limit: Any| {
        let grants = within(&within(&limit.encode_to_vec()));
        grant(any("/other.v1.CallAuthorization", grants))
    };
    let decode =
        |value: Vec<u8>| txdecode::default_tx_decode(&tx("/cosmos.authz.v1beta1.MsgGrant", value));

    let decoded = decode(limited(any("/other.v1.CallLimit", vec![8, 3, 16, 2])));
    let decoded = decoded.unwrap_or_else(|e| panic!("{}", e.log));
    let data = SignerData {
        address: x_auth::bech32(&[7; 20]).unwrap(),
        chain_id: "other-1".into(),
        account_number: 1,
        sequence: 2,
        pub_key: Any::default(),
    };
    let doc = String::from_utf8(aminojson::sign_bytes(&data, &decoded).unwrap()).unwrap();
    let authorization = concat!(
        r#"{"type":"other/CallAuthorization","value":{"grants":[{"limit":"#,
        r#"{"type":"other/CallLimit","value":{"calls":"3","left":"2"}}}]}}"#
    );
    assert!(doc.contains(authorization), "{doc}");

    for other in [
        grant(any("/other.v1.CallLimit", vec![])),
        grant(any("/other.v1.Data", vec![])),
        limited(any("/other.v1.Data", vec![])),
        limited(any("/other.v1.CallAuthorization", vec![])),
        limited(any("/cosmos.authz.v1beta1.GenericAuthorization", vec![])),
        limited(any("/other.v1.CallLimit", vec![8])),
        // An unknown field.
        limited(any("/other.v1.CallLimit", vec![24, 1])),
    ] {
        assert!(decode(other).is_err());
    }

    // The limit's fields in another order are stored in the usual one.
    let sent = limited(any("/other.v1.CallLimit", vec![16, 2, 8, 3]));
    let repacked =
        txdecode::prost_compatible_repacked(&any("/cosmos.authz.v1beta1.MsgGrant", sent));
    let expected = limited(any("/other.v1.CallLimit", vec![8, 3, 16, 2]));
    assert_eq!(repacked.unwrap().value, expected);
}

/// A registered message goes through the decoder, the signer lookup and the
/// amino JSON encoder, each of which reads other tables.
#[test]
fn registered_messages_are_decoded_and_signed() {
    register("").unwrap();
    // Again is fine, but not something else.
    register("").unwrap();
    assert!(register("message More {}").is_err());

    let decoded = txdecode::default_tx_decode(&tx("/other.v1.MsgCall", call(r#"{"b":1,"a":2}"#)));
    let decoded = decoded.unwrap_or_else(|e| panic!("{}", e.log));
    assert_eq!(txview::signers(&decoded).unwrap(), [[7; 20]]);

    let data = SignerData {
        address: x_auth::bech32(&[7; 20]).unwrap(),
        chain_id: "other-1".into(),
        account_number: 1,
        sequence: 2,
        pub_key: Any::default(),
    };
    let doc = String::from_utf8(aminojson::sign_bytes(&data, &decoded).unwrap()).unwrap();
    let sender = x_auth::bech32(&[7; 20]).unwrap();
    let message = format!(
        r#""msgs":[{{"type":"other/MsgCall","value":{{"call":{{"a":2,"b":1}},"funds":[],"sender":"{sender}"}}}}]"#
    );
    assert!(doc.contains(&message), "{doc}");

    // Unknown fields, invalid UTF-8, and what is not a message or not known.
    let unknown = [call("{}"), vec![0x38, 1]].concat();
    for (type_url, value) in [
        ("/other.v1.MsgCall", unknown),
        ("/other.v1.MsgCall", vec![0x0a, 1, 0xff]),
        ("other.v1.MsgCall", call("{}")),
        ("/other.v1.NotSent", vec![]),
        ("/other.v1.MsgOther", vec![]),
    ] {
        let decoded = txdecode::default_tx_decode(&tx(type_url, value));
        let signers = decoded.and_then(|tx| txview::signers(&tx));
        assert!(signers.is_err(), "{type_url}");
    }
}

/// Messages that the tables cannot express fail at startup, not in a block.
#[test]
fn unsupported_messages_are_refused() {
    for (extra, problem) in [
        (
            r#"message MsgAny {
                option (cosmos.msg.v1.signer) = "sender";
                string sender = 1;
                Inner inner = 2;
                message Inner { google.protobuf.Any any = 1; }
            }"#,
            "other.v1.MsgAny: an Any is not supported in it",
        ),
        (
            r#"message AnyAuthorization {
                option (cosmos_proto.implements_interface) = "cosmos.authz.v1beta1.Authorization";
                google.protobuf.Any any = 1;
            }"#,
            "other.v1.AnyAuthorization: an Any is not supported in it",
        ),
        (
            r#"message MsgNumber {
                option (cosmos.msg.v1.signer) = "sender";
                uint64 sender = 1;
            }"#,
            "other.v1.MsgNumber: signer field sender is not supported",
        ),
        (
            "message WithMap { map<string, string> map = 1; }",
            "other.v1.WithMap.MapEntry: map fields are not supported",
        ),
    ] {
        assert_eq!(register(extra).unwrap_err(), problem);
    }
    assert!(extension::register(b"not descriptors").is_err());
}

/// What is derived from descriptors at run time is what `cargo xtask
/// gen-proto` writes.
#[test]
fn tables_agree_with_the_generated_ones() {
    type Row = ((u32, u8, &'static str, &'static str, i32), [bool; 5]);
    fn rows(fields: &[FieldInfo]) -> Vec<Row> {
        let row = |f: &FieldInfo| {
            (
                (f.number, f.ty, f.type_name, f.custom, f.oneof),
                [f.repeated, f.packed, f.std_time, f.std_duration, f.nullable],
            )
        };
        fields.iter().map(row).collect()
    }
    let pool = DescriptorPool::decode(compile("").unwrap().as_slice()).unwrap();
    let mut compared = 0;
    for pool in [&pool, x_ante::signing::pool()] {
        for derived in extension::message_infos(pool).unwrap() {
            let Some(generated) = wire_table::message(derived.name) else {
                continue;
            };
            // Its messages describe `.proto` files, and differ between
            // versions of protobuf.
            let descriptor = pool.get_message_by_name(derived.name).unwrap();
            if descriptor.parent_file().name() == "google/protobuf/descriptor.proto" {
                continue;
            }
            // xtask leaves out its field 4 (`CORE_ONLY_FIELDS`).
            if derived.name == "tendermint.crypto.PublicKey" {
                continue;
            }
            assert_eq!(derived.map_entry, generated.map_entry, "{}", derived.name);
            assert_eq!(
                rows(derived.fields),
                rows(generated.fields),
                "{}",
                derived.name
            );
            compared += 1;
        }
    }
    assert!(compared > 1000, "{compared}");
}

// Encode nested fields from the leaf out so each byte is written once.
fn nested(links: usize, leaf: &[u8]) -> Vec<u8> {
    let mut reversed: Vec<u8> = leaf.iter().rev().copied().collect();
    let mut prefix = Vec::new();
    for _ in 0..links {
        prefix.clear();
        prost::encode_length_delimiter(reversed.len(), &mut prefix).unwrap();
        reversed.extend(prefix.iter().rev());
        reversed.push(10);
    }
    reversed.reverse();
    reversed
}

/// Signer lookup accepts and validates registered payloads up to the Go limit.
#[test]
fn registered_payload_uses_the_dynamic_message_depth_budget() {
    use celestia_proto::signers::{Signer, get_signers_go, unpack_check};
    register("").unwrap();
    let url = "/other.v1.Node";
    let sender = x_auth::bech32(&[7; 20]).unwrap();
    let mut field = Vec::new();
    prost::encoding::string::encode(2, &sender, &mut field);
    let mut value = nested(128, &[]);
    value.extend_from_slice(&field);
    let decoded =
        txdecode::default_tx_decode(&tx(url, value)).unwrap_or_else(|e| panic!("{}", e.log));
    assert_eq!(txview::signers(&decoded).unwrap(), [[7; 20]]);

    // The Go decoder counts the root against the budget. The signer
    // follows the nested payload, which still needs full validation.
    let mut deepest = nested(9_999, &[]);
    deepest.extend_from_slice(&field);
    assert_eq!(
        get_signers_go(url, &deepest).unwrap().unwrap(),
        [Signer::Str(sender)]
    );
    assert!(unpack_check(url, &nested(10_000, &[])).is_err());
    assert!(unpack_check(url, &nested(9_999, &[18, 1, 0xff])).is_err());
    assert!(unpack_check(url, &nested(9_999, &[10, 1])).is_err());
}

/// The first signer spans two fields on the wire. The list follows it in option order.
#[test]
fn registered_signers_merge_messages_and_preserve_list_order() {
    use celestia_proto::signers::{Signer, get_signers_go};
    register("").unwrap();
    let mut value = Vec::new();
    let mut append = |tag, name: &str| {
        let mut field = nested(2, &[]);
        if !name.is_empty() {
            prost::encoding::string::encode(2, &name.to_owned(), &mut field);
        }
        prost::encoding::bytes::encode(tag, &field, &mut value);
    };
    append(2, "first");
    append(1, "lead");
    append(1, "");
    append(2, "last");
    let signers = get_signers_go("/other.v1.MsgBatch", &value)
        .unwrap()
        .unwrap();
    assert_eq!(
        signers,
        ["lead", "first", "last"].map(|name| Signer::Str(name.into()))
    );
}
