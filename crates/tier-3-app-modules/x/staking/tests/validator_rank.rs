//! End-block rank validation follows the selected SDK release.
#![allow(
    clippy::unwrap_used,
    reason = "invalid test records must fail the test"
)]

use celestia_proto::cosmos::staking::v1beta1::Description;
use math::Int;
use sdk::{Context, ExecMode, Header, Kind, MultiStore};
use x_staking::types::{BondStatus, Params, Validator};
use x_staking::{STORE_KEY, addr, apply_and_return_validator_set_updates, store};

/// Power zero ends selection before status, but only after the jail check.
#[test]
fn check_rank_in_keeper_order() {
    sdk::version::set_sdk_v053(true).unwrap();
    let mut state = MultiStore::new();
    state.mount(STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut state, Header::default(), ExecMode::Finalize);
    store::set_params(
        ctx,
        &Params {
            max_validators: 1,
            ..Params::default()
        },
    )
    .unwrap();
    let op = addr::val_to_string(&[4; 20]).unwrap();
    let mut v = Validator::new(op, celestia_proto::Any::default(), Description::default());
    v.status = BondStatus::Unspecified;
    store::set_validator(ctx, &v).unwrap();
    store::set_validator_by_power_index(ctx, &v).unwrap();
    let updates = apply_and_return_validator_set_updates(ctx).unwrap();
    assert!(updates.is_empty());

    v.jailed = true;
    store::set_validator(ctx, &v).unwrap();
    let err = apply_and_return_validator_set_updates(ctx).unwrap_err();
    assert_eq!(
        err.log,
        "should never retrieve a jailed validator from the power store"
    );
    assert!(!err.is_panic());

    store::delete_validator_by_power_index(ctx, &v).unwrap();
    v.jailed = false;
    v.tokens = Int::from_u64(1_000_000);
    store::set_validator(ctx, &v).unwrap();
    store::set_validator_by_power_index(ctx, &v).unwrap();
    let err = apply_and_return_validator_set_updates(ctx).unwrap_err();
    assert_eq!(err.log, "unexpected validator status");
    assert!(!err.is_panic());
}
