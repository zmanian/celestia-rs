//! The registry of another chain in place of Celestia's. In a process of its
//! own, as it is replaced once.
#![allow(clippy::unwrap_used, reason = "tests fail by panicking")]
#![allow(deprecated, reason = "a chain has to decode it")]

use celestia_proto::Any;
use celestia_proto::cosmos::authz::v1beta1::MsgExec;
use celestia_proto::cosmos::bank::v1beta1::MsgSend;
use celestia_proto::cosmos::gov::v1::MsgSubmitProposal;
use celestia_proto::cosmos::tx::v1beta1::{AuthInfo, Fee, TxBody, TxRaw};
use celestia_proto::extension::{RegisteredType, replace_registry};
use celestia_proto::ibc::core::connection::v1::MsgConnectionOpenAck;
use prost::{Message, Name};

const MSG: &str = "cosmos.base.v1beta1.Msg";
/// Celestia has it too, but it is no stub there.
const STUB: &str = "/cosmos.bank.v1beta1.MsgMultiSend";

fn registered(type_url: &str, interfaces: &[&str]) -> RegisteredType {
    RegisteredType {
        type_url: type_url.into(),
        interfaces: interfaces.iter().map(|&name| name.into()).collect(),
        ignores_bytes: type_url == STUB,
        unpacks_interfaces: type_url == "/cosmos.authz.v1beta1.MsgExec",
    }
}

fn exec(message: Any) -> Any {
    Any::pack(&MsgExec {
        grantee: "a".into(),
        msgs: vec![message],
    })
}

fn decode(message: Any) -> Result<(), String> {
    let body = TxBody {
        messages: vec![message],
        ..TxBody::default()
    };
    let auth = AuthInfo {
        fee: Some(Fee::default()),
        ..AuthInfo::default()
    };
    let tx = TxRaw {
        body_bytes: body.encode_to_vec(),
        auth_info_bytes: auth.encode_to_vec(),
        signatures: vec![],
    };
    let decoded = txdecode::default_tx_decode(&tx.encode_to_vec());
    decoded.map(|_| ()).map_err(|e| e.log)
}

/// A replacement registry governs nested messages as well as the top level.
#[test]
fn a_program_can_replace_the_registry() {
    let types = vec![
        registered("/cosmos.bank.v1beta1.MsgSend", &[MSG]),
        registered("/cosmos.authz.v1beta1.MsgExec", &[MSG]),
        registered("/ibc.core.connection.v1.MsgConnectionOpenAck", &[MSG]),
        registered("/cosmos.gov.v1.MsgSubmitProposal", &[MSG]),
        registered(STUB, &[MSG]),
        registered("/cosmos.crypto.secp256k1.PubKey", &["cosmos.crypto.PubKey"]),
    ];
    let missing = registered("/cosmos.bank.v1beta1.Missing", &[MSG]);
    replace_registry(vec![missing]).unwrap_err();
    replace_registry(types.clone()).unwrap();
    replace_registry(types).unwrap();
    replace_registry(vec![]).unwrap_err();

    let send = Any::pack(&MsgSend::default());
    decode(send.clone()).unwrap();
    decode(exec(send)).unwrap();

    // Of Celestia's registry, but not of this one.
    let other = Any {
        type_url: "/celestia.blob.v1.MsgPayForBlobs".into(),
        value: vec![],
    };
    assert!(
        decode(other.clone())
            .unwrap_err()
            .contains("unable to resolve")
    );
    assert!(
        decode(exec(other))
            .unwrap_err()
            .contains("unable to resolve")
    );

    // This type is no message.
    let key = Any {
        type_url: "/cosmos.crypto.secp256k1.PubKey".into(),
        value: vec![],
    };
    assert!(
        decode(exec(key.clone()))
            .unwrap_err()
            .contains("no concrete type")
    );

    // Its Go type does not look at what it has.
    let ack = MsgConnectionOpenAck {
        client_state: Some(key),
        ..MsgConnectionOpenAck::default()
    };
    decode(Any::pack(&ack)).unwrap();

    // The fifth byte ends a field that is not there.
    let stub = Any {
        type_url: STUB.into(),
        value: vec![0x0a, 0x02, 0x0a, 0x01, 0x07],
    };
    txdecode::unpack_cosmos_tx_msgs(&[exec(stub.clone())]).unwrap();
    txdecode::unpack_cosmos_tx_msgs(&[stub]).unwrap();

    check_empty_proof_encoding();
}

fn check_empty_proof_encoding() {
    // Go tells empty bytes from none. Handlers see that, but nothing stores it.
    let empty_proof = [0x32, 0x00];
    let has_empty_proof = |any: &Any| any.value.windows(2).any(|part| part == empty_proof);
    let ack = Any {
        type_url: MsgConnectionOpenAck::type_url(),
        value: empty_proof.to_vec(),
    };
    let proposal = Any::pack(&MsgSubmitProposal {
        messages: vec![ack.clone()],
        ..MsgSubmitProposal::default()
    });
    for message in [&ack, &proposal] {
        let held = txdecode::prost_compatible_repacked(message).unwrap();
        assert!(has_empty_proof(&held));
    }
    assert!(!has_empty_proof(&txdecode::gogo_repack(&ack)));
}
