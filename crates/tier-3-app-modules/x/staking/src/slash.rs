//! Slashing (`keeper/slash.go`).

use cosmos_sdk_coins::staking::{
    BurnError, PowerReduction, RedelegationEntry, RedelegationSlash, UnbondingSlash,
    validator_slash,
};
use math::{Int, LegacyDec};
use sdk::{Context, Result};

use crate::delegation::unbond;
use crate::hooks;
use crate::store;
use crate::types::{Redelegation, UnbondingDelegation, Validator, math_err};
use crate::validator::{burn_bonded_tokens, burn_not_bonded_tokens, remove_validator_tokens};

/// `Slash`: returns the burned amount.
pub fn slash(
    ctx: &mut Context<'_>,
    cons: &[u8],
    infraction_height: i64,
    power: i64,
    slash_factor: &LegacyDec,
) -> Result<Int> {
    if ctx.is_sdk_v046() {
        return slash_v046(ctx, cons, infraction_height, power, slash_factor);
    }
    if slash_factor.is_negative() {
        return Err(sdk::error::internal(format!(
            "attempted to slash with a negative slash factor: {slash_factor}"
        )));
    }
    let slash_amount = PowerReduction::default()
        .slash_target(power, slash_factor)
        .map_err(math_err)?;

    let Some(validator) = store::get_validator_by_cons_addr(ctx, cons)? else {
        // Go logs a warning and ignores the slash.
        return Ok(Int::zero());
    };
    if validator.is_unbonded() {
        return Err(sdk::error::internal(format!(
            "should not be slashing unbonded validator: {}",
            validator.operator_address
        )));
    }
    let op = validator.operator()?;
    let h = hooks::hooks();
    let _ = h.before_validator_modified(ctx, &op);

    let mut remaining = slash_amount;
    let height = ctx.header.height;
    if infraction_height > height {
        return Err(sdk::error::internal(format!(
            "impossible attempt to slash future infraction at height {infraction_height} but we are at height {height}"
        )));
    } else if infraction_height < height {
        for ubd in store::get_ubds_from_validator(ctx, &op)? {
            let slashed = slash_unbonding_delegation(ctx, ubd, infraction_height, slash_factor)?;
            if slashed.is_zero() {
                continue;
            }
            remaining = remaining.checked_sub(&slashed).map_err(math_err)?;
        }
        for red in store::get_reds_from_src_validator(ctx, &op)? {
            let slashed =
                slash_redelegation(ctx, &validator, red, infraction_height, slash_factor)?;
            if slashed.is_zero() {
                continue;
            }
            remaining = remaining.checked_sub(&slashed).map_err(math_err)?;
        }
    }

    settle_validator(ctx, validator, &op, remaining, h.as_ref())
}

// Historical stake is accounted for by the release-specific scans.
// The SDK then caps the remaining charge against the validator's stake.
fn settle_validator(
    ctx: &mut Context<'_>,
    validator: Validator,
    op: &[u8],
    remaining: Int,
    hooks: &dyn hooks::StakingHooks,
) -> Result<Int> {
    let Some(plan) =
        validator_slash(ctx.sdk_version(), remaining, &validator.tokens).map_err(math_err)?
    else {
        return Ok(Int::zero());
    };
    if let Some(fraction) = plan.fraction {
        let result = hooks.before_validator_slashed(ctx, op, &fraction);
        if ctx.is_sdk_v046() {
            keep_panic(result)?;
        }
    }
    let validator = remove_validator_tokens(ctx, validator, &plan.burn)?;
    let pool = validator
        .status
        .pool()
        .ok_or_else(|| sdk::error::go_panic("invalid validator status"))?;
    crate::validator::burn_tokens(ctx, pool, &plan.burn)?;
    Ok(plan.burn)
}

/// `SlashUnbondingDelegation`.
pub fn slash_unbonding_delegation(
    ctx: &mut Context<'_>,
    mut ubd: UnbondingDelegation,
    infraction_height: i64,
    slash_factor: &LegacyDec,
) -> Result<Int> {
    let mut slash = UnbondingSlash::new(
        ctx.sdk_version(),
        infraction_height,
        sdk::time::to_nanos(&ctx.header.time),
        slash_factor,
    );
    for i in 0..ubd.entries.len() {
        let entry = &ubd.entries[i];
        let Some(balance) = slash
            .apply(entry.as_entry(), entry.on_hold())
            .map_err(math_err)?
        else {
            continue;
        };
        // Each debit rewrites the whole delegation before the next entry.
        ubd.entries[i].balance = balance;
        store::set_ubd(ctx, &ubd)?;
    }
    burn_not_bonded_tokens(ctx, slash.burned())?;
    Ok(slash.assessed().clone())
}

/// `SlashRedelegation`.
pub fn slash_redelegation(
    ctx: &mut Context<'_>,
    _src: &Validator,
    red: Redelegation,
    infraction_height: i64,
    slash_factor: &LegacyDec,
) -> Result<Int> {
    let legacy = ctx.is_sdk_v046();
    // The old keeper decoded addresses only when there were shares to
    // unbond. Newer keepers look up pending withdrawals first.
    let addresses = || -> Result<_> {
        let dst = crate::addr::val_from_string(&red.validator_dst_address)?;
        let del = crate::addr::acc_from_string(&red.delegator_address)?;
        Ok((del, dst))
    };
    let modern = (!legacy).then(addresses).transpose()?;
    let mut slash = RedelegationSlash::new(
        ctx.sdk_version(),
        infraction_height,
        sdk::time::to_nanos(&ctx.header.time),
        slash_factor,
    );
    for entry in &red.entries {
        let Some(mut debit) = slash
            .assess(RedelegationEntry {
                creation_height: entry.creation_height,
                completion_ns: sdk::time::to_nanos(&entry.completion_time),
                on_hold: entry.on_hold(),
                initial_balance: &entry.initial_balance,
                shares_dst: &entry.shares_dst,
            })
            .map_err(math_err)?
        else {
            continue;
        };
        if let Some((del, dst)) = &modern
            && debit.check_unbonding()
            && let Some(mut ubd) = store::get_ubd(ctx, del, dst)?
        {
            for i in 0..ubd.entries.len() {
                let e = &ubd.entries[i];
                if let Some(next) = debit.apply(e.as_entry(), e.on_hold()).map_err(math_err)? {
                    ubd.entries[i].balance = next;
                    store::set_ubd(ctx, &ubd)?;
                }
            }
        }
        let Some(requested) = debit.shares().map_err(math_err)? else {
            continue;
        };
        let delayed;
        let (del, dst) = if let Some(decoded) = &modern {
            decoded
        } else {
            delayed = addresses()?;
            &delayed
        };
        let Some(d) = store::get_delegation(ctx, del, dst)? else {
            continue;
        };
        let burn = unbond(ctx, del, dst, &requested.min(d.shares));
        let (tokens, dst_v) = if legacy {
            let tokens = burn.map_err(|e| {
                sdk::error::go_panic(format!("error unbonding delegator: {}", e.log))
            })?;
            let dst_v = store::get_validator(ctx, dst)?
                .ok_or_else(|| sdk::error::go_panic("destination validator not found"))?;
            (tokens, dst_v)
        } else {
            (burn?, store::validator(ctx, dst)?)
        };
        slash
            .record_unbond(dst_v.status, &tokens)
            .map_err(|err| match err {
                BurnError::UnknownStatus => sdk::error::go_panic("unknown validator status"),
                BurnError::Arithmetic(e) => math_err(e),
            })?;
    }
    let totals = slash.finish();
    burn_bonded_tokens(ctx, &totals.bonded)?;
    burn_not_bonded_tokens(ctx, &totals.not_bonded)?;
    Ok(totals.assessed)
}

/// cosmos-sdk v0.46 `Slash`: unlike v0.50 it runs the before-slashed hook
/// and rewrites the validator even when nothing is burned (a zero
/// fraction still records a distribution slash event), its hook errors
/// are dropped (the distribution hook fails only by panicking), and
/// redelegation slashing only unbonds from the destination.
fn slash_v046(
    ctx: &mut Context<'_>,
    cons: &[u8],
    infraction_height: i64,
    power: i64,
    slash_factor: &LegacyDec,
) -> Result<Int> {
    if slash_factor.is_negative() {
        return Err(sdk::error::go_panic(format!(
            "attempted to slash with a negative slash factor: {slash_factor}"
        )));
    }
    let slash_amount = PowerReduction::default()
        .slash_target(power, slash_factor)
        .map_err(math_err)?;
    let Some(validator) = store::get_validator_by_cons_addr(ctx, cons)? else {
        // Go logs a warning and ignores the slash.
        return Ok(Int::zero());
    };
    if validator.is_unbonded() {
        return Err(sdk::error::go_panic(format!(
            "should not be slashing unbonded validator: {}",
            validator.operator_address
        )));
    }
    let op = validator.operator()?;
    let h = hooks::hooks();
    keep_panic(h.before_validator_modified(ctx, &op))?;

    let mut remaining = slash_amount;
    let height = ctx.header.height;
    if infraction_height > height {
        return Err(sdk::error::go_panic(format!(
            "impossible attempt to slash future infraction at height {infraction_height} but we are at height {height}"
        )));
    } else if infraction_height < height {
        for ubd in store::get_ubds_from_validator(ctx, &op)? {
            let slashed = slash_unbonding_delegation(ctx, ubd, infraction_height, slash_factor)?;
            if slashed.is_zero() {
                continue;
            }
            remaining = remaining.checked_sub(&slashed).map_err(math_err)?;
        }
        for red in store::get_reds_from_src_validator(ctx, &op)? {
            let slashed =
                slash_redelegation(ctx, &validator, red, infraction_height, slash_factor)?;
            if slashed.is_zero() {
                continue;
            }
            remaining = remaining.checked_sub(&slashed).map_err(math_err)?;
        }
    }

    settle_validator(ctx, validator, &op, remaining, h.as_ref())
}

/// A hook's result in a v0.46 `Slash`: Go drops the returned error, but a
/// Go panic inside the hook still unwinds.
fn keep_panic(r: Result<()>) -> Result<()> {
    match r {
        Err(e) if e.is_panic() => Err(e),
        _ => Ok(()),
    }
}
