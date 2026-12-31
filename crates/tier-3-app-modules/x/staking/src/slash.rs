//! Slashing (`keeper/slash.go`).

use cosmos_sdk_coins::staking::{
    BurnError, PowerReduction, RedelegationEntry, RedelegationSlash, SlashCharge, SlashError,
    SlashKeeper, UnbondingSlash,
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
    let legacy = ctx.is_sdk_v046();
    let failure = |text: String| {
        if legacy {
            sdk::error::go_panic(text)
        } else {
            sdk::error::internal(text)
        }
    };
    if slash_factor.is_negative() {
        return Err(failure(format!(
            "attempted to slash with a negative slash factor: {slash_factor}"
        )));
    }
    let charge = SlashCharge::new(
        ctx.sdk_version(),
        &PowerReduction::default(),
        infraction_height,
        power,
        slash_factor,
    )
    .map_err(math_err)?;
    let Some(validator) = store::get_validator_by_cons_addr(ctx, cons)? else {
        // Go logs a warning and ignores the slash.
        return Ok(Int::zero());
    };
    if validator.is_unbonded() {
        return Err(failure(format!(
            "should not be slashing unbonded validator: {}",
            validator.operator_address
        )));
    }
    let height = ctx.header.height;
    let tokens = validator.tokens.clone();
    let keeper = Adapter {
        ctx,
        op: validator.operator()?,
        validator,
        hooks: hooks::hooks(),
    };
    charge.execute(height, &tokens, keeper).map_err(|error| match error {
        SlashError::Keeper(error) => error,
        SlashError::Arithmetic(error) => math_err(error),
        SlashError::FutureHeight => failure(format!(
            "impossible attempt to slash future infraction at height {infraction_height} but we are at height {height}"
        )),
    })
}

struct Adapter<'a, 's> {
    ctx: &'a mut Context<'s>,
    op: Vec<u8>,
    validator: Validator,
    hooks: std::sync::Arc<dyn hooks::StakingHooks>,
}

impl Adapter<'_, '_> {
    // Both Go keepers drop returned hook errors. In the embedded v0.46
    // keeper a panic inside the hook still unwinds the call.
    fn hook(&self, result: Result<()>) -> Result<()> {
        match result {
            Err(error) if self.ctx.is_sdk_v046() && error.is_panic() => Err(error),
            _ => Ok(()),
        }
    }
}

impl SlashKeeper for Adapter<'_, '_> {
    type Error = sdk::SdkError;
    type Unbonding = UnbondingDelegation;
    type Redelegation = Redelegation;

    fn before_modified(&mut self) -> Result<()> {
        let result = self.hooks.before_validator_modified(self.ctx, &self.op);
        self.hook(result)
    }

    fn unbondings(&mut self) -> Result<Vec<UnbondingDelegation>> {
        store::get_ubds_from_validator(self.ctx, &self.op)
    }

    fn slash_unbonding(
        &mut self,
        record: UnbondingDelegation,
        height: i64,
        factor: &LegacyDec,
    ) -> Result<Int> {
        slash_unbonding_delegation(self.ctx, record, height, factor)
    }

    fn redelegations(&mut self) -> Result<Vec<Redelegation>> {
        store::get_reds_from_src_validator(self.ctx, &self.op)
    }

    fn slash_redelegation(
        &mut self,
        record: Redelegation,
        height: i64,
        factor: &LegacyDec,
    ) -> Result<Int> {
        slash_redelegation(self.ctx, &self.validator, record, height, factor)
    }

    fn before_slashed(&mut self, fraction: &LegacyDec) -> Result<()> {
        let result = self
            .hooks
            .before_validator_slashed(self.ctx, &self.op, fraction);
        self.hook(result)
    }

    fn remove_and_burn(self, tokens: &Int) -> Result<()> {
        let validator = remove_validator_tokens(self.ctx, self.validator, tokens)?;
        let pool = validator
            .status
            .pool()
            .ok_or_else(|| sdk::error::go_panic("invalid validator status"))?;
        crate::validator::burn_tokens(self.ctx, pool, tokens)
    }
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
