//! ICS-20 wire identifiers, store keys and denomination traces.

use celestia_proto::ibc::applications::transfer::v1::DenomTrace;

pub use cosmos_sdk_ibc::transfer::{
    DENOM_PREFIX, DENOM_TRACE_KEY, KEY_TOTAL_ESCROW_PREFIX, PARAMS_KEY, PORT_ID, PORT_KEY, Trace,
    VERSION, escrow_address, is_valid_channel_id, receiver_chain_is_source, sender_chain_is_source,
    total_escrow_for_denom_key,
};

/// Celestia's ibc-go v8 treats client IDs as part of the base denomination.
#[must_use]
pub fn split_denom(raw: &str) -> Trace<'_> {
    cosmos_sdk_ibc::IbcGo::V8.parse_denom(raw)
}

/// Complete trace path, including any slashes in the base denom.
#[must_use]
pub fn full_denom_path(t: &DenomTrace) -> String {
    cosmos_sdk_ibc::transfer::full_denom_path(&t.path, &t.base_denom)
}

/// SHA-256 of the full denomination path.
#[must_use]
pub fn denom_trace_hash(t: &DenomTrace) -> [u8; 32] {
    cosmos_sdk_ibc::transfer::denom_trace_hash(&t.path, &t.base_denom)
}

/// Local base denomination or uppercase IBC voucher.
#[must_use]
pub fn ibc_denom(t: &DenomTrace) -> String {
    cosmos_sdk_ibc::transfer::ibc_denom(&t.path, &t.base_denom)
}
