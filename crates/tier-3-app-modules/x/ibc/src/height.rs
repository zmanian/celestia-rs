//! `clienttypes.Height` helpers (`core/02-client/types/height.go`).

use celestia_proto::ibc::core::client::v1::Height;
use sdk::Result;

/// `Height.String()`.
#[must_use]
pub fn to_string(h: &Height) -> String {
    ibc_types::host::height_string(h)
}

/// `fmt`'s `%d` of a `Height`: `String()` is not used for `%d`, so the
/// struct's fields print as `{1 20}`.
#[must_use]
pub fn go_fmt_d(h: &Height) -> String {
    format!("{{{} {}}}", h.revision_number, h.revision_height)
}

pub use ibc_types::height::{cmp, gt, gte, is_zero, lt, lte, parts, timeout_elapsed};

/// `ParseHeight`.
pub fn parse(s: &str) -> Result<Height> {
    ibc_types::height::parse(s).map_err(|error| {
        let message = match error {
            ibc_types::height::HeightError::Format => format!("{error}. Got: {s}"),
            _ => error.to_string(),
        };
        crate::errors::ibc::invalid_height(message)
    })
}

/// `strconv.ParseUint(s, 10, 64)`.
#[must_use]
pub fn parse_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(n: u64, x: u64) -> Height {
        Height {
            revision_number: n,
            revision_height: x,
        }
    }

    #[test]
    fn compare_and_parse() {
        assert!(lt(&h(0, 9), &h(1, 1)));
        assert!(gt(&h(1, 10), &h(1, 9)));
        assert_eq!(parse("2-17").unwrap(), h(2, 17));
        assert!(parse("2-x").is_err());
        assert!(parse("2").is_err());
        assert!(parse("+1-2").is_err());
        assert_eq!(to_string(&h(1, 5)), "1-5");
        assert_eq!(go_fmt_d(&h(720, 1)), "{720 1}");
        assert!(timeout_elapsed(&h(1, 5), 0, &h(1, 5), 0));
        assert!(!timeout_elapsed(&h(0, 0), 0, &h(1, 5), 99));
        assert!(timeout_elapsed(&h(0, 0), 10, &h(1, 5), 10));
    }
}
