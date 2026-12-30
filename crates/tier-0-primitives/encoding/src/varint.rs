//! Tendermint-compatible varint helpers.

use go_compat_binary::{BufferTooSmall, DecodeError};
pub use go_compat_binary::{MAX_VARINT_LEN64, encoded_uvarint_len, encoded_varint_len};

/// Errors returned by canonical varint decoding and bounded-buffer writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The caller-provided output buffer is too small.
    #[error("buffer too small for varint: required {required} bytes, available {available}")]
    BufferTooSmall {
        /// Number of bytes required to encode the value.
        required: usize,
        /// Number of bytes available in the caller-provided buffer.
        available: usize,
    },
    /// The byte slice ended before a terminating byte was found.
    #[error("incomplete varint")]
    Incomplete,
    /// The encoded integer exceeds the 64-bit varint range.
    #[error("varint overflows 64-bit range")]
    Overflow,
    /// The byte sequence is valid LEB128 but not the shortest canonical form.
    #[error("non-canonical varint encoding")]
    NonCanonical,
}

impl From<BufferTooSmall> for Error {
    fn from(error: BufferTooSmall) -> Self {
        Self::BufferTooSmall {
            required: error.required,
            available: error.available,
        }
    }
}

/// Encode `value` as Go `binary.PutUvarint` bytes.
#[must_use]
pub fn encode_uvarint(value: u64) -> Vec<u8> {
    go_compat_binary::uvarint_bytes(value).collect()
}

/// Encode `value` as Go `binary.PutVarint` bytes.
#[must_use]
pub fn encode_varint(value: i64) -> Vec<u8> {
    go_compat_binary::varint_bytes(value).collect()
}

/// Encode `value` into `dst`, returning the number of bytes written.
pub fn put_uvarint(dst: &mut [u8], value: u64) -> Result<usize, Error> {
    go_compat_binary::put_uvarint(dst, value).map_err(Into::into)
}

/// Encode `value` into `dst`, returning the number of bytes written.
pub fn put_varint(dst: &mut [u8], value: i64) -> Result<usize, Error> {
    go_compat_binary::put_varint(dst, value).map_err(Into::into)
}

// This protocol requires minimal encodings and rejects a continuation
// in byte ten. Go's slice decoder accepts a wider set of inputs.
fn canonical<T: Copy>(
    src: &[u8],
    decode: impl FnOnce(&[u8]) -> Result<(T, usize), DecodeError>,
    encoded_len: impl FnOnce(T) -> usize,
) -> Result<(T, usize), Error> {
    match decode(&src[..src.len().min(MAX_VARINT_LEN64)]) {
        Ok((value, count)) if encoded_len(value) == count => Ok((value, count)),
        Ok(_) => Err(Error::NonCanonical),
        Err(DecodeError::Incomplete) if src.len() < MAX_VARINT_LEN64 => Err(Error::Incomplete),
        Err(_) => Err(Error::Overflow),
    }
}

/// Decode a canonical Go `binary.Uvarint` byte sequence.
pub fn decode_uvarint(src: &[u8]) -> Result<(u64, usize), Error> {
    canonical(src, go_compat_binary::uvarint, encoded_uvarint_len)
}

/// Decode a canonical Go `binary.Varint` byte sequence.
pub fn decode_varint(src: &[u8]) -> Result<(i64, usize), Error> {
    canonical(src, go_compat_binary::varint, encoded_varint_len)
}
