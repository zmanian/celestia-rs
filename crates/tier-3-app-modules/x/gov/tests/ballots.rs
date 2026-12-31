//! Both historical ValidateBasic and the v1 server use the same ordering
//! of ballot checks. Only the diagnostic spelling depends on the SDK.

use celestia_proto::cosmos::gov::v1::WeightedVoteOption;
use sdk::version::{CosmosSdk, SdkVersion};
use x_gov::msgs::validate_weighted_options;

// An invalid weight wins over duplication, which precedes the total check.
#[test]
fn ballot_diagnostics_follow_the_executing_sdk() -> sdk::Result<()> {
    let option = |choice, weight: &str| WeightedVoteOption {
        option: choice,
        weight: weight.to_owned(),
    };
    for (version, repeated) in [
        (CosmosSdk::V0_46, "Duplicated vote option"),
        (CosmosSdk::V0_52_12, "duplicated vote option"),
        (CosmosSdk::V0_53_11, "duplicated vote option"),
    ] {
        let sdk = SdkVersion::Celestia(version);
        validate_weighted_options(sdk, &[option(1, "0.5"), option(2, "0.50")], "null")?;
        let duplicate = [option(1, "1"), option(1, "0.5")];
        let err = validate_weighted_options(sdk, &duplicate, "null").unwrap_err();
        assert_eq!(err.codespace, "gov");
        assert_eq!(err.code, 7);
        assert_eq!(err.log, format!("{repeated}: invalid vote option"));
        let invalid = [option(1, "1"), option(1, "bad")];
        let err = validate_weighted_options(sdk, &invalid, "null").unwrap_err();
        assert_eq!(err.code, 7);
        assert!(err.log.contains("bad"));
        for empty in ["null", "[]"] {
            let err = validate_weighted_options(sdk, &[], empty).unwrap_err();
            assert_eq!(err.codespace, "sdk");
            assert_eq!(err.code, 18);
            assert!(err.log.starts_with(empty));
        }
    }
    Ok(())
}
