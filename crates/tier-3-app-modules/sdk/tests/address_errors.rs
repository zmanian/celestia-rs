//! Account errors that affect the ABCI result or are returned to a contract.

use sdk::{address, error::SdkError};

/// Only the default verifier attaches a Go source frame to these errors.
#[test]
fn verifier_keeps_the_address_error_frames() -> Result<(), encoding::bech32::Error> {
    for (size, line, text) in [
        (0, 173, "addresses cannot be empty: unknown address"),
        (
            256,
            177,
            "address max length is 255, got 256: unknown address",
        ),
    ] {
        let value = encoding::bech32::encode("celestia", &vec![1; size])?;
        let expected = SdkError::new("sdk", 9, text);
        assert_eq!(address::acc_from_bech32(&value), Err(expected.clone()));
        assert_eq!(address::acc_codec_to_bytes(&value), Err(expected));
        let frame = sdk::version::cosmos_sdk_frame(&format!("types/address.go:{line}"));
        assert_eq!(
            address::acc_from_bech32_go_v(&value),
            Err(format!("{text}{frame}"))
        );
    }
    Ok(())
}

/// A prefix mismatch belongs to different ABCI categories in the two APIs.
#[test]
fn decoder_and_auth_codec_preserve_categories() {
    let other = address::to_bech32("cosmos", &[7; 20]);
    let text = "invalid Bech32 prefix; expected celestia, got cosmos";
    assert_eq!(
        address::acc_from_bech32(&other),
        Err(SdkError::new("undefined", 1, text))
    );
    assert_eq!(address::acc_from_bech32_go_v(&other), Err(text.into()));
    let text =
        "hrp does not match bech32 prefix: expected 'celestia' got 'cosmos': internal logic error";
    assert_eq!(
        address::acc_codec_to_bytes(&other),
        Err(SdkError::new("sdk", 35, text))
    );
    let bad = gostr::from_go_bytes(b"osmo1\xffqqqqq");
    let text = "decoding bech32 failed: invalid character in string: 'ÿ'";
    assert_eq!(
        address::acc_codec_to_bytes(&bad),
        Err(SdkError::new("undefined", 1, text))
    );
}

/// The Go SDK update moves both wrapping sites down one line.
#[test]
fn v12_uses_the_sdk_codec_address_locations() -> Result<(), encoding::bech32::Error> {
    let prev = sdk::version::app_version();
    sdk::version::set_app_version(12);
    for (size, line) in [(0, 174), (256, 178)] {
        let address = encoding::bech32::encode("celestia", &vec![1; size])?;
        let plain = address::acc_from_bech32_go(&address).unwrap_err();
        let frame = format!(" [celestiaorg/cosmos-sdk@v0.53.11/types/address.go:{line}]");
        assert_eq!(address::acc_from_bech32_go_v(&address), Err(plain + &frame));
    }
    sdk::version::set_app_version(prev);
    Ok(())
}
