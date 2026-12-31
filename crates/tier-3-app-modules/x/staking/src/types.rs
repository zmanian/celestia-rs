//! Staking state types with exact gogoproto encodings.
//!
//! `math.Int` / `math.LegacyDec` customtype string fields are stored as
//! `Marshal()` text (`LegacyDec` as its scaled integer), while proto3 JSON
//! carries decimal strings; [`Repr`] selects which form a proto holds.

use cosmos_sdk_store::staking::UnbondingId;
use std::fmt::Write as _;

use celestia_proto::Any;
use celestia_proto::celestia_core_proto::abci::ValidatorUpdate;
use celestia_proto::cosmos::staking::v1beta1 as pb;
use cosmos_sdk_coins::staking::{Description, ExchangeError, ExchangeRate, PowerReduction};
use math::{Int, LegacyDec};
use prost::Message;
use protobuf_wkt::{Duration, Timestamp};
use sdk::error::sdk as errs;
use sdk::{Result, SdkError};

use crate::addr::PubKey;
use crate::errors;

/// How customtype string fields of a proto are represented.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repr {
    /// Binary store/wire form (`Marshal()` text).
    Wire,
    /// Proto3 JSON form (decimal strings).
    Json,
}

/// Maps a math error to the error Go would raise (a panic in most paths).
#[must_use]
pub fn math_err(e: math::MathError) -> SdkError {
    sdk::error::go_panic(e.panic_message())
}

fn exchange_error(error: ExchangeError) -> SdkError {
    match error {
        ExchangeError::NoBacking => errors::insufficient_shares(),
        ExchangeError::ExceedsDelegation => errs::invalid_request("invalid shares amount"),
        ExchangeError::ExceedsValidator => sdk::error::go_panic(error.to_string()),
        ExchangeError::Arithmetic(e) => math_err(e),
    }
}

pub(crate) fn dec(s: &str, r: Repr) -> Result<LegacyDec> {
    match r {
        Repr::Wire => LegacyDec::unmarshal(s.as_bytes()).map_err(math_err),
        Repr::Json => LegacyDec::from_str_go(s).map_err(|e| errs::json_unmarshal(e.to_string())),
    }
}

pub(crate) fn int(s: &str, r: Repr) -> Result<Int> {
    match r {
        Repr::Wire => Int::unmarshal(s.as_bytes()).map_err(math_err),
        Repr::Json => Int::parse(s).map_err(|e| errs::json_unmarshal(e.to_string())),
    }
}

/// `LegacyDec.Marshal()` as a proto string.
#[must_use]
pub fn dec_str(d: &LegacyDec) -> String {
    String::from_utf8_lossy(&d.marshal()).into_owned()
}

/// `Int.Marshal()` as a proto string.
#[must_use]
pub fn int_str(i: &Int) -> String {
    i.to_string()
}

/// `sdk.DefaultPowerReduction` (10^6).
#[must_use]
pub fn power_reduction() -> Int {
    PowerReduction::default().units
}

/// `sdk.TokensToConsensusPower`.
pub fn tokens_to_consensus_power(tokens: &Int) -> Result<i64> {
    PowerReduction::default()
        .potential(tokens)
        .map_err(power_error)
}

pub(super) fn power_error(error: math::MathError) -> SdkError {
    match error {
        math::MathError::ConversionOutOfRange => sdk::error::go_panic("Int64() out of bound"),
        other => math_err(other),
    }
}

/// `sdk.TokensFromConsensusPower`.
pub fn tokens_from_consensus_power(power: i64) -> Result<Int> {
    PowerReduction::default().tokens(power).map_err(math_err)
}

pub use cosmos_sdk_coins::staking::BondStatus;

/// `Commission`.
#[derive(Debug, Clone, PartialEq)]
pub struct Commission {
    /// Current rate.
    pub rate: LegacyDec,
    /// Maximum rate.
    pub max_rate: LegacyDec,
    /// Maximum daily increase.
    pub max_change_rate: LegacyDec,
    /// Last change time.
    pub update_time: Timestamp,
}

fn commission_error(error: cosmos_sdk_coins::staking::CommissionError) -> SdkError {
    use cosmos_sdk_coins::staking::CommissionError as Failure;
    match error {
        Failure::Negative => errors::commission_negative(),
        Failure::AboveOne => errors::commission_huge(),
        Failure::AboveMaximum => errors::commission_gt_max_rate(),
        Failure::TooSoon => errors::commission_update_time(),
        Failure::NegativeChange => errors::commission_change_rate_negative(),
        Failure::ChangeAboveMaximum => errors::commission_change_rate_gt_max_rate(),
        Failure::IncreaseTooLarge => errors::commission_gt_max_change_rate(),
        Failure::Arithmetic(error) => math_err(error),
    }
}

impl Commission {
    fn rates(&self) -> cosmos_sdk_coins::staking::CommissionRates<'_> {
        cosmos_sdk_coins::staking::CommissionRates {
            rate: &self.rate,
            max_rate: &self.max_rate,
            max_change_rate: &self.max_change_rate,
        }
    }

    /// Validate initial rates in SDK field order.
    pub fn validate_rates(&self) -> Result<()> {
        self.rates().validate().map_err(commission_error)
    }

    /// Validate an edit using the SDK's saturating timestamp subtraction.
    pub fn validate_new_rate(&self, new_rate: &LegacyDec, block_time: &Timestamp) -> Result<()> {
        let elapsed = sdk::time::sub(block_time, &self.update_time);
        self.rates()
            .validate_new_rate(new_rate, elapsed)
            .map_err(commission_error)
    }

    fn rates_proto(&self) -> pb::CommissionRates {
        pb::CommissionRates {
            rate: dec_str(&self.rate),
            max_rate: dec_str(&self.max_rate),
            max_change_rate: dec_str(&self.max_change_rate),
        }
    }

    /// To proto.
    #[must_use]
    pub fn to_proto(&self) -> pb::Commission {
        pb::Commission {
            commission_rates: Some(self.rates_proto()),
            update_time: Some(self.update_time),
        }
    }

    /// From proto.
    pub fn from_proto(p: &pb::Commission, r: Repr) -> Result<Self> {
        let rates = p.commission_rates.clone().unwrap_or_default();
        Ok(Self {
            rate: dec(&rates.rate, r)?,
            max_rate: dec(&rates.max_rate, r)?,
            max_change_rate: dec(&rates.max_change_rate, r)?,
            update_time: p.update_time.unwrap_or_else(sdk::time::go_zero),
        })
    }

    /// Go `Commission.String()` (`proto.CompactTextString`).
    #[must_use]
    pub fn compact_text(&self) -> String {
        let r = self.rates_proto();
        let mut t = String::new();
        if self.update_time.seconds != 0 {
            let _ = write!(t, "seconds:{} ", self.update_time.seconds);
        }
        if self.update_time.nanos != 0 {
            let _ = write!(t, "nanos:{} ", self.update_time.nanos);
        }
        format!(
            "commission_rates:<rate:\"{}\" max_rate:\"{}\" max_change_rate:\"{}\" > update_time:<{t}> ",
            r.rate, r.max_rate, r.max_change_rate
        )
    }
}

/// `Validator`.
#[derive(Debug, Clone, PartialEq)]
pub struct Validator {
    /// Operator address (bech32 valoper).
    pub operator_address: String,
    /// Consensus public key.
    pub consensus_pubkey: Option<Any>,
    /// Jailed flag.
    pub jailed: bool,
    /// Bond status.
    pub status: BondStatus,
    /// Delegated tokens.
    pub tokens: Int,
    /// Total delegator shares.
    pub delegator_shares: LegacyDec,
    /// Description.
    pub description: pb::Description,
    /// Height at which unbonding started.
    pub unbonding_height: i64,
    /// Time at which unbonding completes.
    pub unbonding_time: Timestamp,
    /// Commission.
    pub commission: Commission,
    /// Minimum self delegation.
    pub min_self_delegation: Int,
    /// Unbonding on-hold reference count.
    pub unbonding_on_hold_ref_count: i64,
    /// Unbonding operation IDs.
    pub unbonding_ids: Vec<u64>,
}

impl Validator {
    /// `NewValidator`.
    #[must_use]
    pub fn new(operator: String, pubkey: Any, description: pb::Description) -> Self {
        Self {
            operator_address: operator,
            consensus_pubkey: Some(pubkey),
            jailed: false,
            status: BondStatus::Unbonded,
            tokens: Int::zero(),
            delegator_shares: LegacyDec::zero(),
            description,
            unbonding_height: 0,
            unbonding_time: sdk::time::unix_epoch(),
            commission: Commission {
                rate: LegacyDec::zero(),
                max_rate: LegacyDec::zero(),
                max_change_rate: LegacyDec::zero(),
                update_time: sdk::time::unix_epoch(),
            },
            min_self_delegation: Int::one(),
            unbonding_on_hold_ref_count: 0,
            unbonding_ids: Vec::new(),
        }
    }

    /// From proto.
    pub fn from_proto(p: &pb::Validator, r: Repr) -> Result<Self> {
        Ok(Self {
            operator_address: p.operator_address.clone(),
            consensus_pubkey: p.consensus_pubkey.clone(),
            jailed: p.jailed,
            status: BondStatus::from_i32(p.status),
            tokens: int(&p.tokens, r)?,
            delegator_shares: dec(&p.delegator_shares, r)?,
            description: p.description.clone().unwrap_or_default(),
            unbonding_height: p.unbonding_height,
            unbonding_time: p.unbonding_time.unwrap_or_else(sdk::time::go_zero),
            commission: Commission::from_proto(&p.commission.clone().unwrap_or_default(), r)?,
            min_self_delegation: int(&p.min_self_delegation, r)?,
            unbonding_on_hold_ref_count: p.unbonding_on_hold_ref_count,
            unbonding_ids: p.unbonding_ids.clone(),
        })
    }

    /// To proto (store form).
    #[must_use]
    pub fn to_proto(&self) -> pb::Validator {
        pb::Validator {
            operator_address: self.operator_address.clone(),
            consensus_pubkey: self.consensus_pubkey.clone(),
            jailed: self.jailed,
            status: self.status as i32,
            tokens: int_str(&self.tokens),
            delegator_shares: dec_str(&self.delegator_shares),
            description: Some(self.description.clone()),
            unbonding_height: self.unbonding_height,
            unbonding_time: Some(self.unbonding_time),
            commission: Some(self.commission.to_proto()),
            min_self_delegation: int_str(&self.min_self_delegation),
            unbonding_on_hold_ref_count: self.unbonding_on_hold_ref_count,
            unbonding_ids: self.unbonding_ids.clone(),
        }
    }

    /// Store encoding.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.to_proto().encode_to_vec()
    }

    /// Store decoding.
    pub fn decode(b: &[u8]) -> Result<Self> {
        let p = pb::Validator::decode(b).map_err(|e| errs::json_unmarshal(e.to_string()))?;
        Self::from_proto(&p, Repr::Wire)
    }

    /// Operator address bytes.
    pub fn operator(&self) -> Result<Vec<u8>> {
        crate::addr::val_from_string(&self.operator_address)
    }

    /// Consensus public key.
    pub fn pubkey(&self) -> Result<PubKey> {
        let any = self
            .consensus_pubkey
            .as_ref()
            .ok_or_else(|| errs::invalid_type("expecting cryptotypes.PubKey, got <nil>"))?;
        PubKey::from_any(any)
    }

    /// `GetConsAddr`.
    pub fn cons_addr(&self) -> Result<Vec<u8>> {
        self.pubkey()?.address()
    }

    /// `IsBonded`.
    #[must_use]
    pub fn is_bonded(&self) -> bool {
        self.status == BondStatus::Bonded
    }

    /// `IsUnbonded`.
    #[must_use]
    pub fn is_unbonded(&self) -> bool {
        self.status == BondStatus::Unbonded
    }

    /// `IsUnbonding`.
    #[must_use]
    pub fn is_unbonding(&self) -> bool {
        self.status == BondStatus::Unbonding
    }

    /// Token and share balances for staking and distribution conversions.
    #[must_use]
    pub fn exchange_rate(&self) -> ExchangeRate<'_> {
        ExchangeRate {
            tokens: &self.tokens,
            shares: &self.delegator_shares,
        }
    }

    /// `InvalidExRate`.
    #[must_use]
    pub fn invalid_ex_rate(&self) -> bool {
        self.exchange_rate().is_invalid()
    }

    /// `TokensFromShares`.
    pub fn tokens_from_shares(&self, shares: &LegacyDec) -> Result<LegacyDec> {
        self.exchange_rate()
            .tokens_from_shares(shares)
            .map_err(math_err)
    }

    /// `TokensFromSharesTruncated`.
    pub fn tokens_from_shares_truncated(&self, shares: &LegacyDec) -> Result<LegacyDec> {
        self.exchange_rate()
            .tokens_from_shares_truncated(shares)
            .map_err(math_err)
    }

    /// `SharesFromTokens`.
    pub fn shares_from_tokens(&self, amt: &Int) -> Result<LegacyDec> {
        if self.tokens.is_zero() {
            return Err(errors::insufficient_shares());
        }
        self.exchange_rate()
            .shares_from_tokens(amt)
            .map_err(math_err)
    }

    /// `SharesFromTokensTruncated`.
    pub fn shares_from_tokens_truncated(&self, amt: &Int) -> Result<LegacyDec> {
        if self.tokens.is_zero() {
            return Err(errors::insufficient_shares());
        }
        self.exchange_rate()
            .shares_from_tokens_truncated(amt)
            .map_err(math_err)
    }

    /// `ConsensusPower`.
    pub fn consensus_power(&self) -> Result<i64> {
        PowerReduction::default()
            .consensus(&self.tokens, self.is_bonded())
            .map_err(power_error)
    }

    /// `PotentialConsensusPower`.
    pub fn potential_consensus_power(&self) -> Result<i64> {
        tokens_to_consensus_power(&self.tokens)
    }

    /// `AddTokensFromDel`: returns the issued shares.
    pub fn add_tokens_from_del(&mut self, amount: &Int) -> Result<LegacyDec> {
        let update = self
            .exchange_rate()
            .add_tokens_from_delegation(amount)
            .map_err(exchange_error)?;
        self.tokens = update.tokens;
        self.delegator_shares = update.shares;
        Ok(update.issued)
    }

    /// `RemoveTokens`.
    pub fn remove_tokens(&mut self, tokens: &Int) -> Result<()> {
        if tokens.is_negative() {
            return Err(sdk::error::go_panic(format!(
                "should not happen: trying to remove negative tokens {tokens}"
            )));
        }
        if self.tokens < *tokens {
            return Err(sdk::error::go_panic(format!(
                "should not happen: only have {} tokens, trying to remove {tokens}",
                self.tokens
            )));
        }
        self.tokens = self.tokens.checked_sub(tokens).map_err(math_err)?;
        Ok(())
    }

    /// `ValidateUnbondAmount` after loading the validator and delegation.
    pub(crate) fn unbond_shares(&self, amount: &Int, held: &LegacyDec) -> Result<LegacyDec> {
        self.exchange_rate()
            .unbond_shares(amount, held)
            .map_err(exchange_error)
    }

    /// `RemoveDelShares` returns the tokens released by the redeemed shares.
    pub fn remove_del_shares(&mut self, del_shares: &LegacyDec) -> Result<Int> {
        let result = self
            .exchange_rate()
            .remove_shares(del_shares)
            .map_err(exchange_error)?;
        self.tokens = result.tokens;
        self.delegator_shares = result.shares;
        Ok(result.payout)
    }

    /// `ABCIValidatorUpdate`.
    pub fn abci_update(&self) -> Result<ValidatorUpdate> {
        Ok(ValidatorUpdate {
            pub_key: Some(self.pubkey()?.to_cmt()),
            power: self.consensus_power()?,
        })
    }

    /// `ABCIValidatorUpdateZero`.
    pub fn abci_update_zero(&self) -> Result<ValidatorUpdate> {
        Ok(ValidatorUpdate {
            pub_key: Some(self.pubkey()?.to_cmt()),
            power: 0,
        })
    }
}

/// `Delegation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Delegation {
    /// Delegator (bech32).
    pub delegator_address: String,
    /// Validator (bech32 valoper).
    pub validator_address: String,
    /// Shares.
    pub shares: LegacyDec,
}

impl Delegation {
    /// From proto.
    pub fn from_proto(p: &pb::Delegation, r: Repr) -> Result<Self> {
        Ok(Self {
            delegator_address: p.delegator_address.clone(),
            validator_address: p.validator_address.clone(),
            shares: dec(&p.shares, r)?,
        })
    }

    /// Store encoding.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        pb::Delegation {
            delegator_address: self.delegator_address.clone(),
            validator_address: self.validator_address.clone(),
            shares: dec_str(&self.shares),
        }
        .encode_to_vec()
    }

    /// Store decoding.
    pub fn decode(b: &[u8]) -> Result<Self> {
        let p = pb::Delegation::decode(b).map_err(|e| errs::json_unmarshal(e.to_string()))?;
        Self::from_proto(&p, Repr::Wire)
    }
}

/// `UnbondingDelegationEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct UbdEntry {
    /// Creation height.
    pub creation_height: i64,
    /// Completion time.
    pub completion_time: Timestamp,
    /// Initial balance.
    pub initial_balance: Int,
    /// Remaining balance.
    pub balance: Int,
    /// Unbonding ID.
    pub unbonding_id: u64,
    /// On-hold reference count.
    pub unbonding_on_hold_ref_count: i64,
}

impl UbdEntry {
    pub(crate) fn as_entry(&self) -> cosmos_sdk_coins::staking::UnbondingEntry<'_> {
        cosmos_sdk_coins::staking::UnbondingEntry {
            creation_height: self.creation_height,
            completion_ns: sdk::time::to_nanos(&self.completion_time),
            initial_balance: &self.initial_balance,
            balance: &self.balance,
        }
    }

    /// `IsMature`.
    #[must_use]
    pub fn is_mature(&self, now: &Timestamp) -> bool {
        !sdk::time::after(&self.completion_time, now)
    }

    /// `OnHold`.
    #[must_use]
    pub fn on_hold(&self) -> bool {
        self.unbonding_on_hold_ref_count > 0
    }
}

/// `UnbondingDelegation`.
#[derive(Debug, Clone, PartialEq)]
pub struct UnbondingDelegation {
    /// Delegator (bech32).
    pub delegator_address: String,
    /// Validator (bech32 valoper).
    pub validator_address: String,
    /// Entries.
    pub entries: Vec<UbdEntry>,
}

impl UnbondingDelegation {
    /// From proto.
    pub fn from_proto(p: &pb::UnbondingDelegation, r: Repr) -> Result<Self> {
        Ok(Self {
            delegator_address: p.delegator_address.clone(),
            validator_address: p.validator_address.clone(),
            entries: p
                .entries
                .iter()
                .map(|e| {
                    Ok(UbdEntry {
                        creation_height: e.creation_height,
                        completion_time: e.completion_time.unwrap_or_else(sdk::time::go_zero),
                        initial_balance: int(&e.initial_balance, r)?,
                        balance: int(&e.balance, r)?,
                        unbonding_id: e.unbonding_id,
                        unbonding_on_hold_ref_count: e.unbonding_on_hold_ref_count,
                    })
                })
                .collect::<Result<_>>()?,
        })
    }

    /// Store encoding.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        pb::UnbondingDelegation {
            delegator_address: self.delegator_address.clone(),
            validator_address: self.validator_address.clone(),
            entries: self
                .entries
                .iter()
                .map(|e| pb::UnbondingDelegationEntry {
                    creation_height: e.creation_height,
                    completion_time: Some(e.completion_time),
                    initial_balance: int_str(&e.initial_balance),
                    balance: int_str(&e.balance),
                    unbonding_id: e.unbonding_id,
                    unbonding_on_hold_ref_count: e.unbonding_on_hold_ref_count,
                })
                .collect(),
        }
        .encode_to_vec()
    }

    /// Store decoding.
    pub fn decode(b: &[u8]) -> Result<Self> {
        let p =
            pb::UnbondingDelegation::decode(b).map_err(|e| errs::json_unmarshal(e.to_string()))?;
        Self::from_proto(&p, Repr::Wire)
    }

    /// `AddEntry`: returns true when a new entry was appended.
    pub fn add_entry(
        &mut self,
        creation_height: i64,
        min_time: Timestamp,
        balance: &Int,
        id: u64,
    ) -> Result<bool> {
        self.add_entry_for(creation_height, min_time, balance, UnbondingId::Indexed(id))
    }

    pub(crate) fn add_entry_for(
        &mut self,
        creation_height: i64,
        min_time: Timestamp,
        balance: &Int,
        id: UnbondingId,
    ) -> Result<bool> {
        let entries = self
            .entries
            .iter()
            .map(|e| (e.creation_height, sdk::time::to_nanos(&e.completion_time)));
        if let Some(index) =
            id.merge_index(creation_height, sdk::time::to_nanos(&min_time), entries)
        {
            let e = &mut self.entries[index];
            e.balance = e.balance.checked_add(balance).map_err(math_err)?;
            e.initial_balance = e.initial_balance.checked_add(balance).map_err(math_err)?;
            return Ok(false);
        }
        self.entries.push(UbdEntry {
            creation_height,
            completion_time: min_time,
            initial_balance: balance.clone(),
            balance: balance.clone(),
            unbonding_id: id.value(),
            unbonding_on_hold_ref_count: 0,
        });
        Ok(true)
    }
}

/// `RedelegationEntry`.
#[derive(Debug, Clone, PartialEq)]
pub struct RedEntry {
    /// Creation height.
    pub creation_height: i64,
    /// Completion time.
    pub completion_time: Timestamp,
    /// Initial balance.
    pub initial_balance: Int,
    /// Destination shares.
    pub shares_dst: LegacyDec,
    /// Unbonding ID.
    pub unbonding_id: u64,
    /// On-hold reference count.
    pub unbonding_on_hold_ref_count: i64,
}

impl RedEntry {
    /// `IsMature`.
    #[must_use]
    pub fn is_mature(&self, now: &Timestamp) -> bool {
        !sdk::time::after(&self.completion_time, now)
    }

    /// `OnHold`.
    #[must_use]
    pub fn on_hold(&self) -> bool {
        self.unbonding_on_hold_ref_count > 0
    }
}

/// `Redelegation`.
#[derive(Debug, Clone, PartialEq)]
pub struct Redelegation {
    /// Delegator (bech32).
    pub delegator_address: String,
    /// Source validator (bech32 valoper).
    pub validator_src_address: String,
    /// Destination validator (bech32 valoper).
    pub validator_dst_address: String,
    /// Entries.
    pub entries: Vec<RedEntry>,
}

impl Redelegation {
    /// From proto.
    pub fn from_proto(p: &pb::Redelegation, r: Repr) -> Result<Self> {
        Ok(Self {
            delegator_address: p.delegator_address.clone(),
            validator_src_address: p.validator_src_address.clone(),
            validator_dst_address: p.validator_dst_address.clone(),
            entries: p
                .entries
                .iter()
                .map(|e| {
                    Ok(RedEntry {
                        creation_height: e.creation_height,
                        completion_time: e.completion_time.unwrap_or_else(sdk::time::go_zero),
                        initial_balance: int(&e.initial_balance, r)?,
                        shares_dst: dec(&e.shares_dst, r)?,
                        unbonding_id: e.unbonding_id,
                        unbonding_on_hold_ref_count: e.unbonding_on_hold_ref_count,
                    })
                })
                .collect::<Result<_>>()?,
        })
    }

    /// Store encoding.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        pb::Redelegation {
            delegator_address: self.delegator_address.clone(),
            validator_src_address: self.validator_src_address.clone(),
            validator_dst_address: self.validator_dst_address.clone(),
            entries: self
                .entries
                .iter()
                .map(|e| pb::RedelegationEntry {
                    creation_height: e.creation_height,
                    completion_time: Some(e.completion_time),
                    initial_balance: int_str(&e.initial_balance),
                    shares_dst: dec_str(&e.shares_dst),
                    unbonding_id: e.unbonding_id,
                    unbonding_on_hold_ref_count: e.unbonding_on_hold_ref_count,
                })
                .collect(),
        }
        .encode_to_vec()
    }

    /// Store decoding.
    pub fn decode(b: &[u8]) -> Result<Self> {
        let p = pb::Redelegation::decode(b).map_err(|e| errs::json_unmarshal(e.to_string()))?;
        Self::from_proto(&p, Repr::Wire)
    }
}

/// Staking `Params`.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// Unbonding period.
    pub unbonding_time: Duration,
    /// Maximum bonded validators.
    pub max_validators: u32,
    /// Maximum unbonding/redelegation entries per pair.
    pub max_entries: u32,
    /// Historical entries kept.
    pub historical_entries: u32,
    /// Bond denom.
    pub bond_denom: String,
    /// Minimum commission rate.
    pub min_commission_rate: LegacyDec,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            unbonding_time: Duration::default(),
            max_validators: 0,
            max_entries: 0,
            historical_entries: 0,
            bond_denom: String::new(),
            min_commission_rate: LegacyDec::zero(),
        }
    }
}

impl Params {
    /// From proto.
    pub fn from_proto(p: &pb::Params, r: Repr) -> Result<Self> {
        Ok(Self {
            unbonding_time: p.unbonding_time.unwrap_or_default(),
            max_validators: p.max_validators,
            max_entries: p.max_entries,
            historical_entries: p.historical_entries,
            bond_denom: p.bond_denom.clone(),
            min_commission_rate: if p.min_commission_rate.is_empty() && r == Repr::Wire {
                LegacyDec::zero()
            } else {
                dec(&p.min_commission_rate, r)?
            },
        })
    }

    /// To proto (store form).
    #[must_use]
    pub fn to_proto(&self) -> pb::Params {
        pb::Params {
            unbonding_time: Some(self.unbonding_time),
            max_validators: self.max_validators,
            max_entries: self.max_entries,
            historical_entries: self.historical_entries,
            bond_denom: self.bond_denom.clone(),
            min_commission_rate: dec_str(&self.min_commission_rate),
        }
    }

    /// `Params.Validate` (errors are unregistered in Go; their text is
    /// stored as a failed proposal's `failed_reason`, security.md 69).
    pub fn validate(&self) -> Result<()> {
        fn e(s: impl Into<String>) -> SdkError {
            sdk::error::internal(s)
        }
        let nanos = sdk::time::duration_nanos(&self.unbonding_time);
        if nanos <= 0 {
            // `fmt.Errorf("... must be positive: %d", v)` of a
            // `time.Duration`: its nanoseconds.
            return Err(e(format!("unbonding time must be positive: {nanos}")));
        }
        if self.max_validators == 0 {
            return Err(e("max validators must be positive: 0"));
        }
        if self.max_entries == 0 {
            return Err(e("max entries must be positive: 0"));
        }
        if self.bond_denom.trim().is_empty() {
            return Err(e("bond denom cannot be blank"));
        }
        if !sdk::coins::is_valid_denom(&self.bond_denom) {
            return Err(e(format!("invalid denom: {}", self.bond_denom)));
        }
        if self.min_commission_rate.is_negative() {
            return Err(e(format!(
                "minimum commission rate cannot be negative: {}",
                self.min_commission_rate
            )));
        }
        if self.min_commission_rate > LegacyDec::one() {
            return Err(e(format!(
                "minimum commission rate cannot be greater than 100%: {}",
                self.min_commission_rate
            )));
        }
        Ok(())
    }

    /// `Params.Validate` while retaining a nil minimum commission rate.
    pub fn validate_wire(&self, wire: &pb::Params) -> Result<()> {
        self.validate()?;
        if wire.min_commission_rate.is_empty() {
            return Err(sdk::error::internal(
                "minimum commission rate cannot be nil: <nil>",
            ));
        }
        Ok(())
    }
}

pub(crate) fn description_view(d: &pb::Description) -> Description<'_> {
    Description {
        moniker: &d.moniker,
        identity: &d.identity,
        website: &d.website,
        security_contact: &d.security_contact,
        details: &d.details,
    }
}

/// `Description.EnsureLength`.
pub fn ensure_description_length(d: &pb::Description) -> Result<()> {
    description_view(d)
        .validate(gostr::go_len)
        .map_err(|e| errs::invalid_request(e.to_string()))
}

/// `Description.UpdateDescription`.
pub fn update_description(old: &pb::Description, new: &pb::Description) -> Result<pb::Description> {
    let d = description_view(old)
        .updated(description_view(new), gostr::go_len)
        .map_err(|e| errs::invalid_request(e.to_string()))?;
    Ok(pb::Description {
        moniker: d.moniker.to_owned(),
        identity: d.identity.to_owned(),
        website: d.website.to_owned(),
        security_contact: d.security_contact.to_owned(),
        details: d.details.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Each escaped byte of the retained moniker still counts as one.
    // The new security contact uses two UTF-8 bytes per character.
    #[test]
    fn description_edits_count_the_original_go_bytes() {
        let old = pb::Description {
            moniker: gostr::from_go_vec(vec![0xff; 70]),
            website: "old".into(),
            ..Default::default()
        };
        let mut edit = pb::Description {
            moniker: "[do-not-modify]".into(),
            security_contact: "é".repeat(70),
            ..Default::default()
        };
        let changed = update_description(&old, &edit).unwrap();
        assert_eq!(changed.moniker, old.moniker);
        assert!(changed.website.is_empty());
        assert_eq!(changed.security_contact, edit.security_contact);

        edit.security_contact.push('x');
        let error = update_description(&old, &edit).unwrap_err();
        assert_eq!(error.code, 18);
        assert_eq!(error.codespace, "sdk");
        assert!(
            error
                .to_string()
                .contains("invalid security contact length")
        );
    }

    // The time check wins even if a rate also exceeds the validator's maximum.
    #[test]
    fn commission_updates_preserve_staking_errors_and_the_daily_boundary() {
        let mut c = Commission {
            rate: LegacyDec::new_with_prec(10, 2).unwrap(),
            max_rate: LegacyDec::new_with_prec(30, 2).unwrap(),
            max_change_rate: LegacyDec::new_with_prec(5, 2).unwrap(),
            update_time: Timestamp {
                seconds: 10,
                nanos: 1,
            },
        };
        let mut day = Timestamp {
            seconds: 86_410,
            nanos: 0,
        };
        let early = c.validate_new_rate(&LegacyDec::one(), &day).unwrap_err();
        assert_eq!(early.codespace, "staking");
        assert_eq!(early.code, 12);
        day.nanos = 1;
        let excessive = c.validate_new_rate(&LegacyDec::one(), &day).unwrap_err();
        assert_eq!(excessive.code, 11);
        let increase = LegacyDec::new_with_prec(16, 2).unwrap();
        assert_eq!(c.validate_new_rate(&increase, &day).unwrap_err().code, 15);
        let allowed = LegacyDec::new_with_prec(15, 2).unwrap();
        c.validate_new_rate(&allowed, &day).unwrap();
        c.validate_new_rate(&LegacyDec::zero(), &day).unwrap();
        c.max_change_rate = LegacyDec::one();
        assert_eq!(c.validate_rates().unwrap_err().code, 14);
        c.rate = LegacyDec::one();
        assert_eq!(c.validate_rates().unwrap_err().code, 11);
    }

    fn validator_bytes() -> Vec<u8> {
        // staking 0x21 value at height 1 of the `empty` devnet scenario.
        let hex = "0a3663656c657374696176616c6f70657231736e34617230306b34746e39726838326e6e7878716a72613474357261703764796b6b7a643912430a1d2f636f736d6f732e63727970746f2e656432353531392e5075624b657912220a2067178e96d872300264d24c8bb80c59f63427efed4cf0f5dff43d435c132a54f120032a0a35303030303030303030321c353030303030303030303030303030303030303030303030303030303a060a0476616c304a00524b0a3b0a1231303030303030303030303030303030303012123230303030303030303030303030303030301a113130303030303030303030303030303030120c08aba6bcd60610c6edb1ce025a0131";
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    // A partial redemption leaves the truncated fraction for the last share holder.
    #[test]
    fn redeems_without_overdrawing_the_validator() -> Result<()> {
        let mut validator = Validator::decode(&validator_bytes())?;
        validator.tokens = Int::from_u64(7);
        validator.delegator_shares = LegacyDec::new(3);
        let shares = validator.unbond_shares(&Int::from_u64(3), &LegacyDec::new(3))?;
        assert_eq!(validator.remove_del_shares(&shares)?, Int::from_u64(2));
        let remaining = validator.delegator_shares.clone();
        let error = validator
            .unbond_shares(&Int::from_u64(6), &remaining)
            .unwrap_err();
        assert_eq!(error, errs::invalid_request("invalid shares amount"));
        assert_eq!(validator.remove_del_shares(&remaining)?, Int::from_u64(5));
        assert!(validator.delegator_shares.is_zero());
        assert!(validator.tokens.is_zero());
        let error = validator
            .unbond_shares(&Int::one(), &remaining)
            .unwrap_err();
        assert_eq!(error, errors::insufficient_shares());
        Ok(())
    }

    // Encoding also preserves the original consensus public key bytes.
    #[test]
    fn validator_roundtrip_matches_fixture() {
        let b = validator_bytes();
        let v = Validator::decode(&b).unwrap();
        assert_eq!(v.tokens, Int::from_u64(5_000_000_000));
        assert_eq!(v.consensus_power().unwrap(), 5000);
        assert_eq!(v.commission.rate.to_string(), "0.100000000000000000");
        assert_eq!(v.encode(), b);
        assert_eq!(
            crate::addr::cons_to_string(&v.cons_addr().unwrap()).unwrap(),
            "celestiavalcons130ac546luk0yh33fteucdqpzxy575z02jyus7k"
        );
    }

    // Only the candidate index uses the potential power of an inactive
    // validator. Its active power stays zero without a narrowing conversion.
    #[test]
    fn inactive_validator_skips_power_narrowing() {
        let mut v = Validator::decode(&validator_bytes()).unwrap();
        let maximum = tokens_from_consensus_power(i64::MAX).unwrap();
        assert_eq!(tokens_to_consensus_power(&maximum).unwrap(), i64::MAX);
        v.tokens = maximum.checked_add(&power_reduction()).unwrap();
        v.status = BondStatus::Unbonding;
        assert_eq!(v.consensus_power().unwrap(), 0);
        let error = v.potential_consensus_power().unwrap_err();
        assert_eq!(error.log, "Int64() out of bound");
        v.status = BondStatus::Bonded;
        assert_eq!(v.consensus_power().unwrap_err().log, error.log);
    }

    // Found by `fuzz-diff deliver` (security.md 69): a gov proposal whose
    // staking `MsgUpdateParams` fails stores Go's error text as the
    // proposal's `failed_reason` (cosmos-sdk `x/staking/types/params.go`).
    #[test]
    fn params_validate_errors_match_go() {
        let log = |f: &dyn Fn(&mut Params)| {
            let mut p = Params {
                unbonding_time: Duration {
                    seconds: 600,
                    nanos: 0,
                },
                max_validators: 100,
                max_entries: 7,
                historical_entries: 0,
                bond_denom: "utia".into(),
                min_commission_rate: LegacyDec::zero(),
            };
            p.validate().unwrap();
            f(&mut p);
            p.validate().unwrap_err().log
        };
        assert_eq!(
            log(&|p| p.max_validators = 0),
            "max validators must be positive: 0"
        );
        assert_eq!(
            log(&|p| p.max_entries = 0),
            "max entries must be positive: 0"
        );
        assert_eq!(
            log(&|p| p.unbonding_time = Duration {
                seconds: -3600,
                nanos: 0
            }),
            "unbonding time must be positive: -3600000000000"
        );
        assert_eq!(
            log(&|p| p.min_commission_rate = "1.5".parse::<LegacyDec>().unwrap()),
            "minimum commission rate cannot be greater than 100%: 1.500000000000000000"
        );

        let p = Params {
            unbonding_time: Duration {
                seconds: 600,
                nanos: 0,
            },
            max_validators: 100,
            max_entries: 7,
            historical_entries: 0,
            bond_denom: "utia".into(),
            min_commission_rate: LegacyDec::zero(),
        };
        let mut wire = p.to_proto();
        wire.min_commission_rate.clear();
        assert_eq!(
            p.validate_wire(&wire).unwrap_err().log,
            "minimum commission rate cannot be nil: <nil>"
        );
        wire.min_commission_rate = "0".into();
        p.validate_wire(&wire).unwrap();
        wire.min_commission_rate.clear();
        let mut invalid = p.clone();
        invalid.bond_denom.clear();
        assert_eq!(
            invalid.validate_wire(&wire).unwrap_err().log,
            "bond denom cannot be blank"
        );
    }
}
