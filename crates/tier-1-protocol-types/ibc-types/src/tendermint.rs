//! Store keys for the ICS-07 Tendermint light client.

use celestia_proto::ibc::core::client::v1::Height;

pub use cosmos_sdk_ibc::tendermint::{KEY_ITERATE_CONSENSUS_STATE_PREFIX, client_key};

/// Relative key of the consensus state.
#[must_use]
pub fn consensus_state_key(h: &Height) -> Vec<u8> {
    cosmos_sdk_ibc::tendermint::consensus_state_key(crate::height::parts(h))
}

/// Relative key for the host time at processing.
#[must_use]
pub fn processed_time_key(h: &Height) -> Vec<u8> {
    cosmos_sdk_ibc::tendermint::processed_time_key(crate::height::parts(h))
}

/// Relative key for the host height at processing.
#[must_use]
pub fn processed_height_key(h: &Height) -> Vec<u8> {
    cosmos_sdk_ibc::tendermint::processed_height_key(crate::height::parts(h))
}

/// Relative index key ordered by revision and height.
#[must_use]
pub fn iteration_key(h: &Height) -> Vec<u8> {
    cosmos_sdk_ibc::tendermint::iteration_key(crate::height::parts(h))
}
