//! The v10 allowlist cap applies before the shared wildcard and type checks.
#![expect(clippy::unwrap_used, reason = "test code: failures panic")]

use celestia_proto::Any;
use celestia_proto::ibc::core::client::v1::{MsgUpdateParams, Params};
use x_ibc::{host::IbcGo, msgs};

fn update(clients: &[String]) -> Any {
    Any::pack(&MsgUpdateParams {
        signer: x_auth::bech32(&[3; 20]).unwrap(),
        params: Some(Params {
            allowed_clients: clients.to_vec(),
        }),
    })
}

// Compare the selected host on the exact v10 boundary and on an update
// that is too long and also contains a misplaced wildcard.
#[test]
fn client_parameter_validation_follows_the_executing_ibc_release() {
    let mut clients: Vec<_> = (0..200).map(|i| format!("client-{i}")).collect();
    msgs::validate_basic_for(IbcGo::V10, &update(&clients))
        .unwrap()
        .unwrap();
    clients.push("client-200".into());
    msgs::validate_basic_for(IbcGo::V8, &update(&clients))
        .unwrap()
        .unwrap();
    let error = msgs::validate_basic_for(IbcGo::V10, &update(&clients))
        .unwrap()
        .unwrap_err();
    assert_eq!(
        error.log,
        "allowed clients length must not exceed 200 items"
    );
    clients[0] = "*".into();
    let error = msgs::validate_basic_for(IbcGo::V10, &update(&clients))
        .unwrap()
        .unwrap_err();
    assert_eq!(
        error.log,
        "allowed clients length must not exceed 200 items"
    );
    let error = msgs::validate_basic_for(IbcGo::V8, &update(&clients))
        .unwrap()
        .unwrap_err();
    assert!(error.log.contains("wildcard"));
}
