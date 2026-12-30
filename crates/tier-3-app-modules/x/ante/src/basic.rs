//! Stateless and parameter checks: circuit breaker, extension options,
//! `ValidateBasic`, timeout height, memo and tx-size gas.

use cosmos_sdk_gas::ante::{charge_size, simulated_signature_bytes};
use cosmos_sdk_types::tx::{self, BasicError, Fee, FeeAmount, Phase, Rules};
use sdk::Context;
use sdk::error::sdk as errs;
use sdk::tx::Tx;

use crate::deps::AnteDeps;
use crate::pubkey::PubKey;
use crate::txview;
use crate::{Fail, R, consume_gas, internal, is_recheck_tx};

/// `appconsts.TxSizeCostPerByte`.
pub const TX_SIZE_COST_PER_BYTE: u64 = 10;
/// `types.MaxGasWanted`.
pub use cosmos_sdk_types::tx::MAX_GAS_WANTED;

/// `CircuitBreakerDecorator` (cosmossdk.io/x/circuit v0.1.1 `ante`).
pub fn circuit_breaker(ctx: &mut Context<'_>, tx: &Tx, deps: &impl AnteDeps) -> R<()> {
    for msg in tx.msgs() {
        if !deps.circuit_is_allowed(ctx, &msg.type_url)? {
            // cockroachdb errors.New: not an ABCI-registered error.
            return Err(internal("tx type not allowed").into());
        }
    }
    Ok(())
}

/// `RejectExtensionOptionsDecorator` with the default (reject-all) checker.
/// Only critical extension options are checked.
pub fn extension_options(tx: &Tx) -> R<()> {
    if tx.body.extension_options.is_empty() {
        Ok(())
    } else {
        Err(errs::unknown_extension_options("").into())
    }
}

/// A fee coin amount as gogoproto decodes it: an empty string leaves the
/// `math.Int` nil.
pub fn coin_amount(s: &str) -> R<Option<math::Int>> {
    if s.is_empty() {
        return Ok(None);
    }
    math::Int::parse(s)
        .map(Some)
        .map_err(|e| Fail::Err(errs::tx_decode(e.to_string())))
}

/// `wrapper.ValidateBasic` (skipped on ReCheckTx).
pub fn validate_basic(ctx: &Context<'_>, tx: &Tx) -> R<()> {
    if is_recheck_tx(ctx.mode) {
        return Ok(());
    }
    let fee = tx.auth_info.fee.as_ref().map(|fee| Fee {
        gas_limit: fee.gas_limit,
        amounts: fee.amount.iter().map(|coin| fee_amount(&coin.amount)),
        payer: &fee.payer,
    });
    tx::validate_basic(
        fee,
        tx.signatures.len(),
        |payer| {
            txview::acc_address_from_bech32(payer)
                .map(|_| ())
                .map_err(|e| {
                    errs::invalid_address(format!("Invalid fee payer address ({})", e.log)).into()
                })
        },
        || Ok(txview::signers(tx)?.len()),
    )
    .map_err(|error| basic_error(error, tx))
}

/// Classify decoded amounts without retaining an integer for every coin.
fn fee_amount(raw: &str) -> R<FeeAmount> {
    Ok(match coin_amount(raw)? {
        None => FeeAmount::Nil,
        Some(n) if n.is_negative() => FeeAmount::Negative,
        Some(_) => FeeAmount::Nonnegative,
    })
}

/// Keep the app's registered error codes and the original decoder failures.
fn basic_error(error: BasicError<Fail>, tx: &Tx) -> Fail {
    match error {
        BasicError::MissingFee => internal("missing fee").into(),
        BasicError::InvalidGas(limit) => {
            errs::invalid_request(format!("invalid gas supplied; {limit} > {MAX_GAS_WANTED}"))
                .into()
        }
        BasicError::NilAmount => errs::insufficient_fee("invalid fee provided: null").into(),
        BasicError::NegativeAmount => crate::fee::negative_fee(tx),
        BasicError::NoSignatures => errs::no_signatures("").into(),
        BasicError::WrongCount { expected, actual } => errs::unauthorized(format!(
            "wrong number of signers; expected {expected}, got {actual}"
        ))
        .into(),
        BasicError::InvalidPayer(e) | BasicError::Decode(e) => e,
    }
}

/// Phase for the timeout decorators on a committed header. Simulations
/// run against the check state. Proposal and execution use their block.
#[must_use]
pub fn timeout_phase(ctx: &Context<'_>) -> Phase {
    if !crate::is_check_tx(ctx.mode) {
        Phase::Deliver
    } else if ctx.initial_block {
        Phase::InitialCheckTx
    } else {
        Phase::CheckTx
    }
}

/// `TxTimeoutHeightDecorator`.
pub fn timeout_height(ctx: &Context<'_>, tx: &Tx) -> R<()> {
    let rules = Rules::for_sdk(ctx.sdk_version());
    if let Err(err) = rules.check_height(timeout_phase(ctx), ctx.height(), tx.body.timeout_height) {
        return Err(errs::tx_timeout_height(err.to_string()).into());
    }
    Ok(())
}

/// `ValidateMemoDecorator` counts Go string bytes. The SDK release
/// determines whether an empty memo incurs the auth parameter read.
pub fn validate_memo(ctx: &mut Context<'_>, tx: &Tx) -> R<()> {
    let rules = Rules::for_sdk(ctx.sdk_version());
    let len = gostr::go_len(&tx.body.memo);
    if let Some(err) = rules.memo_excess(len, || {
        x_auth::get_params(ctx).map(|params| params.max_memo_characters)
    })? {
        return Err(errs::memo_too_large(err.to_string()).into());
    }
    Ok(())
}

/// celestia `ConsumeTxSizeGasDecorator` (`app/ante/tx_size_gas.go`):
/// `TxSizeCostPerByte` is the versioned constant, and in simulation each
/// incomplete signature is charged as an amino `StdSignature` with the
/// signer info's public key (or the placeholder).
pub fn consume_tx_size_gas(ctx: &mut Context<'_>, tx: &Tx, simulate: bool) -> R<()> {
    let size = ctx.tx_bytes.len() as u64;
    charge_size(size, TX_SIZE_COST_PER_BYTE, |gas, label| {
        consume_gas(ctx, gas, label)
    })?;
    if simulate {
        let sigs = txview::signatures_v2(tx)?;
        for sig in &sigs {
            if !txview::is_incomplete(sig.data.as_ref()) {
                continue;
            }
            let pk = sig.pub_key.clone().unwrap_or_else(PubKey::sim);
            let key = pk.amino_bytes()?;
            // Celestia reads the params for every incomplete signature.
            let params = x_auth::get_params(ctx)?;
            let limit = matches!(pk, PubKey::Multisig { .. }).then_some(params.tx_sig_limit);
            let bytes = simulated_signature_bytes(&key, limit);
            charge_size(bytes, TX_SIZE_COST_PER_BYTE, |gas, label| {
                consume_gas(ctx, gas, label)
            })?;
        }
    }
    Ok(())
}
