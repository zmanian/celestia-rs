//! History and store keys for the ICS-07 Tendermint light client.

use celestia_proto::ibc::core::client::v1::Height;

pub use cosmos_sdk_ibc::tendermint::{
    ConsensusUpdate, Delay, DelayError, KEY_ITERATE_CONSENSUS_STATE_PREFIX, client_key,
    header_time_in_order,
};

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

/// Read a relative iteration key with exactly one revision and height.
#[must_use]
pub fn height_from_iteration_key(key: &[u8]) -> Option<Height> {
    let h = cosmos_sdk_ibc::tendermint::height_from_iteration_key(key)?;
    Some(Height {
        revision_number: h.revision_number,
        revision_height: h.revision_height,
    })
}

/// Ordered metadata writes for a verified consensus state.
#[must_use]
pub fn consensus_metadata(
    height: &Height,
    processed_height: &Height,
    processed_ns: u64,
) -> [(Vec<u8>, Vec<u8>); 3] {
    cosmos_sdk_ibc::tendermint::consensus_metadata(
        crate::height::parts(height),
        crate::height::parts(processed_height),
        processed_ns,
    )
}

/// Classify the accepted header after any pruning required by the execution mode.
#[must_use]
pub fn consensus_update(latest: &Height, candidate: &Height, stored: bool) -> ConsensusUpdate {
    ConsensusUpdate::after_prune(
        crate::height::parts(latest),
        crate::height::parts(candidate),
        stored,
    )
}
