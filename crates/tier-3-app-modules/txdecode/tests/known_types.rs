//! Types that a program registers and that Celestia has only the messages of.
//! In a process of its own, as they are registered once.
#![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

use celestia_proto::Any;
use celestia_proto::cosmos::tx::v1beta1::{AuthInfo, Fee, TxBody, TxRaw};
use celestia_proto::extension::{KnownType, register_known};
use celestia_proto::ibc::core::client::v1::MsgUpdateClient;
use celestia_proto::ibc::lightclients::wasm::v1::{ClientMessage, ClientState};
use prost::Message;

const HEADER: &str = "/ibc.lightclients.tendermint.v1.Header";
const KNOWN: &[KnownType] = &[("/ibc.lightclients.wasm.v1.ClientMessage", HEADER)];

fn update_client(message: Any) -> Vec<u8> {
    let message = MsgUpdateClient {
        client_id: "08-wasm-0".into(),
        client_message: Some(message),
        signer: "celestia1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqzf30as".into(),
    };
    let body = TxBody {
        messages: vec![Any::pack(&message)],
        ..TxBody::default()
    };
    let auth = AuthInfo {
        fee: Some(Fee::default()),
        ..AuthInfo::default()
    };
    TxRaw {
        body_bytes: body.encode_to_vec(),
        auth_info_bytes: auth.encode_to_vec(),
        signatures: vec![],
    }
    .encode_to_vec()
}

/// Only registered client types are available to the decoder.
#[test]
fn decodes_registered_types_only() {
    register_known(&[("/ibc.lightclients.wasm.v1.Missing", HEADER)]).unwrap_err();
    register_known(KNOWN).unwrap();
    register_known(KNOWN).unwrap();
    register_known(&[("/ibc.lightclients.wasm.v1.ClientState", HEADER)]).unwrap_err();

    let registered = Any::pack(&ClientMessage { data: vec![1] });
    txdecode::default_tx_decode(&update_client(registered)).unwrap();
    let other = Any::pack(&ClientState::default());
    let error = txdecode::default_tx_decode(&update_client(other)).unwrap_err();
    assert!(error.to_string().contains("unable to resolve type URL"));
}
