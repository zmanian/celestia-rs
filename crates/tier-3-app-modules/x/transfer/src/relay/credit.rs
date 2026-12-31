//! Run the shared ICS-20 decision in the application's transaction cache.

use cosmos_sdk_ibc::IbcGo;
use cosmos_sdk_ibc::transfer::credit::{Credit, Error, Operation};
use sdk::coins::Coin;
use sdk::{Context, Result, SdkError};

use super::{MODULE_NAME, coins, sub_escrow};

/// Check the transfer keeper's own list before registering a voucher.
/// A module-to-account bank send also checks the bank's recipient policy.
#[must_use]
pub fn credit_blocked(credit: Credit, receiver: &[u8]) -> bool {
    credit.blocked(
        receiver,
        &x_auth::module_address(MODULE_NAME),
        x_bank::is_blocked,
    )
}

/// Pay one incoming token or refund. Supply the destination channel on
/// receipt and the source channel on refund. The caller owns rollback.
/// v10 error text preserves the packet's original address spelling.
pub fn credit_tokens(
    ctx: &mut Context<'_>,
    credit: Credit,
    channel: (&str, &str),
    receiver: &[u8],
    receiver_text: &str,
    token: &Coin,
) -> Result<()> {
    let amount = coins(token);
    credit
        .execute(channel, |op| match op {
            Operation::Mint => x_bank::mint_coins(ctx, MODULE_NAME, &amount),
            Operation::SendFromModule => {
                x_bank::send_from_module_to_account(ctx, MODULE_NAME, receiver, &amount)
            }
            Operation::SendFromAddress => {
                x_bank::send_coins(ctx, &x_auth::module_address(MODULE_NAME), receiver, &amount)
            }
            Operation::Unescrow(from) => x_bank::send_coins(ctx, &from, receiver, &amount),
            Operation::ReduceEscrow => sub_escrow(ctx, token),
        })
        .map_err(|e| credit_error(e, credit.host, receiver, receiver_text))
}

fn credit_error(
    error: Error<SdkError>,
    host: IbcGo,
    receiver: &[u8],
    receiver_text: &str,
) -> SdkError {
    match error {
        Error::Keeper(e) => e,
        Error::ReceiptMint(e) => e.wrap("failed to mint IBC tokens"),
        Error::ReceiptSend(e) => {
            let name = match host {
                IbcGo::V8 => x_auth::bech32(receiver).unwrap_or_default(),
                IbcGo::V10 => receiver_text.to_owned(),
            };
            e.wrap(format!("failed to send coins to receiver {name}"))
        }
        // Go reaches the refund handler's panic only for a returned
        // error. A bank panic has already unwound through that handler.
        Error::RefundSend(e) if e.is_panic() => e,
        Error::RefundSend(e) => sdk::error::go_panic(format!(
            "unable to send coins from module to account despite previously minting coins to module account: {}",
            e.log
        )),
        Error::Unescrow(e) => e.wrap(
            "unable to unescrow tokens, this may be caused by a malicious counterparty module or a bug: please open an issue on counterparty module",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A panic already raised by the bank bypasses the refund error handler.
    #[test]
    fn credit_refund_keeps_the_original_bank_panic() {
        for host in [IbcGo::V8, IbcGo::V10] {
            let bank = sdk::error::go_panic("integer overflow");
            let error = credit_error(Error::RefundSend(bank), host, &[], "");
            assert!(error.is_panic());
            assert_eq!(error.log, "integer overflow");
        }
    }
}
