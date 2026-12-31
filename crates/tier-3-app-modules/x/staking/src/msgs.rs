//! Msg server (`keeper/msg_server.go`).
//!
//! Messages arrive in their binary (wire) form: `LegacyDec` fields hold
//! `Marshal()` text. Use [`json_msg_to_wire`] before decoding a message from
//! proto3 JSON (e.g. genesis transactions).

use celestia_proto::Any;
use celestia_proto::cosmos::base::v1beta1::Coin as PbCoin;
use celestia_proto::cosmos::staking::v1beta1 as pb;
use cosmos_sdk_coins::staking::{
    Cancellation, CancellationError, CreationError, InitialRates, MinimumError, ValidatorCreation,
    ValidatorEdit, cancel_unbonding,
};
use math::{Int, LegacyDec};
use sdk::coins::{Coin, is_valid_denom};
use sdk::error::sdk as errs;
use sdk::event::event;
use sdk::{Context, Result};

use crate::addr::{PubKey, acc_from_string, val_from_string};
use crate::delegation;
use crate::errors;
use crate::store;
use crate::types::{self, BondStatus, Commission, Params, Repr, Validator, math_err};
use crate::validator::update_validator_commission;

/// `types.MaxCommissionRate` (60%, celestia fork).
#[must_use]
pub fn max_commission_rate() -> LegacyDec {
    LegacyDec::from_percent(60)
}

/// `types.MaxCommissionRate` of the release's cosmos-sdk
/// ([`sdk::version::Release::max_commission_rate_pct`]).
#[must_use]
pub fn max_commission_rate_for(release: &sdk::version::Release) -> LegacyDec {
    LegacyDec::from_percent(release.max_commission_rate_pct())
}

pub use sdk::version::set_sdk_v053 as set_unlimited_commission;

fn invalid_addr(what: &str, e: &sdk::SdkError) -> sdk::SdkError {
    errs::invalid_address(format!("invalid {what} address: {}", e.log))
}

/// A proto coin as `(coin, valid)` following `Coin.IsValid`.
#[must_use]
pub fn parse_coin(c: Option<&PbCoin>) -> (Coin, bool) {
    let Some(c) = c else {
        return (Coin::with_amount("", Int::zero()), false);
    };
    match Int::parse(&c.amount) {
        Ok(a) => {
            let valid = is_valid_denom(&c.denom) && !a.is_negative();
            (Coin::with_amount(c.denom.clone(), a), valid)
        }
        Err(_) => (Coin::with_amount(c.denom.clone(), Int::zero()), false),
    }
}

fn creation_error(error: CreationError) -> sdk::SdkError {
    if let Some((space, code)) = error.abci() {
        return sdk::SdkError::new(space, code, error.to_string());
    }
    // The v0.46 and modern recovery scopes both record custom type panics.
    sdk::error::go_panic(error.to_string())
}

fn initial_rates(rates: &pb::CommissionRates) -> InitialRates<&str> {
    InitialRates {
        rate: &rates.rate,
        max_rate: &rates.max_rate,
        max_change_rate: &rates.max_change_rate,
    }
}

fn commission_at(
    rates: InitialRates<LegacyDec>,
    update_time: protobuf_wkt::Timestamp,
) -> Commission {
    Commission {
        rate: rates.rate,
        max_rate: rates.max_rate,
        max_change_rate: rates.max_change_rate,
        update_time,
    }
}

/// Decode the commission custom types in SDK validation order.
pub fn commission_rates(
    rates: &pb::CommissionRates,
    update_time: protobuf_wkt::Timestamp,
) -> Result<Commission> {
    let rates = initial_rates(rates).decode().map_err(creation_error)?;
    Ok(commission_at(rates, update_time))
}

/// Stateless fields shared by the v0.46 and modern creation handlers.
pub struct CreateFields<'a> {
    /// Consensus public key to unpack after checking the owner.
    pub key: &'a Any,
    /// Self-delegation with a valid coin and positive amount.
    pub value: Coin,
    /// Nonempty description, pending the keeper length checks.
    pub description: &'a pb::Description,
    terms: ValidatorCreation,
}

impl CreateFields<'_> {
    /// Read the floor before the owner lookup, including the v0.46
    /// second read when formatting an error.
    pub fn check_commission(&self, ctx: &mut Context<'_>) -> Result<()> {
        self.terms.check_commission(
            ctx.sdk_version(),
            || store::min_commission_rate(ctx),
            creation_error,
        )
    }

    /// Install the checked terms and the canonical unpacked consensus key.
    #[must_use]
    pub fn into_validator(
        self,
        operator: String,
        key: Any,
        time: protobuf_wkt::Timestamp,
    ) -> (Validator, Coin) {
        let mut validator = Validator::new(operator, key, self.description.clone());
        validator.commission = commission_at(self.terms.rates, time);
        validator.min_self_delegation = self.terms.min_self;
        (validator, self.value)
    }
}

/// Validate the wire fields after the release-specific signer checks.
/// Keep description length and key type checks at their keeper positions.
pub fn check_create_fields(msg: &pb::MsgCreateValidator) -> Result<CreateFields<'_>> {
    let (value, valid) = parse_coin(msg.value.as_ref());
    let rates = msg
        .commission
        .as_ref()
        .map(initial_rates)
        .unwrap_or_default();
    let description = msg.description.as_ref();
    let terms = ValidatorCreation::validate_basic(
        msg.pubkey.is_some(),
        valid.then_some(&value.amount),
        description.map(types::description_view).unwrap_or_default(),
        rates,
        &msg.min_self_delegation,
    )
    .map_err(creation_error)?;
    Ok(CreateFields {
        key: msg
            .pubkey
            .as_ref()
            .ok_or_else(errors::empty_validator_pub_key)?,
        value,
        description: description.ok_or_else(|| errs::invalid_request("empty description"))?,
        terms,
    })
}

/// Go's recovered nil-pointer panic (a method on a nil `math.Int` /
/// `LegacyDec`): `sdkerrors.ErrPanic`.
#[must_use]
pub fn nil_deref() -> sdk::SdkError {
    sdk::error::go_panic("runtime error: invalid memory address or nil pointer dereference")
}

/// A gogoproto `LegacyDec` customtype field as sent on the wire.
pub fn wire_dec(s: &str) -> Result<LegacyDec> {
    types::dec(s, Repr::Wire)
}

/// A gogoproto `math.Int` customtype field as sent on the wire.
pub fn wire_int(s: &str) -> Result<Int> {
    types::int(s, Repr::Wire)
}

/// `msg.Pubkey.GetCachedValue().(cryptotypes.PubKey)` with its `Type()` and
/// `Address()`. Go unpacks every registered key type; secp256r1 and
/// multisig keys fail only at the consensus-params key-type check.
fn unpack_consensus_pubkey(pk_any: &Any) -> Result<(Option<PubKey>, &'static str, Vec<u8>)> {
    match PubKey::from_any(pk_any) {
        Ok(pk) => {
            let addr = pk.address()?;
            let ty = pk.type_str();
            Ok((Some(pk), ty, addr))
        }
        Err(err) => {
            let other = [
                "/cosmos.crypto.secp256r1.PubKey",
                "/cosmos.crypto.multisig.LegacyAminoPubKey",
            ];
            match crate::addr::other_pubkey_info(pk_any) {
                Some(info) if other.contains(&pk_any.type_url.as_str()) => {
                    let (ty, addr) = info?;
                    Ok((None, ty, addr))
                }
                _ => Err(err),
            }
        }
    }
}

/// `MsgCreateValidator`.
pub fn handle_create_validator(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCreateValidator,
) -> Result<pb::MsgCreateValidatorResponse> {
    let val = val_from_string(&msg.validator_address).map_err(|e| invalid_addr("validator", &e))?;

    let fields = check_create_fields(msg)?;
    fields.check_commission(ctx)?;
    if store::get_validator(ctx, &val)?.is_some() {
        return Err(errors::validator_owner_exists());
    }
    let (pk, pk_type, cons_addr) = unpack_consensus_pubkey(fields.key)?;
    if store::get_validator_by_cons_addr(ctx, &cons_addr)?.is_some() {
        return Err(errors::validator_pub_key_exists());
    }
    let denom = store::bond_denom(ctx)?;
    if fields.value.denom != denom {
        return Err(errs::invalid_request(format!(
            "invalid coin denomination: got {}, expected {denom}",
            fields.value.denom
        )));
    }
    types::ensure_description_length(fields.description)?;
    if let Some(vp) = ctx.consensus_params.validator.as_ref()
        && !vp.pub_key_types.iter().any(|t| t == pk_type)
    {
        return Err(errors::validator_pub_key_type_not_supported().wrap(format!(
            "got: {pk_type}, expected: [{}]",
            vp.pub_key_types.join(" ")
        )));
    }
    // Consensus params that allow secp256r1 or multisig validator keys are
    // not reachable (the app's param filter pins `["ed25519"]`).
    let Some(pk) = pk else {
        return Err(errs::invalid_type(format!(
            "validator public key type {pk_type} is not supported by this port"
        )));
    };

    // `types.NewValidator` packs the unpacked key again
    // (`NewAnyWithValue`): the stored `Any` is canonical.
    let (v, value) =
        fields.into_validator(msg.validator_address.clone(), pk.to_any(), ctx.header.time);
    store::set_validator(ctx, &v)?;
    store::set_validator_by_cons_addr(ctx, &v)?;
    store::set_new_validator_by_power_index(ctx, &v)?;
    crate::hooks::hooks().after_validator_created(ctx, &val)?;
    delegation::delegate(ctx, &val, &value.amount, BondStatus::Unbonded, &v, true)?;
    ctx.events.emit(event(
        "create_validator",
        [
            ("validator", msg.validator_address.clone()),
            ("amount", value.to_string()),
        ],
    ));
    Ok(pb::MsgCreateValidatorResponse {})
}

/// `MsgEditValidator`.
pub fn handle_edit_validator(
    ctx: &mut Context<'_>,
    msg: &pb::MsgEditValidator,
) -> Result<pb::MsgEditValidatorResponse> {
    edit_validator(ctx, msg, (false, false))
}

/// Whether the last occurrence of field `num` in the message `raw` is
/// empty (length 0): a nullable customtype gogoproto leaves as a non-nil
/// pointer to a nil value.
#[must_use]
pub fn empty_field(raw: &[u8], num: u64) -> bool {
    fn varint(b: &mut &[u8]) -> Option<u64> {
        let mut v = 0u64;
        for i in 0..10 {
            let x = *b.get(i)?;
            v |= u64::from(x & 0x7f) << (7 * i);
            if x < 0x80 {
                *b = &b[i + 1..];
                return Some(v);
            }
        }
        None
    }
    let mut b = raw;
    let mut empty = false;
    while !b.is_empty() {
        let Some(tag) = varint(&mut b) else {
            return false;
        };
        let n = match tag & 7 {
            0 => {
                if varint(&mut b).is_none() {
                    return false;
                }
                0
            }
            1 => 8,
            5 => 4,
            2 => match varint(&mut b).and_then(|l| usize::try_from(l).ok()) {
                Some(l) => l,
                None => return false,
            },
            _ => return false,
        };
        if b.len() < n {
            return false;
        }
        if tag >> 3 == num {
            empty = tag & 7 == 2 && n == 0;
        }
        b = &b[n..];
    }
    empty
}

/// `MsgEditValidator` from its wire form `raw` as the tx decoder
/// normalized it (gogoproto's struct): a present but empty
/// `commission_rate` / `min_self_delegation` is a non-nil pointer to a nil
/// `LegacyDec` / `Int`, which the msg server dereferences (panic) once
/// past the address and description checks.
pub fn handle_edit_validator_wire(
    ctx: &mut Context<'_>,
    msg: &pb::MsgEditValidator,
    raw: &[u8],
) -> Result<pb::MsgEditValidatorResponse> {
    edit_validator(ctx, msg, (empty_field(raw, 4), empty_field(raw, 3)))
}

/// Validated description and optional fields shared by the v0.46
/// driver and the current message server.
pub struct EditFields<'a> {
    update: ValidatorEdit,
    description: &'a pb::Description,
}

/// Run the stateless checks after validating the operator. The two
/// flags indicate present but empty minimum and rate custom fields.
pub fn check_edit_fields(
    msg: &pb::MsgEditValidator,
    (nil_min_self, nil_rate): (bool, bool),
) -> Result<EditFields<'_>> {
    let description = msg
        .description
        .as_ref()
        .ok_or_else(|| errs::invalid_request("empty description"))?;
    let fields = ValidatorEdit::validate_basic(
        types::description_view(description),
        || {
            if nil_min_self {
                return Err(nil_deref());
            }
            let raw = &msg.min_self_delegation;
            (!raw.is_empty()).then(|| wire_int(raw)).transpose()
        },
        || {
            if nil_rate {
                return Err(nil_deref());
            }
            let raw = &msg.commission_rate;
            (!raw.is_empty()).then(|| wire_dec(raw)).transpose()
        },
        errs::invalid_request,
    )?;
    Ok(EditFields {
        update: fields,
        description,
    })
}

/// Apply the keeper changes after the executing version's message checks.
/// The caller emits events using that version's commission encoding.
pub fn apply_validator_edit(
    ctx: &mut Context<'_>,
    val: &[u8],
    fields: EditFields<'_>,
) -> Result<Validator> {
    let EditFields {
        update: fields,
        description,
    } = fields;
    let mut v = store::validator(ctx, val)?;
    v.description = types::update_description(&v.description, description)?;
    if let Some(rate) = &fields.rate {
        let commission = update_validator_commission(ctx, &v, rate)?;
        crate::hooks::hooks().before_validator_modified(ctx, val)?;
        v.commission = commission;
    }
    fields
        .check_minimum(&v.min_self_delegation, &v.tokens)
        .map_err(|error| match error {
            MinimumError::NotIncreased => errors::min_self_delegation_decreased(),
            MinimumError::AboveTokens => errors::self_delegation_below_minimum(),
        })?;
    if let Some(minimum) = fields.min_self {
        v.min_self_delegation = minimum;
    }
    store::set_validator(ctx, &v)?;
    Ok(v)
}

fn edit_validator(
    ctx: &mut Context<'_>,
    msg: &pb::MsgEditValidator,
    (nil_min_self, nil_rate): (bool, bool),
) -> Result<pb::MsgEditValidatorResponse> {
    let val = val_from_string(&msg.validator_address).map_err(|e| invalid_addr("validator", &e))?;
    let fields = check_edit_fields(msg, (nil_min_self, nil_rate))?;
    fields.update.check_commission(
        ctx.sdk_version(),
        || store::min_commission_rate(ctx),
        errs::invalid_request,
    )?;
    let v = apply_validator_edit(ctx, &val, fields)?;
    ctx.events.emit(event(
        "edit_validator",
        [
            ("commission_rate", v.commission.compact_text()),
            ("min_self_delegation", v.min_self_delegation.to_string()),
        ],
    ));
    Ok(pb::MsgEditValidatorResponse {})
}

fn check_amount(c: Option<&PbCoin>, what: &str) -> Result<Coin> {
    let (coin, valid) = parse_coin(c);
    if !valid || !coin.amount.is_positive() {
        return Err(errs::invalid_request(what));
    }
    Ok(coin)
}

fn check_denom(ctx: &mut Context<'_>, coin: &Coin) -> Result<()> {
    let denom = store::bond_denom(ctx)?;
    if coin.denom != denom {
        return Err(errs::invalid_request(format!(
            "invalid coin denomination: got {}, expected {denom}",
            coin.denom
        )));
    }
    Ok(())
}

/// `MsgDelegate`.
pub fn handle_delegate(
    ctx: &mut Context<'_>,
    msg: &pb::MsgDelegate,
) -> Result<pb::MsgDelegateResponse> {
    let val = val_from_string(&msg.validator_address).map_err(|e| invalid_addr("validator", &e))?;
    let del = acc_from_string(&msg.delegator_address).map_err(|e| invalid_addr("delegator", &e))?;
    let amount = check_amount(msg.amount.as_ref(), "invalid delegation amount")?;
    let v = store::validator(ctx, &val)?;
    check_denom(ctx, &amount)?;
    let shares = delegation::delegate(ctx, &del, &amount.amount, BondStatus::Unbonded, &v, true)?;
    ctx.events.emit(event(
        "delegate",
        [
            ("validator", msg.validator_address.clone()),
            ("delegator", msg.delegator_address.clone()),
            ("amount", amount.to_string()),
            ("new_shares", shares.to_string()),
        ],
    ));
    Ok(pb::MsgDelegateResponse {})
}

/// `MsgBeginRedelegate`.
pub fn handle_begin_redelegate(
    ctx: &mut Context<'_>,
    msg: &pb::MsgBeginRedelegate,
) -> Result<pb::MsgBeginRedelegateResponse> {
    let src = val_from_string(&msg.validator_src_address)
        .map_err(|e| invalid_addr("source validator", &e))?;
    let dst = val_from_string(&msg.validator_dst_address)
        .map_err(|e| invalid_addr("destination validator", &e))?;
    let del = acc_from_string(&msg.delegator_address).map_err(|e| invalid_addr("delegator", &e))?;
    let amount = check_amount(msg.amount.as_ref(), "invalid shares amount")?;
    let shares = delegation::validate_unbond_amount(ctx, &del, &src, &amount.amount)?;
    check_denom(ctx, &amount)?;
    let completion = delegation::begin_redelegation(ctx, &del, &src, &dst, &shares)?;
    ctx.events.emit(event(
        "redelegate",
        [
            ("source_validator", msg.validator_src_address.clone()),
            ("destination_validator", msg.validator_dst_address.clone()),
            ("amount", amount.to_string()),
            ("completion_time", sdk::time::format_rfc3339(&completion)),
        ],
    ));
    Ok(pb::MsgBeginRedelegateResponse {
        completion_time: Some(completion),
    })
}

/// `MsgUndelegate`.
pub fn handle_undelegate(
    ctx: &mut Context<'_>,
    msg: &pb::MsgUndelegate,
) -> Result<pb::MsgUndelegateResponse> {
    let val = val_from_string(&msg.validator_address).map_err(|e| invalid_addr("validator", &e))?;
    let del = acc_from_string(&msg.delegator_address).map_err(|e| invalid_addr("delegator", &e))?;
    let amount = check_amount(msg.amount.as_ref(), "invalid shares amount")?;
    let shares = delegation::validate_unbond_amount(ctx, &del, &val, &amount.amount)?;
    check_denom(ctx, &amount)?;
    let (completion, undelegated) = delegation::undelegate(ctx, &del, &val, &shares)?;
    let coin = Coin::with_amount(amount.denom.clone(), undelegated);
    ctx.events.emit(event(
        "unbond",
        [
            ("validator", msg.validator_address.clone()),
            ("delegator", msg.delegator_address.clone()),
            ("amount", coin.to_string()),
            ("completion_time", sdk::time::format_rfc3339(&completion)),
        ],
    ));
    Ok(pb::MsgUndelegateResponse {
        completion_time: Some(completion),
        amount: Some(coin.to_proto()),
    })
}

/// `MsgCancelUnbondingDelegation`.
pub fn handle_cancel_unbonding_delegation(
    ctx: &mut Context<'_>,
    msg: &pb::MsgCancelUnbondingDelegation,
) -> Result<pb::MsgCancelUnbondingDelegationResponse> {
    let val = val_from_string(&msg.validator_address).map_err(|e| invalid_addr("validator", &e))?;
    let del = acc_from_string(&msg.delegator_address).map_err(|e| invalid_addr("delegator", &e))?;
    let amount = check_amount(msg.amount.as_ref(), "invalid amount")?;
    if msg.creation_height <= 0 {
        return Err(errs::invalid_request("invalid height"));
    }
    check_denom(ctx, &amount)?;
    let v = store::validator(ctx, &val)?;
    if v.invalid_ex_rate() {
        return Err(errors::delegator_share_ex_rate_invalid());
    }
    if v.jailed {
        return Err(errors::validator_jailed());
    }
    let Some(mut ubd) = store::get_ubd(ctx, &del, &val)? else {
        return Err(sdk::error::internal(format!(
            "rpc error: code = NotFound desc = unbonding delegation with delegator {} not found for validator {}",
            msg.delegator_address, msg.validator_address
        )));
    };
    let entries = ubd.entries.iter().map(types::UbdEntry::as_entry);
    let update = cancel_unbonding(
        entries,
        msg.creation_height,
        &amount.amount,
        sdk::time::to_nanos(&ctx.header.time),
    )
    .map_err(|error| match error {
        CancellationError::Missing(_) => errs::not_found(error.to_string()),
        CancellationError::Arithmetic(err) => math_err(err),
        CancellationError::Amount
        | CancellationError::Height
        | CancellationError::Insufficient
        | CancellationError::Completed => errs::invalid_request(error.to_string()),
    })?;
    delegation::delegate(ctx, &del, &amount.amount, BondStatus::Unbonding, &v, false)?;
    match update {
        Cancellation::Remove { index } => {
            ubd.entries.remove(index);
        }
        Cancellation::Reduce {
            index,
            initial_balance,
            balance,
        } => {
            let entry = &mut ubd.entries[index];
            entry.initial_balance = initial_balance;
            entry.balance = balance;
        }
    }
    if ubd.entries.is_empty() {
        store::remove_ubd(ctx, &ubd)?;
    } else {
        store::set_ubd(ctx, &ubd)?;
    }
    ctx.events.emit(event(
        "cancel_unbonding_delegation",
        [
            ("amount", amount.to_string()),
            ("validator", msg.validator_address.clone()),
            ("delegator", msg.delegator_address.clone()),
            ("creation_height", msg.creation_height.to_string()),
        ],
    ));
    Ok(pb::MsgCancelUnbondingDelegationResponse {})
}

/// The gov module account address (`authtypes.NewModuleAddress("gov")`).
pub fn gov_authority() -> Result<String> {
    x_auth::bech32(&x_auth::module_address("gov"))
}

/// `MsgUpdateParams`.
pub fn handle_update_params(
    ctx: &mut Context<'_>,
    msg: &pb::MsgUpdateParams,
) -> Result<pb::MsgUpdateParamsResponse> {
    let authority = gov_authority()?;
    if authority != msg.authority {
        return Err(errors::gov_invalid_signer().wrap(format!(
            "invalid authority; expected {authority}, got {}",
            msg.authority
        )));
    }
    let wire = msg.params.clone().unwrap_or_default();
    let p = Params::from_proto(&wire, Repr::Wire)?;
    p.validate_wire(&wire)?;
    store::set_params(ctx, &p)?;
    Ok(pb::MsgUpdateParamsResponse {})
}

fn json_dec_to_wire(v: &mut serde_json::Value, path: &[&str]) -> Result<()> {
    let mut cur = v;
    for p in &path[..path.len() - 1] {
        match cur.get_mut(*p) {
            Some(n) => cur = n,
            None => return Ok(()),
        }
    }
    let last = path[path.len() - 1];
    if let Some(s) = cur.get(last).and_then(serde_json::Value::as_str)
        && !s.is_empty()
    {
        let b = math::legacy_dec_json_to_proto_bytes(s)
            .map_err(|e| errs::json_unmarshal(e.to_string()))?;
        cur[last] = serde_json::Value::String(String::from_utf8_lossy(&b).into_owned());
    }
    Ok(())
}

/// Rewrites the `LegacyDec` fields of a proto3-JSON staking message
/// (identified by its `@type`) into their wire text, so that decoding the
/// JSON with the generated serde types yields the binary-equivalent proto.
pub fn json_msg_to_wire(v: &mut serde_json::Value) -> Result<()> {
    let ty = v
        .get("@type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match ty.as_str() {
        "/cosmos.staking.v1beta1.MsgCreateValidator" => {
            for f in ["rate", "max_rate", "max_change_rate"] {
                json_dec_to_wire(v, &["commission", f])?;
            }
        }
        "/cosmos.staking.v1beta1.MsgEditValidator" => json_dec_to_wire(v, &["commission_rate"])?,
        "/cosmos.staking.v1beta1.MsgUpdateParams" => {
            json_dec_to_wire(v, &["params", "min_commission_rate"])?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{empty_field, max_commission_rate, max_commission_rate_for};
    use sdk::version::Release;

    /// celestiaorg/cosmos-sdk `types.MaxCommissionRate`: 25% through
    /// v0.51.8 (celestia-app v4 to v6), 60% from v0.52.1 (v7 on). Executing
    /// releases other than app versions 4 to 6 keep 60%.
    #[test]
    fn max_commission_rate_follows_the_release() {
        for v in 1..=12 {
            let r = Release::for_app_version(v).expect("known app version");
            let want = if matches!(v, 4..=6) {
                "0.250000000000000000"
            } else {
                "0.600000000000000000"
            };
            assert_eq!(max_commission_rate_for(r).to_string(), want, "v{v}");
        }
        // App versions 4 to 6 run as themselves.
        for v in (0..=14).chain([u64::MAX]) {
            let want = if matches!(v, 4..=6) {
                max_commission_rate_for(Release::for_app_version(v).expect("known app version"))
            } else {
                max_commission_rate()
            };
            assert_eq!(
                max_commission_rate_for(Release::executing(v)),
                want,
                "executing v{v}"
            );
        }
    }

    #[test]
    fn empty_field_last_occurrence() {
        // description (1) = {}, commission_rate (3) = "".
        assert!(empty_field(&[0x0a, 0x00, 0x1a, 0x00], 3));
        assert!(!empty_field(&[0x0a, 0x00, 0x1a, 0x00], 4));
        assert!(!empty_field(&[0x1a, 0x00, 0x1a, 0x01, b'1'], 3));
        assert!(empty_field(&[0x1a, 0x01, b'1', 0x1a, 0x00], 3));
        // Truncated input.
        assert!(!empty_field(&[0x1a, 0x00, 0x22, 0x05], 3));
    }
}
