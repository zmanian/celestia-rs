//! ICS-24 host keys and identifier rules.

use celestia_proto::ibc::core::client::v1::Height;

pub use cosmos_sdk_ibc::IbcGo;
pub use cosmos_sdk_ibc::host::{
    CONNECTION_PARAMS_KEY, DEFAULT_MAX_CHARACTER_LENGTH, DEFAULT_MAX_PORT_CHARACTER_LENGTH,
    Identifier, KEY_CHANNEL_END_PREFIX, KEY_CHANNEL_PREFIX, KEY_CLIENT_STATE,
    KEY_CLIENT_STORE_PREFIX, KEY_CONNECTION_PREFIX, KEY_CONSENSUS_STATE_PREFIX,
    KEY_NEXT_SEQ_ACK_PREFIX, KEY_NEXT_SEQ_RECV_PREFIX, KEY_NEXT_SEQ_SEND_PREFIX,
    KEY_PACKET_ACK_PREFIX, KEY_PACKET_COMMITMENT_PREFIX, KEY_PACKET_RECEIPT_PREFIX,
    KEY_PORT_PREFIX, KEY_SEQUENCE_PREFIX, channel_capability_path, channel_key,
    client_connections_key, client_store_prefix, connection_key, full_client_state_key,
    is_valid_id, next_sequence_ack_key, next_sequence_recv_key, next_sequence_send_key,
    packet_acknowledgement_key, packet_commitment_key, packet_receipt_key, port_path,
    recv_start_sequence_key,
};

/// Canonical IBC height string.
#[must_use]
pub fn height_string(h: &Height) -> String {
    cosmos_sdk_ibc::host::height_string(crate::height::parts(h))
}

/// The full path of a consensus state in the IBC store.
#[must_use]
pub fn full_consensus_state_key(client_id: &str, height: &Height) -> Vec<u8> {
    cosmos_sdk_ibc::host::full_consensus_state_key(client_id, crate::height::parts(height))
}
