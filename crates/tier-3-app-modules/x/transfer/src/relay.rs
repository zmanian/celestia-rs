//! ICS-20 packet relay (`keeper/relay.go`, `keeper/msg_server.go`) and the
//! transfer `IBCModule` callbacks (`ibc_module.go`).

use celestia_proto::capability::v1::Capability;
use celestia_proto::ibc::applications::transfer::v1::{
    DenomTrace, MsgTransfer, MsgTransferResponse, MsgUpdateParams, MsgUpdateParamsResponse,
};
use celestia_proto::ibc::core::channel::v1::{Counterparty, Order, Packet};
use celestia_proto::ibc::core::client::v1::Height;
use prost::Message;
use sdk::coins::{Amount, Coin, Coins};
use sdk::event::event;
use sdk::{Context, Result, SdkError};
use x_ibc::errors::{channel as cherr, ibc as ierr, port as porterr};
use x_ibc::router::{Acknowledgement, IbcModule};

use crate::{
    MODULE_NAME, SCOPED_KEEPER, VERSION, denom_metadata, denom_trace_hash, full_denom_path,
    get_denom_trace, get_params, get_port, get_total_escrow_for_denom, ibc_denom, set_denom_trace,
    set_params, set_total_escrow_for_denom,
};

/// `transfer` codespace errors (`types/errors.go`).
pub mod errors {
    use sdk::SdkError;

    fn e(code: u32, desc: &str, log: &str) -> SdkError {
        SdkError::new(
            "transfer",
            code,
            if log.is_empty() {
                desc.to_owned()
            } else {
                format!("{log}: {desc}")
            },
        )
    }
    /// `ErrInvalidPacketTimeout` (2).
    #[must_use]
    pub fn invalid_packet_timeout(log: &str) -> SdkError {
        e(2, "invalid packet timeout", log)
    }
    /// `ErrInvalidDenomForTransfer` (3).
    #[must_use]
    pub fn invalid_denom_for_transfer(log: &str) -> SdkError {
        e(3, "invalid denomination for cross-chain transfer", log)
    }
    /// `ErrInvalidVersion` (4).
    #[must_use]
    pub fn invalid_version(log: &str) -> SdkError {
        e(4, "invalid ICS20 version", log)
    }
    /// `ErrInvalidAmount` (5).
    #[must_use]
    pub fn invalid_amount(log: &str) -> SdkError {
        e(5, "invalid token amount", log)
    }
    /// `ErrTraceNotFound` (6).
    #[must_use]
    pub fn trace_not_found(log: &str) -> SdkError {
        e(6, "denomination trace not found", log)
    }
    /// `ErrSendDisabled` (7).
    #[must_use]
    pub fn send_disabled(log: &str) -> SdkError {
        e(
            7,
            "fungible token transfers from this chain are disabled",
            log,
        )
    }
    /// `ErrReceiveDisabled` (8).
    #[must_use]
    pub fn receive_disabled(log: &str) -> SdkError {
        e(
            8,
            "fungible token transfers to this chain are disabled",
            log,
        )
    }
    /// `ErrMaxTransferChannels` (9).
    #[must_use]
    pub fn max_transfer_channels(log: &str) -> SdkError {
        e(9, "max transfer channels", log)
    }
    /// `ErrInvalidMemo` (11).
    #[must_use]
    pub fn invalid_memo(log: &str) -> SdkError {
        e(11, "invalid memo", log)
    }
}

mod credit;

use cosmos_sdk_ibc::transfer::credit::{Credit, Flow};
use cosmos_sdk_ibc::transfer::{self as ics20, DestinationError, VoucherError};
pub use cosmos_sdk_ibc::transfer::{
    DENOM_PREFIX, MAX_MEMO_BYTES as MAXIMUM_MEMO_LENGTH,
    MAX_RECEIVER_BYTES as MAXIMUM_RECEIVER_LENGTH, SendAction,
};
pub use credit::{credit_blocked, credit_tokens};

// ---------------------------------------------------------------------------
// Packet data
// ---------------------------------------------------------------------------

/// `FungibleTokenPacketData` (`ibc.applications.transfer.v2`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PacketData {
    /// Denom (full trace path).
    pub denom: String,
    /// Amount (decimal string).
    pub amount: String,
    /// Sender.
    pub sender: String,
    /// Receiver.
    pub receiver: String,
    /// Memo.
    pub memo: String,
}

impl PacketData {
    /// `ModuleCdc.UnmarshalJSON(bz, &data)` (jsonpb).
    pub fn decode(bz: &[u8]) -> core::result::Result<Self, String> {
        ics20::decode_module_json(bz)
            .map(Self::from_json_data)
            .map_err(|err| Self::json_error(&err))
    }

    /// Decode before validation. JSON null can clear the v10 message
    /// interface. A caller decoding into a concrete struct uses its default.
    pub fn decode_for(
        host: cosmos_sdk_ibc::IbcGo,
        bz: &[u8],
    ) -> core::result::Result<Option<Self>, String> {
        host.decode_packet_json(bz)
            .map(|packet| packet.map(Self::from_json_data))
            .map_err(|err| Self::json_error(&err))
    }

    fn json_error(error: &ics20::PacketJsonError) -> String {
        error.go_message(|key| gostr::quote(&gostr::from_go_bytes(key.as_bytes())))
    }

    fn from_json_data(data: ics20::DecodedPacketData) -> Self {
        let [denom, amount, sender, receiver, memo] = data
            .into_fields()
            .map(|field| gostr::from_go_vec(field.into_bytes()));
        Self {
            denom,
            amount,
            sender,
            receiver,
            memo,
        }
    }

    /// `GetBytes`: sorted proto3 JSON without defaults
    /// (`mustProtoMarshalJSON` sets `EmitDefaults: false`).
    #[must_use]
    pub fn get_bytes(&self) -> Vec<u8> {
        x_ibc::host::DEFAULT_HOST.packet_bytes(&cosmos_sdk_ibc::transfer::PacketData {
            denom: &gostr::to_go_bytes(&self.denom),
            amount: &gostr::to_go_bytes(&self.amount),
            sender: &gostr::to_go_bytes(&self.sender),
            receiver: &gostr::to_go_bytes(&self.receiver),
            memo: &gostr::to_go_bytes(&self.memo),
        })
    }

    /// `ModuleCdc.MustMarshalJSON(&data)`: field order, defaults emitted.
    #[must_use]
    pub fn marshal_unsorted(&self) -> Vec<u8> {
        use x_ibc::gojson::escape_string as q;
        let s = format!(
            "{{\"denom\":{},\"amount\":{},\"sender\":{},\"receiver\":{},\"memo\":{}}}",
            q(&self.denom),
            q(&self.amount),
            q(&self.sender),
            q(&self.receiver),
            q(&self.memo)
        );
        gostr::to_go_bytes(&s).into_owned()
    }

    /// `FungibleTokenPacketData.ValidateBasic`.
    pub fn validate_basic(&self) -> Result<()> {
        self.validate_for(x_ibc::host::DEFAULT_HOST).map(|_| ())
    }

    /// Validate with the executing application's IBC release and retain
    /// the parsed amount for the keeper.
    pub fn validate_for(&self, host: cosmos_sdk_ibc::IbcGo) -> Result<Amount> {
        use ics20::TransferError;
        host.validate_transfer_packet_with(
            &self.denom,
            &self.amount,
            &self.sender,
            &self.receiver,
            gostr::to_go_bytes,
        )
        .map_err(|err| match err {
            TransferError::Denom(reason) => denom_error(reason),
            TransferError::BlankSender | TransferError::BlankReceiver => {
                ierr::invalid_address(err.to_string())
            }
            // Preserve the historical v8 diagnostic for this application.
            TransferError::NonPositive(ref amount) if host == cosmos_sdk_ibc::IbcGo::V8 => {
                errors::invalid_amount(&format!("{err}: got {amount}"))
            }
            TransferError::InvalidAmount(_) | TransferError::NonPositive(_) => {
                errors::invalid_amount(&err.to_string())
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Denom traces (`types/trace.go`, `types/coin.go`)
// ---------------------------------------------------------------------------

use ibc_types::transfer::split_denom;
pub use ibc_types::transfer::{receiver_chain_is_source, sender_chain_is_source};

/// Parse a denomination trace into the application's protobuf representation.
#[must_use]
pub fn parse_denom_trace(raw: &str) -> DenomTrace {
    let trace = split_denom(raw);
    DenomTrace {
        path: trace.path.to_owned(),
        base_denom: trace.base.to_owned(),
    }
}

/// Check the final component before splitting. The Go parser can consume
/// the final component as a channel when a trace has more than one hop.
pub fn validate_prefixed_denom(denom: &str) -> Result<()> {
    x_ibc::host::DEFAULT_HOST
        .validate_transfer_denom_with(denom, gostr::to_go_bytes)
        .map(|_| ())
        .map_err(denom_error)
}

fn denom_error(error: ics20::DenomError) -> SdkError {
    match error {
        ics20::DenomError::BlankBase => errors::invalid_denom_for_transfer(&error.to_string()),
        ics20::DenomError::InvalidHop(reason) => x_ibc::host::err_invalid_id(&reason),
    }
}

/// `ValidateIBCDenom`.
pub fn validate_ibc_denom(denom: &str) -> Result<()> {
    if !sdk::coins::is_valid_denom(denom) {
        return Err(x_ibc::errors::unregistered(format!(
            "invalid denom: {denom}"
        )));
    }
    ics20::voucher_hash(denom)
        .map(|_| ())
        .map_err(|err| match err {
            VoucherError::Missing(_) => errors::invalid_denom_for_transfer(&err.to_string()),
            VoucherError::Invalid(_, _) => x_ibc::errors::unregistered(err.to_string()),
        })
}

/// `sdk.NewCoin`: Go panics with `Coin.Validate`'s error on an invalid
/// denom or a negative amount.
pub fn new_coin(denom: &str, amount: Amount) -> Result<Coin> {
    let c = Coin::with_amount(denom, amount);
    if !sdk::coins::is_valid_denom(&c.denom) {
        return Err(sdk::error::go_panic(format!("invalid denom: {}", c.denom)));
    }
    if c.amount.is_negative() {
        return Err(sdk::error::go_panic(format!(
            "negative coin amount: {}",
            c.amount
        )));
    }
    Ok(c)
}

/// `sdk.NewCoins(c)`: zero coins are dropped.
#[must_use]
pub fn coins(c: &Coin) -> Coins {
    if c.is_zero() {
        Coins::new()
    } else {
        Coins(vec![c.clone()])
    }
}

/// `DenomPathFromHash`.
pub fn denom_path_from_hash(ctx: &mut Context<'_>, denom: &str) -> Result<String> {
    let hex = &denom[DENOM_PREFIX.len() + 1..];
    let hash = crate::parse_trace_hash(hex)
        .map_err(|e| errors::invalid_denom_for_transfer(&e.to_string()))?;
    let trace = get_denom_trace(ctx, &hash)?.ok_or_else(|| errors::trace_not_found(hex))?;
    Ok(full_denom_path(&trace))
}

/// Keep the older codec path for Go strings whose internal representation
/// differs from their bytes, or a path outside the shared voucher format.
pub(super) fn register_remote(
    ctx: &mut Context<'_>,
    trace: &DenomTrace,
) -> Result<([u8; 32], String)> {
    if gostr::to_go_bytes(&trace.path).as_ref() == trace.path.as_bytes()
        && gostr::to_go_bytes(&trace.base_denom).as_ref() == trace.base_denom.as_bytes()
        && let Some(voucher) = ics20::voucher::Voucher::new(
            x_ibc::host::DEFAULT_HOST,
            &trace.path,
            trace.base_denom.as_bytes(),
        )
    {
        crate::register_voucher(ctx, &voucher)?;
        return Ok((*voucher.hash(), voucher.denom().to_owned()));
    }

    let hash = denom_trace_hash(trace);
    if !has_denom_trace(ctx, &hash)? {
        set_denom_trace(ctx, trace)?;
    }
    let voucher_denom = ibc_denom(trace);
    if !has_denom_metadata(ctx, &voucher_denom)? {
        x_bank::set_denom_metadata(ctx, &denom_metadata(trace))?;
    }
    Ok((hash, voucher_denom))
}

/// `HasDenomTrace`.
fn has_denom_trace(ctx: &mut Context<'_>, hash: &[u8]) -> Result<bool> {
    ctx.has(crate::STORE_KEY, &crate::trace_key(hash))
}

/// bank `HasDenomMetaData`.
fn has_denom_metadata(ctx: &mut Context<'_>, denom: &str) -> Result<bool> {
    ctx.has(
        x_bank::STORE_KEY,
        &sdk::codec::key(&[&[0x01], denom.as_bytes()]),
    )
}

// ---------------------------------------------------------------------------
// Escrow
// ---------------------------------------------------------------------------

/// `currentTotalEscrow.Add(token)` + `SetTotalEscrowForDenom` (Go panics
/// when the sum exceeds 256 bits).
pub fn add_escrow(ctx: &mut Context<'_>, token: &Coin) -> Result<()> {
    let cur = get_total_escrow_for_denom(ctx, &token.denom)?;
    let cur = Amount::parse(&cur.amount).unwrap_or_else(|_| Amount::zero());
    let new = cur
        .checked_add(&token.amount)
        .map_err(sdk::coins::add_panic)?;
    set_total_escrow_for_denom(ctx, &Coin::with_amount(token.denom.clone(), new).to_proto())
}

/// `currentTotalEscrow.Sub(token)` + `SetTotalEscrowForDenom` (Go panics
/// when the result is negative).
pub fn sub_escrow(ctx: &mut Context<'_>, token: &Coin) -> Result<()> {
    let cur = get_total_escrow_for_denom(ctx, &token.denom)?;
    let cur = Amount::parse(&cur.amount).unwrap_or_else(|_| Amount::zero());
    let new = cur
        .checked_sub(&token.amount)
        .map_err(sdk::coins::math_err)?;
    if new.is_negative() {
        return Err(sdk::error::go_panic(format!(
            "negative coin amount: {new}{}",
            token.denom
        )));
    }
    set_total_escrow_for_denom(ctx, &Coin::with_amount(token.denom.clone(), new).to_proto())
}

// ---------------------------------------------------------------------------
// MsgTransfer
// ---------------------------------------------------------------------------

/// Applies the outgoing transfer after the chain's send checks and denomination
/// resolution. The caller selects the action from its ibc-go version's trace.
pub fn take_tokens(
    ctx: &mut Context<'_>,
    sender: &[u8],
    token: &Coin,
    action: SendAction,
) -> Result<()> {
    use ics20::debit::{Error, Operation};

    let amount = coins(token);
    action
        .debit(|op| match op {
            Operation::Escrow(address) => x_bank::send_coins(ctx, sender, &address, &amount),
            Operation::IncreaseEscrow => add_escrow(ctx, token),
            Operation::SendToModule => {
                x_bank::send_from_account_to_module(ctx, sender, MODULE_NAME, &amount)
            }
            Operation::Burn => x_bank::burn_coins(ctx, MODULE_NAME, &amount),
        })
        .map_err(|error| match error {
            Error::Keeper(e) => e,
            Error::Burn(e) if e.is_panic() => e,
            Error::Burn(e) => sdk::error::go_panic(format!(
                "cannot burn coins after a successful send to a module account: {}",
                e.log
            )),
        })
}

/// `sendTransfer`: returns the packet sequence.
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors ibc-go's sendTransfer arguments"
)]
pub fn send_transfer(
    ctx: &mut Context<'_>,
    port: &str,
    chan: &str,
    token: &Coin,
    sender: &[u8],
    receiver: &str,
    timeout_height: &Height,
    timeout_timestamp: u64,
    memo: &str,
) -> Result<u64> {
    if x_ibc::channel::get_channel(ctx, port, chan)?.is_none() {
        return Err(cherr::channel_not_found(format!(
            "port ID ({port}) channel ID ({chan})"
        )));
    }
    let cap = SCOPED_KEEPER
        .get_capability(ctx, &x_ibc::host::channel_capability_path(port, chan))?
        .ok_or_else(|| {
            cherr::channel_capability_not_found("module does not own channel capability")
        })?;
    let mut full_denom_path = token.denom.clone();
    if token.denom.starts_with("ibc/") {
        full_denom_path = denom_path_from_hash(ctx, &token.denom)?;
    }
    let mut token = token.clone();
    // Only the bank and packet see the resolved v8 amount. The
    // message server still emits the sender's original spend limit.
    if x_ibc::host::DEFAULT_HOST.send_amount(&token.amount.to_string())
        == ics20::SendAmount::TotalBalance
    {
        token.amount = x_bank::get_balance(ctx, sender, &token.denom)?.amount;
    }
    let action = SendAction::from_v8_path(port, chan, &full_denom_path);
    take_tokens(ctx, sender, &token, action)?;
    let data = PacketData {
        denom: full_denom_path,
        amount: token.amount.to_string(),
        sender: x_auth::bech32(sender)?,
        receiver: receiver.to_owned(),
        memo: memo.to_owned(),
    };
    x_ibc::channel::send_packet(
        ctx,
        &cap,
        port,
        chan,
        timeout_height,
        timeout_timestamp,
        &data.get_bytes(),
    )
}

/// `sdk.AccAddressFromBech32` (errors are unregistered Go errors, except an
/// empty decoded address).
pub fn acc_address(s: &str) -> Result<Vec<u8>> {
    if s.trim().is_empty() {
        return Err(x_ibc::errors::unregistered(
            "empty address string is not allowed",
        ));
    }
    // `sdk.AccAddressFromBech32`: `GetFromBech32` (plain errors with Go's
    // bech32 messages) then `VerifyAddressFormat`.
    let (hrp, bz) = encoding::bech32::decode_and_convert(s).map_err(x_ibc::errors::unregistered)?;
    if hrp != sdk::address::prefixes().acc {
        return Err(x_ibc::errors::unregistered(format!(
            "invalid Bech32 prefix; expected {}, got {hrp}",
            sdk::address::prefixes().acc
        )));
    }
    if bz.is_empty() {
        return Err(sdk::error::sdk::unknown_address(
            "addresses cannot be empty",
        ));
    }
    if bz.len() > 255 {
        return Err(sdk::error::sdk::unknown_address(format!(
            "address max length is 255, got {}",
            bz.len()
        )));
    }
    Ok(bz)
}

/// Keeper `Transfer` (the msg server, also called by PFM without
/// `ValidateBasic`).
pub fn transfer(ctx: &mut Context<'_>, msg: &MsgTransfer) -> Result<MsgTransferResponse> {
    if !get_params(ctx)?.send_enabled {
        return Err(errors::send_disabled(""));
    }
    let sender = acc_address(&msg.sender)?;
    let token_pb = msg.token.clone().unwrap_or_default();
    let token = x_ibc::host::DEFAULT_HOST.check_send(
        ctx,
        |ctx| {
            let token = Coin::from_proto(&token_pb)?;
            x_bank::msgs::is_send_enabled_coins(ctx, &Coins(vec![token.clone()])).map_err(
                |_| {
                    errors::send_disabled(&format!(
                        "{} transfers are currently disabled",
                        token.denom
                    ))
                },
            )?;
            Ok(token)
        },
        |_| {
            if x_bank::is_blocked(&sender) {
                return Err(ierr::unauthorized(format!(
                    "{} is not allowed to send funds",
                    msg.sender
                )));
            }
            Ok(())
        },
    )?;
    let seq = send_transfer(
        ctx,
        &msg.source_port,
        &msg.source_channel,
        &token,
        &sender,
        &msg.receiver,
        &msg.timeout_height.unwrap_or_default(),
        msg.timeout_timestamp,
        &msg.memo,
    )?;
    ctx.events.emit_all([
        event(
            "ibc_transfer",
            [
                ("sender", msg.sender.clone()),
                ("receiver", msg.receiver.clone()),
                ("amount", token.amount.to_string()),
                ("denom", token.denom.clone()),
                ("memo", msg.memo.clone()),
            ],
        ),
        event("message", [("module", MODULE_NAME)]),
    ]);
    Ok(MsgTransferResponse { sequence: seq })
}

/// `MsgTransfer.ValidateBasic`.
pub fn validate_msg_transfer(msg: &MsgTransfer) -> Result<()> {
    x_ibc::host::port_identifier_validator(&msg.source_port)
        .map_err(|e| e.wrap("invalid source port ID"))?;
    x_ibc::host::channel_identifier_validator(&msg.source_channel)
        .map_err(|e| e.wrap("invalid source channel ID"))?;
    let t = msg.token.clone().unwrap_or_default();
    if t.amount.is_empty() {
        // A nil amount fails `IsValid`; `Coin.String()` prints `<nil>`.
        return Err(ierr::invalid_coins(sdk::coins::raw_coins_string(
            std::slice::from_ref(&t),
        )));
    }
    let token = Coin::from_proto(&t)
        .map_err(|_| ierr::invalid_coins(format!("{}{}", t.amount, t.denom)))?;
    if !token.is_valid() {
        return Err(ierr::invalid_coins(token.to_string()));
    }
    if !token.amount.is_positive() {
        return Err(ierr::insufficient_funds(token.to_string()));
    }
    sdk::address::acc_from_bech32_go_v(&msg.sender).map_err(|e| {
        ierr::invalid_address(format!("string could not be parsed as address: {e}"))
    })?;
    ics20::validate_destination(
        &gostr::to_go_bytes(&msg.receiver),
        &gostr::to_go_bytes(&msg.memo),
    )
    .map_err(|err| match err {
        DestinationError::MissingReceiver | DestinationError::ReceiverTooLong => {
            ierr::invalid_address(err.to_string())
        }
        DestinationError::MemoTooLong => errors::invalid_memo(&err.to_string()),
    })?;
    validate_ibc_denom(&token.denom)
}

/// `MsgUpdateParams` (authority: gov).
pub fn update_params(
    ctx: &mut Context<'_>,
    msg: &MsgUpdateParams,
) -> Result<MsgUpdateParamsResponse> {
    let auth = x_ibc::msgs::authority();
    if auth != msg.signer {
        return Err(ierr::unauthorized(format!(
            "expected {auth}, got {}",
            msg.signer
        )));
    }
    set_params(ctx, &msg.params.unwrap_or_default())?;
    Ok(MsgUpdateParamsResponse {})
}

/// `MsgUpdateParams.ValidateBasic`.
pub fn validate_msg_update_params(msg: &MsgUpdateParams) -> Result<()> {
    sdk::address::acc_from_bech32_go_v(&msg.signer)
        .map(|_| ())
        .map_err(|e| ierr::invalid_address(format!("string could not be parsed as address: {e}")))
}

// ---------------------------------------------------------------------------
// Receive, acknowledgement, timeout (keeper)
// ---------------------------------------------------------------------------

/// Keeper `OnRecvPacket`.
pub fn on_recv_packet(ctx: &mut Context<'_>, p: &Packet, data: &PacketData) -> Result<()> {
    let amount = data
        .validate_for(x_ibc::host::DEFAULT_HOST)
        .map_err(|e| e.wrap("error validating ICS-20 transfer packet data"))?;
    if !get_params(ctx)?.receive_enabled {
        return Err(errors::receive_disabled(""));
    }
    let receiver = acc_address(&data.receiver).map_err(|e| {
        e.wrap(format!(
            "failed to decode receiver address: {}",
            data.receiver
        ))
    })?;
    let local = x_ibc::host::DEFAULT_HOST.receive_denom(
        (&p.source_port, &p.source_channel),
        (&p.destination_port, &p.destination_channel),
        &data.denom,
    );
    let credit = Credit {
        host: x_ibc::host::DEFAULT_HOST,
        flow: Flow::Receipt,
        action: local.action,
    };
    let destination = (p.destination_port.as_str(), p.destination_channel.as_str());
    if local.action == ics20::ReceiveAction::Unescrow {
        let token = new_coin(&local.bank_denom(), amount)?;
        if credit_blocked(credit, &receiver) {
            return Err(ierr::unauthorized(format!(
                "{} is not allowed to receive funds",
                x_auth::bech32(&receiver)?
            )));
        }
        return credit_tokens(ctx, credit, destination, &receiver, &data.receiver, &token);
    }
    let trace = DenomTrace {
        path: local.path,
        base_denom: local.base,
    };
    let (hash, voucher_denom) = register_remote(ctx, &trace)?;
    ctx.events.emit(event(
        "denomination_trace",
        [
            ("trace_hash", upper_hex(&hash)),
            ("denom", voucher_denom.clone()),
        ],
    ));
    let voucher = new_coin(&voucher_denom, amount)?;
    credit_tokens(
        ctx,
        credit,
        destination,
        &receiver,
        &data.receiver,
        &voucher,
    )
}

fn upper_hex(b: &[u8]) -> String {
    use std::fmt::Write as _;
    b.iter()
        .fold(String::with_capacity(b.len() * 2), |mut s, x| {
            let _ = write!(s, "{x:02X}");
            s
        })
}

/// `refundPacketToken`.
pub fn refund_packet_token(ctx: &mut Context<'_>, p: &Packet, data: &PacketData) -> Result<()> {
    let local =
        x_ibc::host::DEFAULT_HOST.refund_denom((&p.source_port, &p.source_channel), &data.denom);
    let amount = Amount::parse(&data.amount).map_err(|_| {
        errors::invalid_amount(&format!(
            "unable to parse transfer amount ({}) into math.Int",
            data.amount
        ))
    })?;
    let token = new_coin(&local.bank_denom(), amount)?;
    let sender = acc_address(&data.sender)?;
    let credit = Credit {
        host: x_ibc::host::DEFAULT_HOST,
        flow: Flow::Refund,
        action: local.action,
    };
    credit_tokens(
        ctx,
        credit,
        (&p.source_port, &p.source_channel),
        &sender,
        &data.sender,
        &token,
    )
}

// ---------------------------------------------------------------------------
// IBCModule
// ---------------------------------------------------------------------------

/// The transfer application (`transfer.IBCModule`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TransferModule;

/// `ValidateTransferChannelParams`.
pub fn validate_channel_params(
    ctx: &mut Context<'_>,
    order: Order,
    port: &str,
    chan: &str,
) -> Result<()> {
    let seq = chan
        .strip_prefix(x_ibc::channel::CHANNEL_PREFIX)
        .filter(|_| x_ibc::channel::is_valid_channel_id(chan))
        .and_then(x_ibc::height::parse_u64)
        .ok_or_else(|| {
            x_ibc::errors::host::invalid_id(
                "channel identifier is not in the format: `channel-{N}`",
            )
        })?;
    if seq > u64::from(u32::MAX) {
        return Err(errors::max_transfer_channels(&format!(
            "channel sequence {seq} is greater than max allowed transfer channels {}",
            u32::MAX
        )));
    }
    if order != Order::Unordered {
        return Err(cherr::invalid_channel_ordering(format!(
            "expected ORDER_UNORDERED channel, got {} ",
            x_ibc::channel::order_name(order as i32)
        )));
    }
    let bound = get_port(ctx)?;
    if bound != port {
        return Err(porterr::invalid_port(format!(
            "invalid port: {port}, expected {bound}"
        )));
    }
    Ok(())
}

fn packet_event(attrs: Vec<(&str, String)>) -> celestia_proto::celestia_core_proto::abci::Event {
    event("fungible_token_packet", attrs)
}

impl IbcModule for TransferModule {
    fn on_chan_open_init(
        &self,
        ctx: &mut Context<'_>,
        order: Order,
        _hops: &[String],
        port_id: &str,
        channel_id: &str,
        cap: &Capability,
        _cp: &Counterparty,
        version: &str,
    ) -> Result<String> {
        validate_channel_params(ctx, order, port_id, channel_id)?;
        let version = if version.trim().is_empty() {
            VERSION
        } else {
            version
        };
        if version != VERSION {
            return Err(errors::invalid_version(&format!(
                "expected {VERSION}, got {version}"
            )));
        }
        SCOPED_KEEPER.claim_capability(
            ctx,
            cap,
            &x_ibc::host::channel_capability_path(port_id, channel_id),
        )?;
        Ok(version.to_owned())
    }

    fn on_chan_open_try(
        &self,
        ctx: &mut Context<'_>,
        order: Order,
        _hops: &[String],
        port_id: &str,
        channel_id: &str,
        cap: &Capability,
        _cp: &Counterparty,
        _cp_version: &str,
    ) -> Result<String> {
        validate_channel_params(ctx, order, port_id, channel_id)?;
        SCOPED_KEEPER.claim_capability(
            ctx,
            cap,
            &x_ibc::host::channel_capability_path(port_id, channel_id),
        )?;
        Ok(VERSION.to_owned())
    }

    fn on_chan_open_ack(
        &self,
        _ctx: &mut Context<'_>,
        _port_id: &str,
        _channel_id: &str,
        _cp_channel: &str,
        cp_version: &str,
    ) -> Result<()> {
        if cp_version != VERSION {
            return Err(errors::invalid_version(&format!(
                "invalid counterparty version: expected {VERSION}, got {cp_version}"
            )));
        }
        Ok(())
    }

    fn on_chan_open_confirm(&self, _ctx: &mut Context<'_>, _p: &str, _c: &str) -> Result<()> {
        Ok(())
    }

    fn on_chan_close_init(&self, _ctx: &mut Context<'_>, _p: &str, _c: &str) -> Result<()> {
        Err(ierr::invalid_request("user cannot close channel"))
    }

    fn on_chan_close_confirm(&self, _ctx: &mut Context<'_>, _p: &str, _c: &str) -> Result<()> {
        Ok(())
    }

    fn on_recv_packet(
        &self,
        ctx: &mut Context<'_>,
        p: &Packet,
        _relayer: &[u8],
    ) -> Result<Option<Acknowledgement>> {
        let mut ack = Acknowledgement::result(&[1]);
        let mut ack_err: Option<SdkError> = None;
        let data = PacketData::decode(&p.data).unwrap_or_else(|_| {
            let e = ierr::invalid_type("cannot unmarshal ICS-20 transfer packet data");
            ack = Acknowledgement::error(&e);
            ack_err = Some(e);
            PacketData::default()
        });
        if ack.success
            && let Err(e) = on_recv_packet(ctx, p, &data)
        {
            // Go panics propagate (the tx fails) instead of becoming an ack.
            if e.codespace == "undefined" && e.code == 111_222 {
                return Err(e);
            }
            ack = Acknowledgement::error(&e);
            ack_err = Some(e);
        }
        let mut attrs = vec![
            ("module", MODULE_NAME.to_owned()),
            ("sender", data.sender.clone()),
            ("receiver", data.receiver.clone()),
            ("denom", data.denom.clone()),
            ("amount", data.amount.clone()),
            ("memo", data.memo.clone()),
            ("success", ack.success.to_string()),
        ];
        if let Some(e) = &ack_err {
            attrs.push(("error", e.log.clone()));
        }
        ctx.events.emit(packet_event(attrs));
        Ok(Some(ack))
    }

    fn on_acknowledgement_packet(
        &self,
        ctx: &mut Context<'_>,
        p: &Packet,
        acknowledgement: &[u8],
        _relayer: &[u8],
    ) -> Result<()> {
        let (ack, nil_result) = x_ibc::channel::decode_acknowledgement_go(acknowledgement)
            .map_err(|e| {
                ierr::unknown_request(format!(
                    "cannot unmarshal ICS-20 transfer packet acknowledgement: {e}"
                ))
            })?;
        let data = PacketData::decode(&p.data).map_err(|e| {
            ierr::unknown_request(format!("cannot unmarshal ICS-20 transfer packet data: {e}"))
        })?;
        // `ModuleCdc.MustMarshalJSON(&ack)` must reproduce the bytes (a
        // nil `result` from `{"result":null}` marshals back as `null`).
        let bz = x_ibc::channel::marshal_acknowledgement_go(&ack, nil_result);
        if *bz != *acknowledgement {
            return Err(ierr::invalid_type(format!(
                "acknowledgement did not marshal to expected bytes: {} \u{2260} {}",
                hex::encode_upper(&*bz),
                hex::encode_upper(acknowledgement)
            )));
        }
        if let x_ibc::channel::AckResponse::Error(_) = ack {
            refund_packet_token(ctx, p, &data)?;
        }
        ctx.events.emit(packet_event(vec![
            ("module", MODULE_NAME.to_owned()),
            ("sender", data.sender.clone()),
            ("receiver", data.receiver.clone()),
            ("denom", data.denom.clone()),
            ("amount", data.amount.clone()),
            ("memo", data.memo.clone()),
            ("acknowledgement", ack_text(&ack)),
        ]));
        match ack {
            x_ibc::channel::AckResponse::Result(r) => ctx
                .events
                .emit(packet_event(vec![("success", gostr::from_go_vec(r))])),
            x_ibc::channel::AckResponse::Error(e) => {
                ctx.events.emit(packet_event(vec![("error", e)]));
            }
            x_ibc::channel::AckResponse::Empty => {}
        }
        Ok(())
    }

    fn on_timeout_packet(&self, ctx: &mut Context<'_>, p: &Packet, _relayer: &[u8]) -> Result<()> {
        let data = PacketData::decode(&p.data).map_err(|e| {
            ierr::unknown_request(format!("cannot unmarshal ICS-20 transfer packet data: {e}"))
        })?;
        refund_packet_token(ctx, p, &data)?;
        ctx.events.emit(event(
            "timeout",
            [
                ("module", MODULE_NAME.to_owned()),
                ("refund_receiver", data.sender.clone()),
                ("refund_denom", data.denom.clone()),
                ("refund_amount", data.amount.clone()),
                ("memo", data.memo.clone()),
            ],
        ));
        Ok(())
    }

    fn upgradable(&self) -> bool {
        true
    }
}

/// `Acknowledgement.String()` (gogoproto compact text format).
#[must_use]
pub fn ack_text(ack: &x_ibc::channel::AckResponse) -> String {
    match ack {
        x_ibc::channel::AckResponse::Empty => String::new(),
        x_ibc::channel::AckResponse::Result(r) => format!("result:{} ", proto_text_bytes(r)),
        x_ibc::channel::AckResponse::Error(e) => {
            format!("error:{} ", proto_text_bytes(&gostr::to_go_bytes(e)))
        }
    }
}

/// Protobuf text-format quoting of a bytes/string field.
fn proto_text_bytes(b: &[u8]) -> String {
    let mut out = String::from("\"");
    for &c in b {
        match c {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(char::from(c)),
            _ => {
                let _ = core::fmt::Write::write_fmt(&mut out, format_args!("\\{c:03o}"));
            }
        }
    }
    out.push('"');
    out
}

/// Encodes a packed `Any` response (for the router).
#[must_use]
pub fn encode<M: Message>(m: &M) -> Vec<u8> {
    m.encode_to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sdk::{ExecMode, Header, Kind, MultiStore};

    fn packet() -> Packet {
        Packet {
            sequence: 1,
            source_port: "transfer".into(),
            source_channel: "channel-0".into(),
            destination_port: "transfer".into(),
            destination_channel: "channel-1".into(),
            data: PacketData {
                denom: "utia".into(),
                amount: "1".into(),
                sender: "celestia1lhzywt3sxla3x7mfm3kep5aycfakqcc90qt5nv".into(),
                receiver: "r".into(),
                memo: String::new(),
            }
            .get_bytes(),
            ..Default::default()
        }
    }

    fn credit_stores() -> Result<MultiStore> {
        let mut store = MultiStore::new();
        for name in [crate::STORE_KEY, x_bank::STORE_KEY, x_auth::STORE_KEY] {
            store.mount(name, Kind::Iavl)?;
        }
        Ok(store)
    }

    // A bank panic while reducing supply bypasses the IBC burn error wrapper.
    #[test]
    fn debit_preserves_a_bank_supply_panic() -> Result<()> {
        let mut store = credit_stores()?;
        let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
        let coin = Coin::new("utia", 7);
        let sender = [7; 20];
        x_bank::set_balance(&mut ctx, &sender, &coin)?;
        let error = sdk::error::recover(|| take_tokens(&mut ctx, &sender, &coin, SendAction::Burn))
            .unwrap_err();
        assert!(error.is_panic());
        assert!(error.log.starts_with("negative coin amount"), "{error:?}");
        Ok(())
    }

    // A failed debit must leave the cross-channel escrow total untouched.
    #[test]
    fn debit_increases_escrow_only_after_a_successful_payment() -> Result<()> {
        let mut store = credit_stores()?;
        let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
        let coin = Coin::new("utia", 7);
        let sender = [7; 20];
        let escrow = crate::escrow_address("transfer", "channel-2");
        let action = SendAction::Escrow(escrow);
        add_escrow(&mut ctx, &Coin::new("utia", 11))?;
        assert!(take_tokens(&mut ctx, &sender, &coin, action).is_err());
        assert_eq!(get_total_escrow_for_denom(&mut ctx, "utia")?.amount, "11");
        x_bank::set_balance(&mut ctx, &sender, &coin)?;
        take_tokens(&mut ctx, &sender, &coin, action)?;
        assert_eq!(x_bank::get_balance(&mut ctx, &escrow, "utia")?, coin);
        assert_eq!(get_total_escrow_for_denom(&mut ctx, "utia")?.amount, "18");
        Ok(())
    }

    // Escrow is local to the destination on receipt and the source on refund.
    #[test]
    fn credit_releases_from_the_receiving_or_refunding_channel() -> Result<()> {
        let packet = packet();
        let user = [7; 20];
        for refund in [false, true] {
            let mut store = credit_stores()?;
            let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
            set_params(
                &mut ctx,
                &celestia_proto::ibc::applications::transfer::v1::Params {
                    send_enabled: true,
                    receive_enabled: true,
                },
            )?;
            let (source, wire) = if refund {
                (&packet.source_channel, "utia")
            } else {
                (&packet.destination_channel, "transfer/channel-0/utia")
            };
            let address = crate::escrow_address("transfer", source);
            let escrow = Coin::new("utia", 11);
            x_bank::set_balance(&mut ctx, &address, &escrow)?;
            add_escrow(&mut ctx, &escrow)?;
            let data = PacketData {
                denom: wire.into(),
                amount: "7".into(),
                sender: x_auth::bech32(&user)?,
                receiver: x_auth::bech32(&user)?,
                memo: String::new(),
            };
            let deliver = if refund {
                refund_packet_token
            } else {
                on_recv_packet
            };
            deliver(&mut ctx, &packet, &data)?;
            assert_eq!(
                x_bank::get_balance(&mut ctx, &user, "utia")?,
                Coin::new("utia", 7)
            );
            assert_eq!(
                x_bank::get_balance(&mut ctx, &address, "utia")?,
                Coin::new("utia", 4)
            );
            let err = deliver(&mut ctx, &packet, &data).unwrap_err();
            assert!(err.log.starts_with("unable to unescrow tokens"), "{err:?}");
            assert_eq!(get_total_escrow_for_denom(&mut ctx, "utia")?.amount, "4");
        }
        Ok(())
    }

    // The v8 bank rejects this payout after minting. Only a refund panics.
    #[test]
    fn credit_minted_voucher_preserves_v8_payout_errors() -> Result<()> {
        let blocked = x_auth::bech32(&x_auth::module_address(x_auth::FEE_COLLECTOR))?;
        for refund in [false, true] {
            let mut store = credit_stores()?;
            let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
            set_params(
                &mut ctx,
                &celestia_proto::ibc::applications::transfer::v1::Params {
                    send_enabled: true,
                    receive_enabled: true,
                },
            )?;
            let data = PacketData {
                denom: if refund {
                    "transfer/channel-0/utia"
                } else {
                    "utia"
                }
                .into(),
                amount: "7".into(),
                sender: blocked.clone(),
                receiver: blocked.clone(),
                memo: String::new(),
            };
            if refund {
                let err = refund_packet_token(&mut ctx, &packet(), &data).unwrap_err();
                assert!(err.is_panic(), "{err:?}");
                assert!(err.log.contains("despite previously minting coins"));
            } else {
                let err = on_recv_packet(&mut ctx, &packet(), &data).unwrap_err();
                assert!(!err.is_panic());
                assert!(
                    err.log
                        .starts_with(&format!("failed to send coins to receiver {blocked}:")),
                    "{err:?}"
                );
            }
        }
        Ok(())
    }

    /// `sdk.NewCoin` panics with `Coin.Validate`'s error: the denom
    /// check first, then the sign of the amount.
    #[test]
    fn new_coin_panics_with_the_validate_error() {
        let err = new_coin("a", Amount::from(1u64)).unwrap_err();
        assert!(err.is_panic());
        assert_eq!(err.log, "invalid denom: a");
        let err = new_coin("utia", Amount::from(-1i64)).unwrap_err();
        assert_eq!(err.log, "negative coin amount: -1");
    }

    /// `{"result":null}`: gogoproto `jsonpb` decodes a nil `Result` and
    /// `MustMarshalJSON` writes it back as `null`, so ibc-go accepts it as
    /// a success acknowledgement (no refund).
    #[test]
    fn nil_result_acknowledgement_is_a_success() {
        let mut store = MultiStore::new();
        let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
        TransferModule
            .on_acknowledgement_packet(&mut ctx, &packet(), b"{\"result\":null}", &[])
            .unwrap();
        let attrs: Vec<(String, String)> = ctx
            .events
            .events()
            .iter()
            .flat_map(|e| e.attributes.iter())
            .map(|a| (a.key.clone(), a.value.clone()))
            .collect();
        assert!(attrs.contains(&("acknowledgement".into(), "result:\"\" ".into())));
        assert!(attrs.contains(&("success".into(), String::new())));
    }

    /// `currentTotalEscrow.Add(token)`: `math.Int.Add` panics past 256
    /// bits (`ErrPanic`), not `ErrInvalidCoins`.
    #[test]
    fn escrow_total_overflow_is_a_go_panic() {
        let mut store = MultiStore::new();
        store.mount(crate::STORE_KEY, Kind::Iavl).unwrap();
        let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
        let max = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        set_total_escrow_for_denom(
            &mut ctx,
            &celestia_proto::cosmos::base::v1beta1::Coin {
                denom: "utia".into(),
                amount: max.into(),
            },
        )
        .unwrap();
        let err = add_escrow(&mut ctx, &Coin::new("utia", 1)).unwrap_err();
        assert!(err.is_panic(), "{err:?}");
    }
}
