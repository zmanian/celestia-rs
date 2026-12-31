//! ICS-04 packet and acknowledgement commitments.

use celestia_proto::ibc::core::channel::v1::Packet;

/// `CommitPacket`.
#[must_use]
pub fn commit_packet(p: &Packet) -> Vec<u8> {
    let timeout = p
        .timeout_height
        .as_ref()
        .map(crate::height::parts)
        .unwrap_or_default();
    cosmos_sdk_ibc::packet::commit_packet(p.timeout_timestamp, timeout, &p.data).to_vec()
}

/// SHA-256 commitment to the original acknowledgement bytes.
#[must_use]
pub fn commit_acknowledgement(data: &[u8]) -> Vec<u8> {
    cosmos_sdk_ibc::packet::commit_acknowledgement(data).to_vec()
}
