//! Packet message validation follows the ibc-go release of the calling app.
#![expect(clippy::unwrap_used, reason = "test code: failures panic")]

use celestia_proto::Any;
use celestia_proto::ibc::core::channel::v1::{MsgRecvPacket, Packet};
use x_ibc::{host::IbcGo, msgs};

fn receive(size: usize) -> Any {
    Any::pack(&MsgRecvPacket {
        packet: Some(Packet {
            source_port: "transfer".into(),
            source_channel: "channel-0".into(),
            destination_port: "transfer".into(),
            destination_channel: "channel-8".into(),
            data: vec![1; size],
            timeout_timestamp: 1,
            sequence: 1,
            ..Default::default()
        }),
        proof_commitment: vec![1],
        signer: x_auth::bech32(&[3; 20]).unwrap(),
        ..Default::default()
    })
}

// The same message can be valid on ibc-go v8 and exceed ibc-go v10's limit.
#[test]
fn payload_limit_follows_the_selected_host() {
    let at_limit = receive(262_144);
    let above_limit = receive(262_145);
    msgs::validate_basic_for(IbcGo::V10, &at_limit)
        .unwrap()
        .unwrap();
    msgs::validate_basic_for(IbcGo::V8, &above_limit)
        .unwrap()
        .unwrap();
    let error = msgs::validate_basic_for(IbcGo::V10, &above_limit)
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, 13);
    assert_eq!(
        error.log,
        "packet data bytes cannot exceed 262144 bytes: invalid packet"
    );
}
