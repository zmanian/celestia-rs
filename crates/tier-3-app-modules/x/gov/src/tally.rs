//! `Keeper.Tally` (staking-weighted vote tally).

use celestia_proto::cosmos::gov::v1::{Proposal, TallyResult, WeightedVoteOption};
use cosmos_sdk_coins::governance::{
    CountError, Tally as VoteTally, TallyParams, ValidatorPower, VoteCounter, defer_vote_removal,
};
use math::LegacyDec;
use sdk::version::{CosmosSdk, SdkVersion};
use sdk::{Context, Result};

use crate::keeper::{decode, parse_dec};
use crate::{STORE_KEY, get_params};

fn math_err(e: math::MathError) -> sdk::SdkError {
    sdk::error::go_panic(e.panic_message())
}

/// Outcome of a tally.
#[derive(Debug, Clone, PartialEq)]
pub struct Tally {
    /// The proposal passes.
    pub passes: bool,
    /// Deposits are burned.
    pub burn_deposits: bool,
    /// Final tally.
    pub result: TallyResult,
}

fn count_error(error: CountError) -> sdk::SdkError {
    match error {
        CountError::Arithmetic(err) => math_err(err),
        CountError::UnknownChoice(_) => sdk::error::go_panic(error.to_string()),
    }
}

/// Stake-weighted votes before the deposit and approval decisions.
#[derive(Debug, Clone, PartialEq)]
pub struct Counted(VoteTally);

impl Counted {
    /// `NewTallyResultFromMap`.
    #[must_use]
    pub fn result(&self) -> TallyResult {
        let [yes, abstain, no, veto] = self.0.counts();
        TallyResult {
            yes_count: yes.to_string(),
            abstain_count: abstain.to_string(),
            no_count: no.to_string(),
            no_with_veto_count: veto.to_string(),
        }
    }

    fn decide(
        &self,
        ctx: &mut Context<'_>,
        sdk: SdkVersion,
        expedited: bool,
        params: impl FnOnce(&mut Context<'_>) -> Result<TallyParams>,
    ) -> Result<Tally> {
        let decision = self.0.decide(
            ctx,
            sdk,
            expedited,
            params,
            x_staking::validator::total_bonded_tokens,
            math_err,
        )?;
        Ok(Tally {
            passes: decision.passes,
            burn_deposits: decision.burn_deposits,
            result: self.result(),
        })
    }
}

/// Count the proposal's votes and remove them in the executing SDK's order.
pub fn count_votes(ctx: &mut Context<'_>, proposal_id: u64) -> Result<Counted> {
    // Go keys `currValidators` by the operator address string exactly as stored
    // (`validator.GetOperator()`), not by its decoded bytes. A validator whose
    // stored operator address is valid Bech32 in a non-canonical form (e.g. all
    // uppercase) therefore only matches lookups using that exact string. Mirror
    // that, and skip validators whose operator address fails to decode.
    let bonded = x_staking::store::get_bonded_validators_by_power(ctx)?
        .into_iter()
        .filter(|v| v.operator().is_ok())
        .map(|v| {
            (
                v.operator_address,
                ValidatorPower::new(v.tokens, v.delegator_shares),
            )
        });
    let mut counter = VoteCounter::new(bonded, |o: &WeightedVoteOption| {
        (o.option, o.weight.as_str())
    });
    let prefix = cosmos_sdk_store::governance::votes(proposal_id);
    let defer = defer_vote_removal(ctx.sdk_version());
    let mut pending = Vec::new();
    {
        let mut it = ctx.prefix_iter(STORE_KEY, &prefix)?;
        while let Some((key, value)) = it.next(ctx)? {
            let vote: celestia_proto::cosmos::gov::v1::Vote = decode(&value)?;
            let voter = sdk::address::acc_from_bech32(&vote.voter)?;
            // Go: `ValidatorAddressCodec().BytesToString(voter)`, i.e. the canonical
            // lowercase valoper string.
            let voter_val = x_staking::addr::val_to_string(&voter)?;
            let mut dit =
                ctx.prefix_iter(x_staking::STORE_KEY, &x_staking::keys::delegations(&voter))?;
            while let Some((_, dv)) = dit.next(ctx)? {
                let d = x_staking::types::Delegation::decode(&dv)?;
                // Go: `currValidators[delegation.GetValidatorAddr()]`, a string lookup.
                counter
                    .record_delegation(&d.validator_address, &d.shares, &vote.options)
                    .map_err(count_error)?;
            }
            counter.record_validator(&voter_val, vote.options);
            if defer {
                pending.push(key);
            } else {
                ctx.delete(STORE_KEY, &key)?;
            }
        }
    }
    // The upstream keeper waits until Votes.Walk has succeeded.
    for key in pending {
        ctx.delete(STORE_KEY, &key)?;
    }

    Ok(Counted(counter.finish().map_err(count_error)?))
}

/// v0.46 reads the parameters from the legacy parameter subspace and
/// applies fixed deposit rules. The keeper reads stake twice if nonzero.
pub fn tally_legacy(
    ctx: &mut Context<'_>,
    proposal_id: u64,
    read: impl FnOnce(&mut Context<'_>) -> Result<[LegacyDec; 3]>,
) -> Result<Tally> {
    let counted = count_votes(ctx, proposal_id)?;
    counted.decide(ctx, SdkVersion::Celestia(CosmosSdk::V0_46), false, |ctx| {
        let [quorum, threshold, veto_threshold] = read(ctx)?;
        Ok(TallyParams {
            quorum,
            threshold,
            veto_threshold,
            expedited_threshold: LegacyDec::zero(),
            burn_vote_quorum: false,
            burn_vote_veto: true,
        })
    })
}

/// Tally a v1 proposal using the parameters in the governance store.
pub fn tally(ctx: &mut Context<'_>, proposal: &Proposal) -> Result<Tally> {
    let sdk = ctx.sdk_version();
    let counted = count_votes(ctx, proposal.id)?;
    counted.decide(ctx, sdk, proposal.expedited, |ctx| {
        let params = get_params(ctx)?;
        Ok(TallyParams {
            quorum: parse_dec(&params.quorum).unwrap_or_default(),
            threshold: parse_dec(&params.threshold).unwrap_or_default(),
            expedited_threshold: parse_dec(&params.expedited_threshold).unwrap_or_default(),
            veto_threshold: parse_dec(&params.veto_threshold).unwrap_or_default(),
            burn_vote_quorum: params.burn_vote_quorum,
            burn_vote_veto: params.burn_vote_veto,
        })
    })
}
