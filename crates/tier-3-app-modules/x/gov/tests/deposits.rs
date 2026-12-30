//! Go rounds the initial deposit for each required denomination.
use celestia_proto::cosmos::gov::v1::Params;
use sdk::coins::{Coin, Coins};
use sdk::version::{CosmosSdk, SdkVersion};
use x_gov::keeper::{validate_deposit_denom, validate_initial_deposit};

// The two half-unit ties round in opposite directions. A payment that
// covers both ordinary minima still falls short on an expedited proposal.
#[test]
fn proposal_thresholds_round_to_even_and_keep_the_denom_filter() -> sdk::Result<()> {
    let params = Params {
        min_deposit: vec![
            Coin::new("uatom", 3).to_proto(),
            Coin::new("uosmo", 5).to_proto(),
        ],
        expedited_min_deposit: vec![
            Coin::new("uatom", 11).to_proto(),
            Coin::new("uosmo", 21).to_proto(),
        ],
        min_initial_deposit_ratio: "0.5".into(),
        ..Params::default()
    };
    let paid = Coins(vec![Coin::new("uatom", 2), Coin::new("uosmo", 2)]);
    let other = Coins(vec![Coin::new("uother", 7)]);
    for sdk in [
        SdkVersion::Celestia(CosmosSdk::V0_52_12),
        SdkVersion::Celestia(CosmosSdk::V0_53_11),
        SdkVersion::UpstreamV0_53_9,
    ] {
        validate_initial_deposit(sdk, &params, &paid, false)?;
        validate_deposit_denom(sdk, &params, &paid)?;
        let err = validate_initial_deposit(sdk, &params, &paid, true).unwrap_err();
        assert_eq!(err.codespace, "gov");
        assert_eq!(err.code, 16);
        assert!(
            err.log
                .starts_with("was (2uatom,2uosmo), need (6uatom,10uosmo)")
        );
        let err = validate_deposit_denom(sdk, &params, &other).unwrap_err();
        assert_eq!(err.code, 23);
        assert!(err.log.contains("[uatom uosmo]"));
        let separate = Params {
            expedited_min_deposit: vec![Coin::new("uother", 14).to_proto()],
            ..params.clone()
        };
        validate_initial_deposit(sdk, &separate, &other, true)?;
        let err = validate_deposit_denom(sdk, &separate, &other).unwrap_err();
        assert_eq!(err.code, 23);
    }
    Ok(())
}
