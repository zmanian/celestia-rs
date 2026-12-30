//! ICS-02 height ordering and ICS-04 timeout checks.

use celestia_proto::ibc::core::client::v1::Height;

pub use cosmos_sdk_ibc::HeightError;

/// Parse a host height with the ICS-02 decimal and separator rules.
///
/// # Errors
/// Returns the first format or component error reported by ibc-go.
pub fn parse(text: &str) -> Result<Height, HeightError> {
    let h = text.parse::<cosmos_sdk_ibc::Height>()?;
    Ok(Height {
        revision_number: h.revision_number,
        revision_height: h.revision_height,
    })
}

/// Project a protobuf height into the shared client operations.
#[must_use]
pub fn parts(h: &Height) -> cosmos_sdk_ibc::Height {
    cosmos_sdk_ibc::Height::new(h.revision_number, h.revision_height)
}

/// `Height.Compare` (revision number first).
#[must_use]
pub fn cmp(a: &Height, b: &Height) -> std::cmp::Ordering {
    parts(a).cmp(&parts(b))
}

/// `LT`.
#[must_use]
pub fn lt(a: &Height, b: &Height) -> bool {
    cmp(a, b).is_lt()
}

/// `LTE`.
#[must_use]
pub fn lte(a: &Height, b: &Height) -> bool {
    cmp(a, b).is_le()
}

/// `GT`.
#[must_use]
pub fn gt(a: &Height, b: &Height) -> bool {
    cmp(a, b).is_gt()
}

/// `GTE`.
#[must_use]
pub fn gte(a: &Height, b: &Height) -> bool {
    cmp(a, b).is_ge()
}

/// `IsZero`.
#[must_use]
pub fn is_zero(h: &Height) -> bool {
    parts(h).is_zero()
}

/// `Timeout.Elapsed` / packet timeout check: a zero height or timestamp
/// never times out; otherwise elapsed once `height >= timeout_height` or
/// `timestamp >= timeout_timestamp`.
#[must_use]
pub fn timeout_elapsed(
    timeout_height: &Height,
    timeout_timestamp: u64,
    height: &Height,
    timestamp: u64,
) -> bool {
    cosmos_sdk_ibc::packet::timeout_elapsed(
        parts(timeout_height),
        timeout_timestamp,
        parts(height),
        timestamp,
    )
}
