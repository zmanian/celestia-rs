//! Periodic vesting validates in ante on v0.46 and in the message
//! server on the upstream SDK. Later Celestia keepers reject it.

use super::{
    Account, Coins, Context, Result, check_receiver, check_unoccupied, errs, is_send_enabled_coins,
    pb, send_coins,
};
use cosmos_sdk_coins::vesting::{GrantCheck, GrantKind, PeriodicError, PeriodicGrant};
use sdk::coins::{CoinTotals, add_panic};
use sdk::version::{CosmosSdk, SdkVersion};

const LEGACY: SdkVersion = SdkVersion::Celestia(CosmosSdk::V0_46);

struct Prepared {
    from: Vec<u8>,
    to: Vec<u8>,
    grant: PeriodicGrant,
    totals: CoinTotals,
}

fn add(totals: &mut CoinTotals, coins: Coins) -> Result<()> {
    for coin in coins.0 {
        totals.add(coin.denom, coin.amount).map_err(add_panic)?;
    }
    Ok(())
}

fn prepare(version: SdkVersion, msg: &pb::MsgCreatePeriodicVestingAccount) -> Result<Prepared> {
    GrantKind::Periodic
        .checks(version)
        .map_err(|err| errs::invalid_request(err.to_string()))?;
    let (from, to) = if version == LEGACY {
        let legacy = |s: &str| sdk::address::acc_from_bech32_go(s).map_err(sdk::error::internal);
        (legacy(&msg.from_address)?, legacy(&msg.to_address)?)
    } else {
        (
            super::address(&msg.from_address, "from")?,
            super::address(&msg.to_address, "to")?,
        )
    };
    let mut totals = CoinTotals::default();
    let grant = PeriodicGrant::for_message(
        version,
        msg.start_time,
        msg.vesting_periods
            .iter()
            .map(|p| (p.length, p.amount.as_slice())),
        |raw| {
            let coins = crate::msgs::valid_raw_coins(raw)?;
            if version != LEGACY {
                add(&mut totals, coins)?;
            }
            Ok(())
        },
    )
    .map_err(|error| match error {
        PeriodicError::Amount(error) => error,
        error if version == LEGACY => sdk::error::internal(error.to_string()),
        error => errs::invalid_request(error.to_string()),
    })?;
    Ok(Prepared {
        from,
        to,
        grant,
        totals,
    })
}

/// The separate v0.46 `ValidateBasic` entry point. Summing coins here
/// would change which error wins when the recipient already exists.
pub fn validate_v046_periodic(msg: &pb::MsgCreatePeriodicVestingAccount) -> Result<()> {
    prepare(LEGACY, msg).map(|_| ())
}

/// `MsgCreatePeriodicVestingAccount` with checks in the executing host's
/// order. The caller supplies the v0.46 message event.
pub fn handle_create_periodic_vesting_account(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreatePeriodicVestingAccount,
) -> Result<pb::MsgCreatePeriodicVestingAccountResponse> {
    let version = ctx.sdk_version();
    let Prepared {
        from,
        to,
        grant,
        mut totals,
    } = prepare(version, msg)?;
    let mut total = Coins::new();
    for check in grant.checks() {
        match check {
            GrantCheck::Blocked => check_receiver(&to, &msg.to_address)?,
            GrantCheck::Existing => check_unoccupied(ctx, &to, &msg.to_address)?,
            GrantCheck::SendEnabled => {
                if version == LEGACY {
                    for period in &msg.vesting_periods {
                        add(&mut totals, Coins::from_proto(&period.amount)?)?;
                    }
                }
                total = std::mem::take(&mut totals).into();
                is_send_enabled_coins(ctx, &total)?;
            }
        }
    }

    let mut base = super::new_base(ctx, &to, &total)?;
    base.end_time = grant
        .end_time()
        .map_err(|err| errs::invalid_request(err.to_string()))?;
    let account = Account::PeriodicVesting(pb::PeriodicVestingAccount {
        base_vesting_account: Some(base),
        start_time: msg.start_time,
        vesting_periods: msg.vesting_periods.clone(),
    });
    x_auth::set_account(ctx, &account)?;
    send_coins(ctx, &from, &to, &total)?;
    Ok(pb::MsgCreatePeriodicVestingAccountResponse {})
}
