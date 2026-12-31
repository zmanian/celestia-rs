//! A chain that does not limit commissions. This is set once per process, so
//! this is a test binary of its own.
#![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

use celestia_proto::cosmos::staking::v1beta1::{Description, MsgEditValidator};
use math::LegacyDec;
use sdk::store::{Kind, MultiStore};
use sdk::{Context, ExecMode, Header};
use x_staking::msgs::set_unlimited_commission;

/// The commission policy follows the setting supplied by the chain.
#[test]
fn a_chain_can_allow_any_commission() {
    set_unlimited_commission(true).unwrap();
    set_unlimited_commission(true).unwrap();
    assert_eq!(set_unlimited_commission(false), Err(true));

    let mut stores = MultiStore::new();
    stores.mount(x_staking::STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut stores, Header::default(), ExecMode::Finalize);
    x_staking::store::set_params(ctx, &x_staking::types::Params::default()).unwrap();
    let mut edit = |percent: i64| {
        let rate = LegacyDec::new_with_prec(percent, 2).unwrap();
        let msg = MsgEditValidator {
            description: Some(Description {
                moniker: "name".into(),
                ..Description::default()
            }),
            validator_address: x_staking::addr::val_to_string(&[1; 20]).unwrap(),
            commission_rate: String::from_utf8(rate.marshal()).unwrap(),
            min_self_delegation: String::new(),
        };
        x_staking::handle_edit_validator(ctx, &msg).unwrap_err().log
    };
    // The rate is in order; there is no such validator.
    assert_eq!(edit(100), "validator does not exist");
    assert!(edit(101).starts_with("commission rate must be between 0 and 1"));
}
