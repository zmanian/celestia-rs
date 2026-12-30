//! cosmos-sdk v0.46 `x/auth/vesting` of celestia-app v1 to v3:
//! `MsgCreateVestingAccount`, `MsgCreatePermanentLockedAccount` and
//! `MsgCreatePeriodicVestingAccount` (`types/msgs.go` `ValidateBasic`,
//! `msg_server.go`).

use celestia_proto::Any;
use celestia_proto::cosmos::vesting::v1beta1 as pb;
use prost::{Message, Name};
use sdk::coins::Coins;
use sdk::error::sdk as errs;
use sdk::event::event;
use sdk::{Context, Result};

use super::msgs;

fn decode(msg: &Any) -> Result<pb::MsgCreateVestingAccount> {
    pb::MsgCreateVestingAccount::decode(msg.value.as_slice())
        .map_err(|e| errs::tx_decode(e.to_string()))
}

/// `MsgCreateVestingAccount.ValidateBasic`: returns the amount.
fn validate(m: &pb::MsgCreateVestingAccount) -> Result<Coins> {
    msgs::acc_address(&m.from_address, "'from'")?;
    msgs::acc_address(&m.to_address, "'to'")?;
    let amount = msgs::valid_positive_coins(&m.amount)?;
    if m.end_time <= 0 {
        return Err(errs::invalid_request("invalid end time"));
    }
    Ok(amount)
}

/// `msgServer.CreateVestingAccount` (v0.46): a start time of 0 is the
/// block time; the account takes the next account number before the
/// coins move.
fn create_vesting_account(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreateVestingAccount,
) -> Result<pb::MsgCreateVestingAccountResponse> {
    let amount = validate(msg)?;
    msgs::is_send_enabled_coins(ctx, &amount)?;
    let from =
        sdk::address::acc_from_bech32_go(&msg.from_address).map_err(errs::invalid_address)?;
    let to = sdk::address::acc_from_bech32_go(&msg.to_address).map_err(errs::invalid_address)?;
    let grant = x_bank::vesting_msgs::vesting_grant(ctx, msg)?;
    x_bank::vesting_msgs::create_grant(ctx, &from, &to, &msg.to_address, &amount, grant)?;
    ctx.events.emit(event("message", [("module", "vesting")]));
    Ok(pb::MsgCreateVestingAccountResponse {})
}

fn decode_as<M: Message + Default>(msg: &Any) -> Result<M> {
    M::decode(msg.value.as_slice()).map_err(|e| errs::tx_decode(e.to_string()))
}

/// `MsgCreatePermanentLockedAccount.ValidateBasic`: returns the amount.
fn validate_permanent(m: &pb::MsgCreatePermanentLockedAccount) -> Result<Coins> {
    msgs::acc_address(&m.from_address, "sender")?;
    msgs::acc_address(&m.to_address, "recipient")?;
    msgs::valid_positive_coins(&m.amount)
}

/// `msgServer.CreatePermanentLockedAccount` (v0.46).
fn create_permanent_locked_account(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreatePermanentLockedAccount,
) -> Result<pb::MsgCreatePermanentLockedAccountResponse> {
    let amount = validate_permanent(msg)?;
    msgs::is_send_enabled_coins(ctx, &amount)?;
    let from = sdk::address::acc_from_bech32_go(&msg.from_address).map_err(sdk::error::internal)?;
    let to = sdk::address::acc_from_bech32_go(&msg.to_address).map_err(sdk::error::internal)?;
    x_bank::vesting_msgs::create_legacy_lock(ctx, &from, &to, &msg.to_address, &amount)?;
    ctx.events.emit(event("message", [("module", "vesting")]));
    Ok(pb::MsgCreatePermanentLockedAccountResponse {})
}

/// `msgServer.CreatePeriodicVestingAccount` (v0.46): no blocked-address
/// check, and the account lookup comes before the send-enabled check.
fn create_periodic_vesting_account(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreatePeriodicVestingAccount,
) -> Result<pb::MsgCreatePeriodicVestingAccountResponse> {
    let response = x_bank::vesting_msgs::handle_create_periodic_vesting_account(ctx, msg)?;
    ctx.events.emit(event("message", [("module", "vesting")]));
    Ok(response)
}

/// `ValidateBasic`; `None` for any other message.
#[must_use]
pub fn validate_basic(msg: &Any) -> Option<Result<()>> {
    let u = msg.type_url.as_str();
    if u == pb::MsgCreateVestingAccount::type_url() {
        Some(decode(msg).and_then(|m| validate(&m).map(|_| ())))
    } else if u == pb::MsgCreatePermanentLockedAccount::type_url() {
        Some(decode_as(msg).and_then(|m| validate_permanent(&m).map(|_| ())))
    } else if u == pb::MsgCreatePeriodicVestingAccount::type_url() {
        Some(decode_as(msg).and_then(|m| x_bank::vesting_msgs::validate_v046_periodic(&m)))
    } else {
        None
    }
}

/// Executes the vesting messages; `None` for any other message.
pub fn route(ctx: &mut Context<'_>, msg: &Any) -> Option<Result<Any>> {
    let u = msg.type_url.as_str();
    if u == pb::MsgCreateVestingAccount::type_url() {
        Some(decode(msg).and_then(|m| create_vesting_account(ctx, &m).map(|r| Any::pack(&r))))
    } else if u == pb::MsgCreatePermanentLockedAccount::type_url() {
        Some(
            decode_as(msg)
                .and_then(|m| create_permanent_locked_account(ctx, &m).map(|r| Any::pack(&r))),
        )
    } else if u == pb::MsgCreatePeriodicVestingAccount::type_url() {
        Some(
            decode_as(msg)
                .and_then(|m| create_periodic_vesting_account(ctx, &m).map(|r| Any::pack(&r))),
        )
    } else {
        None
    }
}
