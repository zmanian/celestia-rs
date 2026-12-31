//! ICS-26 routing (`core/05-port/types`): the callbacks an IBC application
//! implements, and the router from module names to applications.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use celestia_proto::capability::v1::Capability;
use celestia_proto::ibc::core::channel::v1::{Counterparty, Order, Packet};
use cosmos_sdk_ibc::{IbcGo, acknowledgement};
use sdk::{Context, Result};

/// An acknowledgement returned by `OnRecvPacket`
/// (`exported.Acknowledgement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acknowledgement {
    /// `Success()`.
    pub success: bool,
    /// `Acknowledgement()` bytes.
    pub bytes: Vec<u8>,
}

impl Acknowledgement {
    /// `channeltypes.NewResultAcknowledgement(result)`: `{"result":"<b64>"}`.
    #[must_use]
    pub fn result(result: &[u8]) -> Self {
        Self {
            success: true,
            bytes: acknowledgement::result(result),
        }
    }

    /// `channeltypes.NewErrorAcknowledgement(err)`: only the ABCI code is
    /// kept (codespace and log are non-deterministic).
    #[must_use]
    pub fn error(err: &sdk::SdkError) -> Self {
        Self {
            success: false,
            bytes: acknowledgement::error(err.code),
        }
    }

    /// Include the codespace only for callbacks selecting this constructor.
    #[must_use]
    pub fn error_with_codespace(version: IbcGo, err: &sdk::SdkError) -> Self {
        Self {
            success: false,
            bytes: acknowledgement::error_with_codespace(
                version,
                err.codespace.as_bytes(),
                err.code,
            ),
        }
    }

    /// An application-defined error in Celestia's ibc-go v8 format.
    #[must_use]
    pub fn error_string(s: &str) -> Self {
        Self::error_string_for(crate::host::DEFAULT_HOST, s)
    }

    /// Serialize application errors with the active IBC release's JSON rules.
    #[must_use]
    pub fn error_string_for(version: IbcGo, s: &str) -> Self {
        Self {
            success: false,
            bytes: acknowledgement::error_text(version, &gostr::to_go_bytes(s)),
        }
    }
}

/// Standard base64 with padding for Go byte slices.
#[must_use]
pub fn base64_std(b: &[u8]) -> String {
    STANDARD.encode(b)
}

/// The application callbacks (`porttypes.IBCModule`).
pub trait IbcModule {
    /// `OnChanOpenInit`: returns the version.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors Go's porttypes.IBCModule OnChanOpenInit arguments"
    )]
    fn on_chan_open_init(
        &self,
        ctx: &mut Context<'_>,
        order: Order,
        connection_hops: &[String],
        port_id: &str,
        channel_id: &str,
        cap: &Capability,
        counterparty: &Counterparty,
        version: &str,
    ) -> Result<String>;

    /// `OnChanOpenTry`: returns the version.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors Go's porttypes.IBCModule OnChanOpenTry arguments"
    )]
    fn on_chan_open_try(
        &self,
        ctx: &mut Context<'_>,
        order: Order,
        connection_hops: &[String],
        port_id: &str,
        channel_id: &str,
        cap: &Capability,
        counterparty: &Counterparty,
        counterparty_version: &str,
    ) -> Result<String>;

    /// `OnChanOpenAck`.
    fn on_chan_open_ack(
        &self,
        ctx: &mut Context<'_>,
        port_id: &str,
        channel_id: &str,
        counterparty_channel_id: &str,
        counterparty_version: &str,
    ) -> Result<()>;

    /// `OnChanOpenConfirm`.
    fn on_chan_open_confirm(
        &self,
        ctx: &mut Context<'_>,
        port_id: &str,
        channel_id: &str,
    ) -> Result<()>;

    /// `OnChanCloseInit`.
    fn on_chan_close_init(
        &self,
        ctx: &mut Context<'_>,
        port_id: &str,
        channel_id: &str,
    ) -> Result<()>;

    /// `OnChanCloseConfirm`.
    fn on_chan_close_confirm(
        &self,
        ctx: &mut Context<'_>,
        port_id: &str,
        channel_id: &str,
    ) -> Result<()>;

    /// `OnRecvPacket`: `None` for an asynchronous acknowledgement.
    /// Errors are Go panics (recovered by `runTx`).
    fn on_recv_packet(
        &self,
        ctx: &mut Context<'_>,
        packet: &Packet,
        relayer: &[u8],
    ) -> Result<Option<Acknowledgement>>;

    /// `OnAcknowledgementPacket`.
    fn on_acknowledgement_packet(
        &self,
        ctx: &mut Context<'_>,
        packet: &Packet,
        acknowledgement: &[u8],
        relayer: &[u8],
    ) -> Result<()>;

    /// `OnTimeoutPacket`.
    fn on_timeout_packet(
        &self,
        ctx: &mut Context<'_>,
        packet: &Packet,
        relayer: &[u8],
    ) -> Result<()>;

    /// Whether the application implements `UpgradableModule`.
    fn upgradable(&self) -> bool {
        false
    }

    /// `OnChanUpgradeInit` (upgradable modules): returns the version.
    fn on_chan_upgrade_init(
        &self,
        _ctx: &mut Context<'_>,
        _port_id: &str,
        _channel_id: &str,
        _order: Order,
        _connection_hops: &[String],
        _version: &str,
    ) -> Result<String> {
        Err(sdk::error::sdk::not_supported("channel upgrades"))
    }

    /// `OnChanUpgradeTry` (upgradable modules): returns the version.
    fn on_chan_upgrade_try(
        &self,
        _ctx: &mut Context<'_>,
        _port_id: &str,
        _channel_id: &str,
        _order: Order,
        _connection_hops: &[String],
        _counterparty_version: &str,
    ) -> Result<String> {
        Err(sdk::error::sdk::not_supported("channel upgrades"))
    }

    /// `OnChanUpgradeAck` (upgradable modules).
    fn on_chan_upgrade_ack(
        &self,
        _ctx: &mut Context<'_>,
        _port_id: &str,
        _channel_id: &str,
        _counterparty_version: &str,
    ) -> Result<()> {
        Err(sdk::error::sdk::not_supported("channel upgrades"))
    }

    /// `OnChanUpgradeOpen` (upgradable modules).
    fn on_chan_upgrade_open(
        &self,
        _ctx: &mut Context<'_>,
        _port_id: &str,
        _channel_id: &str,
        _order: Order,
        _connection_hops: &[String],
        _version: &str,
    ) {
    }
}

/// `porttypes.Router`: module name → application.
pub trait Router {
    /// `GetRoute`.
    fn get_route(&self, module: &str) -> Option<&dyn IbcModule>;
}

#[cfg(test)]
mod tests {
    use super::*;

    // The v8 sort pass replaces invalid Go bytes. The v10 encoder
    // retains the JSON escape, which produces a different commitment.
    #[test]
    fn error_acknowledgement_uses_the_selected_ibc_json_encoder() {
        let error = gostr::from_go_bytes(b"bad\xff");
        assert_eq!(
            Acknowledgement::error_string(&error).bytes,
            r#"{"error":"bad�"}"#.as_bytes()
        );
        assert_eq!(
            Acknowledgement::error_string_for(IbcGo::V10, &error).bytes,
            br#"{"error":"bad\ufffd"}"#
        );
        let error = sdk::SdkError::new("wasm", 17, "local log");
        assert_eq!(
            Acknowledgement::error_with_codespace(IbcGo::V10, &error).bytes,
            br#"{"error":"ABCI error: wasm/17: error handling packet: see events for details"}"#
        );
    }

    #[test]
    fn acks() {
        assert_eq!(
            Acknowledgement::result(&[1]).bytes,
            b"{\"result\":\"AQ==\"}"
        );
        let e = Acknowledgement::error(&sdk::SdkError::new("transfer", 5, "x"));
        assert_eq!(
            String::from_utf8(e.bytes).unwrap(),
            "{\"error\":\"ABCI code: 5: error handling packet: see events for details\"}"
        );
        assert_eq!(base64_std(b"ab"), "YWI=");
        assert_eq!(base64_std(b"abc"), "YWJj");
        assert_eq!(base64_std(b""), "");
    }
}
