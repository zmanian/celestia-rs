//! `Keeper.Tally` (staking-weighted vote tally).

use std::collections::BTreeMap;

use celestia_proto::cosmos::gov::v1::{Proposal, TallyResult, WeightedVoteOption};
use cosmos_sdk_coins::governance::{
    CountError, Tally as VoteTally, TallyParams, ValidatorPower, defer_vote_removal,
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

struct ValGovInfo {
    power: ValidatorPower,
    vote: Vec<WeightedVoteOption>,
}

fn add_weighted(
    tally: &mut VoteTally,
    power: &LegacyDec,
    options: &[WeightedVoteOption],
) -> Result<()> {
    let votes = options.iter().map(|o| (o.option, o.weight.as_str()));
    tally.record(power, votes).map_err(|e| match e {
        CountError::Arithmetic(err) => math_err(err),
        CountError::UnknownChoice(_) => sdk::error::go_panic(e.to_string()),
    })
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
    let mut tally = VoteTally::default();
    // Go keys `currValidators` by the operator address string exactly as stored
    // (`validator.GetOperator()`), not by its decoded bytes. A validator whose
    // stored operator address is valid Bech32 in a non-canonical form (e.g. all
    // uppercase) therefore only matches lookups using that exact string. Mirror
    // that, and skip validators whose operator address fails to decode.
    let mut vals: BTreeMap<String, ValGovInfo> = BTreeMap::new();
    for v in x_staking::store::get_bonded_validators_by_power(ctx)? {
        if v.operator().is_err() {
            continue;
        }
        vals.insert(
            v.operator_address.clone(),
            ValGovInfo {
                power: ValidatorPower::new(v.tokens, v.delegator_shares),
                vote: Vec::new(),
            },
        );
    }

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
            if let Some(val) = vals.get_mut(&voter_val) {
                val.vote.clone_from(&vote.options);
            }
            let mut dit =
                ctx.prefix_iter(x_staking::STORE_KEY, &x_staking::keys::delegations(&voter))?;
            while let Some((_, dv)) = dit.next(ctx)? {
                let d = x_staking::types::Delegation::decode(&dv)?;
                // Go: `currValidators[delegation.GetValidatorAddr()]`, a string lookup.
                if let Some(val) = vals.get_mut(&d.validator_address) {
                    let power = val.power.delegate(&d.shares).map_err(math_err)?;
                    add_weighted(&mut tally, &power, &vote.options)?;
                }
            }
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

    // Go iterates a map here; the result is order-independent because each
    // validator's power is computed on its own and only summed.
    for val in vals.values() {
        if val.vote.is_empty() {
            continue;
        }
        let power = val.power.remaining().map_err(math_err)?;
        add_weighted(&mut tally, &power, &val.vote)?;
    }
    Ok(Counted(tally))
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
