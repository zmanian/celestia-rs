//! `x/auth/vesting` message server (celestiaorg/cosmos-sdk v0.52.12).
//!
//! Only `MsgCreateVestingAccount` is functional; the permanent-locked and
//! periodic variants are rejected by celestia's fork.

use celestia_proto::cosmos::auth::v1beta1::BaseAccount;
use celestia_proto::cosmos::vesting::v1beta1 as pb;
use cosmos_sdk_coins::vesting::Grant;
use sdk::coins::Coins;
use sdk::error::sdk as errs;
use sdk::{Context, Result};
use x_auth::Account;

use crate::msgs::is_send_enabled_coins;
use crate::{is_blocked, send_coins};

/// `MsgCreateVestingAccount`.
pub fn handle_create_vesting_account(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreateVestingAccount,
) -> Result<pb::MsgCreateVestingAccountResponse> {
    let from = sdk::address::acc_codec_to_bytes(&msg.from_address)
        .map_err(|e| errs::invalid_address(format!("invalid 'from' address: {}", e.log)))?;
    let to = sdk::address::acc_codec_to_bytes(&msg.to_address)
        .map_err(|e| errs::invalid_address(format!("invalid 'to' address: {}", e.log)))?;
    // `validateAmount`: `IsValid` / `IsAllPositive` of the raw coins (a nil
    // amount `Validate` reaches panics).
    let amount = crate::msgs::valid_raw_coins(&msg.amount)?;
    let grant = vesting_grant(ctx, msg)?;
    is_send_enabled_coins(ctx, &amount)?;
    create_grant(ctx, &from, &to, &msg.to_address, &amount, grant)?;
    Ok(pb::MsgCreateVestingAccountResponse {})
}

/// Check the time fields in message server order. The v0.46 server
/// checks whether sends are enabled before reaching this step.
pub fn vesting_grant(ctx: &Context<'_>, msg: &pb::MsgCreateVestingAccount) -> Result<Grant> {
    Grant::for_message(
        ctx.sdk_version(),
        msg.start_time,
        msg.end_time,
        ctx.header.time.seconds,
        msg.delayed,
    )
    .map_err(|err| errs::invalid_request(err.to_string()))
}

/// Check the destination, register the account, then transfer its grant.
/// The caller validates addresses, amounts, send permissions and times.
/// Keep the original recipient string for errors, even if it is uppercase.
pub fn create_grant(
    ctx: &mut Context<'_>,
    from: &[u8],
    to: &[u8],
    recipient: &str,
    amount: &Coins,
    grant: Grant,
) -> Result<()> {
    if is_blocked(to) {
        return Err(errs::unauthorized(format!(
            "{recipient} is not allowed to receive funds"
        )));
    }
    if x_auth::get_account(ctx, to)?.is_some() {
        return Err(errs::invalid_request(format!(
            "account {recipient} already exists"
        )));
    }
    let number = x_auth::next_account_number(ctx)?;
    let bva = pb::BaseVestingAccount {
        base_account: Some(BaseAccount {
            address: x_auth::bech32(to)?,
            pub_key: None,
            account_number: number,
            sequence: 0,
        }),
        original_vesting: amount.to_proto(),
        delegated_free: Vec::new(),
        delegated_vesting: Vec::new(),
        end_time: grant.end,
    };
    let acc = match grant.start {
        Some(start_time) => Account::ContinuousVesting(pb::ContinuousVestingAccount {
            base_vesting_account: Some(bva),
            start_time,
        }),
        None => Account::DelayedVesting(pb::DelayedVestingAccount {
            base_vesting_account: Some(bva),
        }),
    };
    x_auth::set_account(ctx, &acc)?;
    send_coins(ctx, from, to, amount)
}

/// `MsgCreatePermanentLockedAccount`: not supported by celestia.
pub fn handle_create_permanent_locked_account(
    _ctx: &mut Context<'_>,
    _msg: &pb::MsgCreatePermanentLockedAccount,
) -> Result<pb::MsgCreatePermanentLockedAccountResponse> {
    Err(errs::invalid_request(
        "Permanent locked accounts are not supported",
    ))
}

/// `MsgCreatePeriodicVestingAccount`: not supported by celestia.
pub fn handle_create_periodic_vesting_account(
    _ctx: &mut Context<'_>,
    _msg: &pb::MsgCreatePeriodicVestingAccount,
) -> Result<pb::MsgCreatePeriodicVestingAccountResponse> {
    Err(errs::invalid_request(
        "Periodic vesting accounts are not supported",
    ))
}
