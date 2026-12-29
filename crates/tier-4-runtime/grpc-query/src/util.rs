//! Shared helpers: Go-exact address codecs, denoms, store decoding.

use celestia_proto::cosmos::base::query::v1beta1::PageResponse;
use prost::Message;
use sdk::Context;

use crate::error::{QResult, QueryError, invalid_arg};

/// Account address prefix of the chain ([`sdk::address::prefixes`]).
#[must_use]
pub fn acc() -> &'static str {
    sdk::address::prefixes().acc
}

/// Validator operator prefix.
#[must_use]
pub fn valoper() -> &'static str {
    sdk::address::prefixes().valoper
}

/// Consensus address prefix.
#[must_use]
pub fn valcons() -> &'static str {
    sdk::address::prefixes().valcons
}

/// `bech32.DecodeAndConvert` (cosmos btcutil v1.0.5, limit 1023) with Go's
/// error strings.
pub fn bech32_decode(input: &str) -> Result<(String, Vec<u8>), String> {
    encoding::bech32::decode_and_convert(input)
}

// A Go decoding failure is a plain query error. The auth prefix and
// default length checks return registered SDK errors.
fn address_error(err: sdk::SdkError) -> QueryError {
    if err.codespace == "undefined" {
        QueryError::Plain(err.log)
    } else {
        QueryError::Sdk(err)
    }
}

/// `address.Bech32Codec.StringToBytes` for `prefix`.
pub fn codec_to_bytes(s: &str, prefix: &str) -> QResult<Vec<u8>> {
    sdk::address::codec_to_bytes(s, prefix).map_err(address_error)
}

/// `sdk.VerifyAddressFormat`.
pub fn verify_address(bz: &[u8]) -> QResult<()> {
    sdk::address::verify_address_format(bz).map_err(QueryError::Sdk)
}

/// `sdk.AccAddressFromBech32` and `ValAddressFromBech32` keep their
/// original plain prefix error.
pub fn from_bech32_legacy(s: &str, prefix: &str) -> QResult<Vec<u8>> {
    sdk::address::from_bech32(s, prefix).map_err(address_error)
}

/// Bech32 string of `bz` (`""` for empty input).
#[must_use]
pub fn bech32(prefix: &str, bz: &[u8]) -> String {
    sdk::address::to_bech32(prefix, bz)
}

/// Go `hex.DecodeString` with its error strings.
pub fn go_hex_decode(s: &str) -> Result<Vec<u8>, String> {
    fn nib(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }
    let invalid = |c: u8| {
        let ch = char::from(c);
        let printed = if gostr::is_print(ch) {
            format!(" '{ch}'")
        } else {
            String::new()
        };
        format!("encoding/hex: invalid byte: U+{c:04X}{printed}")
    };
    let b = &gostr::to_go_bytes(s);
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut j = 1;
    while j < b.len() {
        let hi = nib(b[j - 1]).ok_or_else(|| invalid(b[j - 1]))?;
        let lo = nib(b[j]).ok_or_else(|| invalid(b[j]))?;
        out.push(hi << 4 | lo);
        j += 2;
    }
    if b.len() % 2 == 1 {
        if nib(b[j - 1]).is_none() {
            return Err(invalid(b[j - 1]));
        }
        return Err("encoding/hex: odd length hex string".into());
    }
    Ok(out)
}

/// `sdk.ValidateDenom` as a `codes.InvalidArgument` status.
pub fn validate_denom(denom: &str) -> QResult<()> {
    if sdk::coins::is_valid_denom(denom) {
        Ok(())
    } else {
        Err(invalid_arg(format!("invalid denom: {denom}")))
    }
}

/// Decodes a stored protobuf value (`cdc.MustUnmarshal`).
pub fn decode<M: Message + Default>(b: &[u8]) -> QResult<M> {
    M::decode(b).map_err(|e| QueryError::Plain(e.to_string()))
}

/// Reads and decodes `key` of `store`.
pub fn get<M: Message + Default>(
    ctx: &mut Context<'_>,
    store: &str,
    key: &[u8],
) -> QResult<Option<M>> {
    ctx.get(store, key)?.map(|b| decode(&b)).transpose()
}

/// `Some(page)` (Go always returns a non-nil page response).
#[must_use]
pub fn page(p: PageResponse) -> Option<PageResponse> {
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decoding errors remain plain, while verifier and codec errors
    /// retain their SDK codes and include the actual address length.
    #[test]
    fn address_queries_use_the_sdk_codec() -> Result<(), encoding::bech32::Error> {
        let other = encoding::bech32::encode("other", &[1; 20])?;
        assert!(matches!(
            from_bech32_legacy(&other, "cosmos"),
            Err(QueryError::Plain(_))
        ));
        let Err(QueryError::Sdk(prefix)) = codec_to_bytes(&other, "cosmos") else {
            panic!("expected an auth codec error");
        };
        assert_eq!(prefix.code, 35);
        let oversized = encoding::bech32::encode("cosmos", &[1; 256])?;
        for decode in [codec_to_bytes, from_bech32_legacy] {
            assert!(matches!(decode("", "cosmos"), Err(QueryError::Plain(_))));
            assert!(matches!(decode("abc", "cosmos"), Err(QueryError::Plain(_))));
            let Err(QueryError::Sdk(error)) = decode(&oversized, "cosmos") else {
                panic!("expected an SDK address error");
            };
            assert_eq!(error.code, 9);
            assert_eq!(
                error.log,
                "address max length is 255, got 256: unknown address"
            );
        }
        Ok(())
    }

    #[test]
    fn bech32_go_errors() {
        let ok = "celestia10d07y265gmmuvt4z0w9aw880jnsr700jtgz4v7";
        assert_eq!(
            bech32_decode(ok).unwrap().1,
            sdk::address::module_address("gov")
        );
        let bad = "celestia10d07y265gmmuvt4z0w9aw880jnsr700jtgz4v8";
        assert_eq!(
            bech32_decode(bad).unwrap_err(),
            "decoding bech32 failed: invalid checksum (expected tgz4v7 got tgz4v8)"
        );
        assert_eq!(
            bech32_decode("abc").unwrap_err(),
            "decoding bech32 failed: invalid bech32 string length 3"
        );
        assert_eq!(
            bech32_decode("celestia1Abcdefgh").unwrap_err(),
            "decoding bech32 failed: string not all lowercase or all uppercase"
        );
    }
}
