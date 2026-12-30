//! Test the upstream host in its own process because registrations are
//! fixed at startup.
#![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

use celestia_proto::cosmos::bank::v1beta1::Params;
use celestia_proto::cosmos::vesting::v1beta1::{MsgCreatePeriodicVestingAccount, Period};
use sdk::coins::Coin;
use sdk::version::{SdkSource, SdkVersion, set_sdk_source};
use sdk::{Context, ExecMode, Header, Kind, MultiStore, Result};
use x_bank::vesting_msgs::handle_create_periodic_vesting_account as create;

/// Reject a bad period before writing, then combine repeated denominations.
#[test]
fn upstream_periods_validate_before_funding() -> Result<()> {
    set_sdk_source(SdkSource::Fixed(SdkVersion::UpstreamV0_53_9)).unwrap();
    let mut stores = MultiStore::new();
    stores.mount(x_bank::STORE_KEY, Kind::Iavl)?;
    stores.mount(x_auth::STORE_KEY, Kind::Iavl)?;
    let mut ctx = Context::new(&mut stores, Header::default(), ExecMode::Finalize);
    x_bank::set_params(
        &mut ctx,
        Params {
            default_send_enabled: true,
            ..Default::default()
        },
    )?;
    let from = [1; 20];
    let to = [2; 20];
    x_bank::set_balance(&mut ctx, &from, &Coin::new("uatom", 10))?;
    let period = |length, n| Period {
        length,
        amount: vec![Coin::new("uatom", n).to_proto()],
    };
    let mut msg = MsgCreatePeriodicVestingAccount {
        from_address: x_auth::bech32(&from)?,
        to_address: x_auth::bech32(&to)?,
        start_time: 10,
        vesting_periods: vec![period(1, 3), period(-1, 0)],
    };
    let err = create(&mut ctx, &msg).unwrap_err();
    assert_eq!(err.code, 18);
    assert!(
        err.log
            .starts_with("invalid period length of -1 in period 1")
    );
    assert!(!x_auth::has_account(&mut ctx, &to)?);
    msg.vesting_periods[1] = period(4, 5);
    create(&mut ctx, &msg)?;
    let Some(x_auth::Account::PeriodicVesting(account)) = x_auth::get_account(&mut ctx, &to)?
    else {
        panic!("missing periodic account")
    };
    let base = account.base_vesting_account.unwrap();
    assert_eq!(base.end_time, 15);
    assert_eq!(
        base.original_vesting,
        vec![Coin::new("uatom", 8).to_proto()]
    );
    assert_eq!(
        x_bank::get_balance(&mut ctx, &to, "uatom")?,
        Coin::new("uatom", 8)
    );
    msg.vesting_periods.clear();
    let err = create(&mut ctx, &msg).unwrap_err();
    assert!(err.log.contains("already exists"));

    lock_remaining_balance(&mut ctx, &from)
}

fn lock_remaining_balance(ctx: &mut Context<'_>, from: &[u8]) -> Result<()> {
    let locked = [3; 20];
    let lock = celestia_proto::cosmos::vesting::v1beta1::MsgCreatePermanentLockedAccount {
        from_address: x_auth::bech32(from)?,
        to_address: x_auth::bech32(&locked)?,
        amount: vec![Coin::new("uatom", 2).to_proto()],
    };
    x_bank::vesting_msgs::handle_create_permanent_locked_account(ctx, &lock)?;
    let Some(x_auth::Account::PermanentLocked(account)) = x_auth::get_account(ctx, &locked)? else {
        return Err(sdk::error::internal("missing locked account"));
    };
    let base = account.base_vesting_account.unwrap();
    assert_eq!(base.end_time, 0);
    assert_eq!(base.original_vesting, lock.amount);
    assert_eq!(
        x_bank::get_balance(ctx, from, "uatom")?,
        Coin::new("uatom", 0)
    );
    Ok(())
}
