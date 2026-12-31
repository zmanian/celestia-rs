//! Delegation flows (`keeper/delegation.go`).

use cosmos_sdk_store::staking::{EntryStep, UnbondingId, completion_steps};
use math::{Int, LegacyDec};
use protobuf_wkt::Timestamp;
use sdk::coins::{Coin, Coins};
use sdk::{Context, Result};

use crate::store;
use crate::types::{
    BondStatus, Delegation, RedEntry, Redelegation, UnbondingDelegation, Validator, math_err,
};
use crate::validator::{
    add_validator_tokens_and_shares, bonded_tokens_to_not_bonded, jail_validator,
    not_bonded_tokens_to_bonded, remove_validator, remove_validator_tokens_and_shares,
};
use crate::{NOT_BONDED_POOL, errors, hooks};

/// `Delegate`: returns the newly issued shares.
pub fn delegate(
    ctx: &mut Context<'_>,
    del: &[u8],
    bond_amt: &Int,
    token_src: BondStatus,
    v: &Validator,
    subtract_account: bool,
) -> Result<LegacyDec> {
    use cosmos_sdk_coins::staking::{DelegationTransfer as Transfer, delegation_transfer};

    if v.invalid_ex_rate() {
        return Err(errors::delegator_share_ex_rate_invalid());
    }
    let val = v.operator()?;
    let h = hooks::hooks();
    let mut delegation = if let Some(d) = store::get_delegation(ctx, del, &val)? {
        h.before_delegation_shares_modified(ctx, del, &val)?;
        d
    } else {
        let d = Delegation {
            delegator_address: crate::addr::acc_to_string(del)?,
            validator_address: v.operator_address.clone(),
            shares: LegacyDec::zero(),
        };
        h.before_delegation_created(ctx, del, &val)?;
        d
    };

    let funding = delegation_transfer(token_src, v.status, subtract_account)
        .map_err(|error| sdk::error::go_panic(error.message()))?;
    match funding {
        Transfer::FromAccount(pool) => {
            let denom = store::bond_denom(ctx)?;
            let coins = Coins::sanitized(vec![Coin::with_amount(denom, bond_amt.clone())])?;
            x_bank::delegate_coins_from_account_to_module(ctx, del, pool, &coins)?;
        }
        Transfer::Stay => {}
        Transfer::Bond => not_bonded_tokens_to_bonded(ctx, bond_amt)?,
        Transfer::Unbond => bonded_tokens_to_not_bonded(ctx, bond_amt)?,
    }

    let (_, new_shares) = add_validator_tokens_and_shares(ctx, v.clone(), bond_amt)?;
    delegation.shares = delegation
        .shares
        .checked_add(&new_shares)
        .map_err(math_err)?;
    store::set_delegation(ctx, &delegation)?;
    h.after_delegation_modified(ctx, del, &val)?;
    Ok(new_shares)
}

/// `Unbond`: returns the removed tokens.
pub fn unbond(ctx: &mut Context<'_>, del: &[u8], val: &[u8], shares: &LegacyDec) -> Result<Int> {
    let Some(mut delegation) = store::get_delegation(ctx, del, val)? else {
        return Err(errors::no_delegator_for_address());
    };
    let h = hooks::hooks();
    h.before_delegation_shares_modified(ctx, del, val)?;
    if delegation.shares < *shares {
        return Err(errors::not_enough_delegation_shares().wrap(delegation.shares.to_string()));
    }
    let mut v = store::validator(ctx, val)?;
    delegation.shares = delegation.shares.checked_sub(shares).map_err(math_err)?;
    let delegator = crate::addr::acc_from_string(&delegation.delegator_address)?;
    let valbz = v.operator()?;
    if v.exchange_rate()
        .should_jail_after_unbond(
            &delegator,
            &valbz,
            v.jailed,
            &delegation.shares,
            &v.min_self_delegation,
        )
        .map_err(math_err)?
    {
        jail_validator(ctx, v.clone())?;
        v = store::must_get_validator(ctx, &valbz)?;
    }
    if delegation.shares.is_zero() {
        store::remove_delegation(ctx, &delegation)?;
    } else {
        store::set_delegation(ctx, &delegation)?;
        let va = crate::addr::val_from_string(&delegation.validator_address)?;
        h.after_delegation_modified(ctx, &delegator, &va)?;
    }
    let (v, amount) = remove_validator_tokens_and_shares(ctx, v, shares)?;
    if v.status.remove_after_unbond(&v.delegator_shares) {
        remove_validator(ctx, &valbz)?;
    }
    Ok(amount)
}

/// `HasMaxUnbondingDelegationEntries`.
fn has_max_ubd_entries(ctx: &mut Context<'_>, del: &[u8], val: &[u8]) -> Result<bool> {
    let entries = store::get_ubd(ctx, del, val)?.map(|u| u.entries.len());
    cosmos_sdk_store::staking::has_max_unbonding_entries(ctx.sdk_version(), entries, || {
        store::max_entries(ctx)
    })
}

/// `SetUnbondingDelegationEntry`.
pub fn set_ubd_entry(
    ctx: &mut Context<'_>,
    del: &[u8],
    val: &[u8],
    creation_height: i64,
    min_time: Timestamp,
    balance: &Int,
) -> Result<UnbondingDelegation> {
    let allocated = store::allocate_unbonding_id(ctx)?;
    let mut ubd = if let Some(u) = store::get_ubd(ctx, del, val)? {
        u
    } else {
        UnbondingDelegation {
            delegator_address: crate::addr::acc_to_string(del)?,
            validator_address: crate::addr::val_to_string(val)?,
            entries: Vec::new(),
        }
    };
    let is_new = ubd.add_entry_for(creation_height, min_time, balance, allocated)?;
    store::set_ubd(ctx, &ubd)?;
    if let (true, UnbondingId::Indexed(id)) = (is_new, allocated) {
        store::set_ubd_by_unbonding_id(ctx, &ubd, id)?;
        // Go logs and ignores hook errors here.
        let _ = hooks::hooks().after_unbonding_initiated(ctx, id);
    }
    Ok(ubd)
}

/// `Undelegate`: returns the completion time and the undelegated amount.
pub fn undelegate(
    ctx: &mut Context<'_>,
    del: &[u8],
    val: &[u8],
    shares: &LegacyDec,
) -> Result<(Timestamp, Int)> {
    let v = store::validator(ctx, val)?;
    if has_max_ubd_entries(ctx, del, val)? {
        return Err(errors::max_unbonding_delegation_entries());
    }
    let amount = unbond(ctx, del, val, shares)?;
    if v.is_bonded() {
        bonded_tokens_to_not_bonded(ctx, &amount)?;
    }
    let unbonding_time = store::unbonding_time(ctx)?;
    let completion = sdk::time::add_duration(&ctx.header.time, &unbonding_time);
    let height = ctx.header.height;
    let ubd = set_ubd_entry(ctx, del, val, height, completion, &amount)?;
    store::insert_ubd_queue(ctx, &ubd, &completion)?;
    Ok((completion, amount))
}

/// `CompleteUnbonding`: returns the coins paid out.
pub fn complete_unbonding(ctx: &mut Context<'_>, del: &[u8], val: &[u8]) -> Result<Coins> {
    let mut ubd = store::get_ubd(ctx, del, val)?.ok_or_else(errors::no_unbonding_delegation)?;
    let denom = store::bond_denom(ctx)?;
    let mut balances = Coins::new();
    let now = ctx.header.time;
    let delegator = crate::addr::acc_from_string(&ubd.delegator_address)?;
    for step in completion_steps(
        ctx.sdk_version().store_layout(),
        &mut ubd.entries,
        sdk::time::to_nanos(&now),
        |entry| {
            (
                sdk::time::to_nanos(&entry.completion_time),
                entry.unbonding_on_hold_ref_count,
            )
        },
        |entry| entry.unbonding_id,
    ) {
        let entry = match step {
            EntryStep::DeleteIndex(id) => {
                store::delete_unbonding_index(ctx, id)?;
                continue;
            }
            EntryStep::Settle(entry) => entry,
        };
        if !entry.balance.is_zero() {
            let amt = Coin::with_amount(denom.clone(), entry.balance);
            x_bank::undelegate_coins_from_module_to_account(
                ctx,
                NOT_BONDED_POOL,
                &delegator,
                &Coins::sanitized(vec![amt.clone()])?,
            )?;
            balances = balances.add(&Coins(vec![amt]))?;
        }
    }
    if ubd.entries.is_empty() {
        store::remove_ubd(ctx, &ubd)?;
    } else {
        store::set_ubd(ctx, &ubd)?;
    }
    Ok(balances)
}

/// `getBeginInfo`: `(completion time, height, complete now)`.
fn get_begin_info(ctx: &mut Context<'_>, src: &[u8]) -> Result<(Timestamp, i64, bool)> {
    use cosmos_sdk_store::staking::{
        RedelegationSource as Source, RedelegationTiming as Timing, redelegation_timing,
    };

    // Unbond can remove the source when it consumes the last shares.
    // Read it again before deciding whether the SDK loads the duration.
    let source = match store::get_validator(ctx, src)? {
        None => Source::Removed,
        Some(v) => match v.status {
            BondStatus::Bonded => Source::Bonded,
            BondStatus::Unbonded => Source::Unbonded,
            BondStatus::Unbonding => Source::Unbonding {
                time: v.unbonding_time,
                height: v.unbonding_height,
            },
            BondStatus::Unspecified => Source::UnknownStatus,
        },
    };
    let time = ctx.header.time;
    let height = ctx.header.height;
    let outcome = redelegation_timing(
        ctx.sdk_version(),
        source,
        || store::unbonding_time(ctx),
        |duration| (sdk::time::add_duration(&time, &duration), height),
    )?;
    match outcome {
        Timing::Queue { time, height } => Ok((time, height, false)),
        Timing::Immediate => Ok((sdk::time::go_zero(), 0, true)),
        Timing::MissingValidator => Err(errors::no_validator_found()),
        Timing::UnknownStatus if ctx.is_sdk_v046() => Err(sdk::error::go_panic(
            "unknown validator status: BOND_STATUS_UNSPECIFIED",
        )),
        Timing::UnknownStatus => Err(sdk::error::go_panic("unknown validator status")),
    }
}

/// `SetRedelegationEntry`.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors Go's SetRedelegationEntry arguments"
)]
fn set_red_entry(
    ctx: &mut Context<'_>,
    del: &[u8],
    src: &[u8],
    dst: &[u8],
    creation_height: i64,
    min_time: Timestamp,
    balance: &Int,
    shares_dst: &LegacyDec,
) -> Result<Redelegation> {
    let allocated = store::allocate_unbonding_id(ctx)?;
    let entry = RedEntry {
        creation_height,
        completion_time: min_time,
        initial_balance: balance.clone(),
        shares_dst: shares_dst.clone(),
        unbonding_id: allocated.value(),
        unbonding_on_hold_ref_count: 0,
    };
    let red = if let Some(mut r) = store::get_red(ctx, del, src, dst)? {
        r.entries.push(entry);
        r
    } else {
        Redelegation {
            delegator_address: crate::addr::acc_to_string(del)?,
            validator_src_address: crate::addr::val_to_string(src)?,
            validator_dst_address: crate::addr::val_to_string(dst)?,
            entries: vec![entry],
        }
    };
    store::set_red(ctx, &red)?;
    if let UnbondingId::Indexed(id) = allocated {
        store::set_red_by_unbonding_id(ctx, &red, id)?;
        let _ = hooks::hooks().after_unbonding_initiated(ctx, id);
    }
    Ok(red)
}

/// `BeginRedelegation`: returns the completion time.
pub fn begin_redelegation(
    ctx: &mut Context<'_>,
    del: &[u8],
    src: &[u8],
    dst: &[u8],
    shares: &LegacyDec,
) -> Result<Timestamp> {
    use cosmos_sdk_store::staking::{
        RedelegationCheck as Check, RedelegationError as Error, check_redelegation,
    };

    let checked = check_redelegation(
        ctx.sdk_version(),
        ctx,
        [src, dst],
        store::get_validator,
        |ctx| store::has_receiving_redelegation(ctx, del, src),
        |ctx| Ok(store::get_red(ctx, del, src, dst)?.map(|r| ((), r.entries.len()))),
        store::max_entries,
    )?;
    let (src_v, dst_v) = match checked {
        Check::Allowed {
            source,
            destination,
            ..
        } => (source, destination),
        Check::Rejected(reason) => {
            return Err(match reason {
                Error::SameValidator => errors::self_redelegation(),
                Error::MissingDestination => errors::bad_redelegation_dst(),
                Error::MissingSource => errors::bad_redelegation_src(),
                Error::Transitive => errors::transitive_redelegation(),
                Error::TooManyEntries => errors::max_redelegation_entries(),
            });
        }
    };
    let amount = unbond(ctx, del, src, shares)?;
    if amount.is_zero() {
        return Err(errors::tiny_redelegation_amount());
    }
    let created = delegate(ctx, del, &amount, src_v.status, &dst_v, false)?;
    let (completion, height, now) = get_begin_info(ctx, src)?;
    if now {
        return Ok(completion);
    }
    let red = set_red_entry(ctx, del, src, dst, height, completion, &amount, &created)?;
    store::insert_red_queue(ctx, &red, &completion)?;
    Ok(completion)
}

/// `CompleteRedelegation`: returns the matured balances.
pub fn complete_redelegation(
    ctx: &mut Context<'_>,
    del: &[u8],
    src: &[u8],
    dst: &[u8],
) -> Result<Coins> {
    let mut red = store::get_red(ctx, del, src, dst)?.ok_or_else(errors::no_redelegation)?;
    let denom = store::bond_denom(ctx)?;
    let mut balances = Coins::new();
    let now = ctx.header.time;
    for step in completion_steps(
        ctx.sdk_version().store_layout(),
        &mut red.entries,
        sdk::time::to_nanos(&now),
        |entry| {
            (
                sdk::time::to_nanos(&entry.completion_time),
                entry.unbonding_on_hold_ref_count,
            )
        },
        |entry| entry.unbonding_id,
    ) {
        let entry = match step {
            EntryStep::DeleteIndex(id) => {
                store::delete_unbonding_index(ctx, id)?;
                continue;
            }
            EntryStep::Settle(entry) => entry,
        };
        if !entry.initial_balance.is_zero() {
            balances = balances.add(&Coins(vec![Coin::with_amount(
                denom.clone(),
                entry.initial_balance,
            )]))?;
        }
    }
    if red.entries.is_empty() {
        store::remove_red(ctx, &red)?;
    } else {
        store::set_red(ctx, &red)?;
    }
    Ok(balances)
}

/// `ValidateUnbondAmount`: the shares to unbond for `amt` tokens.
pub fn validate_unbond_amount(
    ctx: &mut Context<'_>,
    del: &[u8],
    val: &[u8],
    amt: &Int,
) -> Result<LegacyDec> {
    let v = store::validator(ctx, val)?;
    let d = store::get_delegation(ctx, del, val)?.ok_or_else(errors::no_delegation)?;
    v.unbond_shares(amt, &d.shares)
}
