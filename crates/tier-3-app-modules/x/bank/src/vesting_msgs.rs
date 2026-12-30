//! Vesting message servers for the executing SDK. The v0.46 app
//! retains its legacy ante entry points and message events.

mod periodic;
pub use periodic::{handle_create_periodic_vesting_account, validate_v046_periodic};

use celestia_proto::cosmos::auth::v1beta1::BaseAccount;
use celestia_proto::cosmos::vesting::v1beta1 as pb;
use cosmos_sdk_coins::vesting::{Grant, GrantCheck, GrantKind};
use sdk::coins::Coins;
use sdk::error::sdk as errs;
use sdk::{Context, Result};
use x_auth::Account;

use crate::msgs::{is_send_enabled_coins, valid_raw_coins};
use crate::{is_blocked, send_coins};

fn address(value: &str, field: &str) -> Result<Vec<u8>> {
    sdk::address::acc_codec_to_bytes(value)
        .map_err(|err| errs::invalid_address(format!("invalid '{field}' address: {}", err.log)))
}

fn check_receiver(to: &[u8], recipient: &str) -> Result<()> {
    if is_blocked(to) {
        return Err(errs::unauthorized(format!(
            "{recipient} is not allowed to receive funds"
        )));
    }
    Ok(())
}

fn check_unoccupied(ctx: &mut Context<'_>, to: &[u8], recipient: &str) -> Result<()> {
    if x_auth::get_account(ctx, to)?.is_some() {
        return Err(errs::invalid_request(format!(
            "account {recipient} already exists"
        )));
    }
    Ok(())
}

fn check_grant(
    ctx: &mut Context<'_>,
    checks: &[GrantCheck],
    to: &[u8],
    recipient: &str,
    amount: &Coins,
) -> Result<()> {
    for check in checks {
        match check {
            GrantCheck::SendEnabled => is_send_enabled_coins(ctx, amount)?,
            GrantCheck::Blocked => check_receiver(to, recipient)?,
            GrantCheck::Existing => check_unoccupied(ctx, to, recipient)?,
        }
    }
    Ok(())
}

// Allocate before the periodic constructor checks its computed end.
// The transaction cache discards this allocation on any later failure.
fn new_base(ctx: &mut Context<'_>, to: &[u8], amount: &Coins) -> Result<pb::BaseVestingAccount> {
    let account_number = x_auth::next_account_number(ctx)?;
    Ok(pb::BaseVestingAccount {
        base_account: Some(BaseAccount {
            address: x_auth::bech32(to)?,
            account_number,
            ..Default::default()
        }),
        original_vesting: amount.to_proto(),
        ..Default::default()
    })
}

/// `MsgCreateVestingAccount`.
pub fn handle_create_vesting_account(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreateVestingAccount,
) -> Result<pb::MsgCreateVestingAccountResponse> {
    let checks = GrantKind::Timed
        .checks(ctx.sdk_version())
        .map_err(|e| errs::invalid_request(e.to_string()))?;
    let from = address(&msg.from_address, "from")?;
    let to = address(&msg.to_address, "to")?;
    let amount = valid_raw_coins(&msg.amount)?;
    let grant = vesting_grant(ctx, msg)?;
    check_grant(ctx, checks, &to, &msg.to_address, &amount)?;
    store_timed(ctx, &from, &to, &amount, grant)?;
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

/// Finish v0.46 creation after the caller has checked the bank send
/// permissions and validated the grant. Keep the raw address in errors.
pub fn create_grant(
    ctx: &mut Context<'_>,
    from: &[u8],
    to: &[u8],
    recipient: &str,
    amount: &Coins,
    grant: Grant,
) -> Result<()> {
    check_receiver(to, recipient)?;
    check_unoccupied(ctx, to, recipient)?;
    store_timed(ctx, from, to, amount, grant)
}

fn store_timed(
    ctx: &mut Context<'_>,
    from: &[u8],
    to: &[u8],
    amount: &Coins,
    grant: Grant,
) -> Result<()> {
    let mut base = new_base(ctx, to, amount)?;
    base.end_time = grant.end;
    let account = match grant.start {
        Some(start_time) => Account::ContinuousVesting(pb::ContinuousVestingAccount {
            base_vesting_account: Some(base),
            start_time,
        }),
        None => Account::DelayedVesting(pb::DelayedVestingAccount {
            base_vesting_account: Some(base),
        }),
    };
    x_auth::set_account(ctx, &account)?;
    send_coins(ctx, from, to, amount)
}

/// `MsgCreatePermanentLockedAccount`. Celestia rejects this message
/// before decoding either address on its post-v0.46 SDKs.
pub fn handle_create_permanent_locked_account(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreatePermanentLockedAccount,
) -> Result<pb::MsgCreatePermanentLockedAccountResponse> {
    let checks = GrantKind::Permanent
        .checks(ctx.sdk_version())
        .map_err(|e| errs::invalid_request(e.to_string()))?;
    let from = address(&msg.from_address, "from")?;
    let to = address(&msg.to_address, "to")?;
    let amount = valid_raw_coins(&msg.amount)?;
    check_grant(ctx, checks, &to, &msg.to_address, &amount)?;
    store_lock(ctx, &from, &to, &amount)?;
    Ok(pb::MsgCreatePermanentLockedAccountResponse {})
}

/// Finish a v0.46 permanent lock after its distinct send-enabled and
/// address checks in the legacy message server.
pub fn create_legacy_lock(
    ctx: &mut Context<'_>,
    from: &[u8],
    to: &[u8],
    recipient: &str,
    amount: &Coins,
) -> Result<()> {
    check_receiver(to, recipient)?;
    check_unoccupied(ctx, to, recipient)?;
    store_lock(ctx, from, to, amount)
}

fn store_lock(ctx: &mut Context<'_>, from: &[u8], to: &[u8], amount: &Coins) -> Result<()> {
    let base = new_base(ctx, to, amount)?;
    let account = Account::PermanentLocked(pb::PermanentLockedAccount {
        base_vesting_account: Some(base),
    });
    x_auth::set_account(ctx, &account)?;
    send_coins(ctx, from, to, amount)
}

// The post-v0.46 Celestia handlers reject both messages before decoding
// addresses or consulting stores. Empty requests on an unmounted store
// distinguish that decision from a later validation error.
#[cfg(test)]
#[test]
fn rejects_disabled_grants_before_addresses() {
    use sdk::{ExecMode, Header, MultiStore};
    let mut ms = MultiStore::new();
    let mut ctx = Context::new(&mut ms, Header::default(), ExecMode::Finalize);
    let lock = handle_create_permanent_locked_account(
        &mut ctx,
        &pb::MsgCreatePermanentLockedAccount::default(),
    )
    .unwrap_err();
    assert_eq!(lock.code, 18);
    assert_eq!(
        lock.log,
        "Permanent locked accounts are not supported: invalid request"
    );
    let periodic = handle_create_periodic_vesting_account(
        &mut ctx,
        &pb::MsgCreatePeriodicVestingAccount::default(),
    )
    .unwrap_err();
    assert_eq!(periodic.code, 18);
    assert_eq!(
        periodic.log,
        "Periodic vesting accounts are not supported: invalid request"
    );
}
