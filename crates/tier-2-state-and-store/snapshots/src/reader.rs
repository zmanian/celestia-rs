//! Preserve the snapshot manager's ABCI error categories at the SDK boundary.

use std::path::Path;

use super::{Error, METADATA_BYTES_MAX, Result, Snapshot, WireError};

impl From<WireError> for Error {
    fn from(error: WireError) -> Self {
        match error {
            WireError::UnknownFormat(format) => Self::UnknownFormat(format),
            WireError::InvalidMetadata(detail) => Self::InvalidMetadata(detail),
            WireError::ChunkHashMismatch(index) => Self::ChunkHashMismatch(index),
            WireError::Decode(detail) => Self::Decode(detail),
            WireError::Io(error) => Self::Io(error),
        }
    }
}

pub(super) fn read_descriptor(path: &Path) -> Result<Snapshot> {
    Ok(Snapshot::read_descriptor(path, METADATA_BYTES_MAX)?)
}
