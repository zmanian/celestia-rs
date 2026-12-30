//! Go strings (arbitrary bytes) carried in Rust `String`s.
//!
//! A Go `string` is a byte sequence: gogoproto unmarshals a protobuf
//! `string` field without checking UTF-8, the state machine stores and
//! emits those bytes as they are, and `len` counts bytes. A Rust `String`
//! must hold UTF-8, so the protobuf crates (through `prost-gostr`) decode a
//! string field `b` to the *Go form* `E(b)` and encode `D(s)`:
//!
//! - every char of `b`'s valid UTF-8 runs is kept, except the 128 chars
//!   U+10FF80..=U+10FFFF (the reserved set R, private use / noncharacters);
//! - every byte of an invalid run, and every byte of the UTF-8 encoding of
//!   a char in R, becomes the R char `U+10FF00 + byte`.
//!
//! `D` maps each R char back to its byte and every other char to its
//! UTF-8, so `D(E(b)) == b` for all `b`, and `E(s) == s` for every valid
//! string without R chars (all practical input). Equality of Go strings is
//! equality of their Go forms. What differs from the Go bytes is the
//! encoded length (`go_len`), byte order between strings with invalid
//! bytes, and the text JSON encoders write ([`json_escape_invalid`]).
//! See `docs/adr/0005-go-strings.md`.

#[doc(inline)]
pub use go_compat_strings::*;
