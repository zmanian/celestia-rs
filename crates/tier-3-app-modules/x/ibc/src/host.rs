//! ICS-24 host paths and identifier validation (`core/24-host`).

use sdk::SdkError;

use ibc_types::host::Identifier;
pub use ibc_types::host::{
    DEFAULT_MAX_CHARACTER_LENGTH, DEFAULT_MAX_PORT_CHARACTER_LENGTH, IbcGo, KEY_CHANNEL_END_PREFIX,
    KEY_CHANNEL_PREFIX, KEY_CLIENT_STATE, KEY_CLIENT_STORE_PREFIX, KEY_CONNECTION_PREFIX,
    KEY_CONSENSUS_STATE_PREFIX, KEY_NEXT_SEQ_ACK_PREFIX, KEY_NEXT_SEQ_RECV_PREFIX,
    KEY_NEXT_SEQ_SEND_PREFIX, KEY_PACKET_ACK_PREFIX, KEY_PACKET_COMMITMENT_PREFIX,
    KEY_PACKET_RECEIPT_PREFIX, KEY_PORT_PREFIX, KEY_SEQUENCE_PREFIX, channel_capability_path,
    channel_key, client_connections_key, client_store_prefix, connection_key,
    full_client_state_key, full_consensus_state_key, height_string, next_sequence_ack_key,
    next_sequence_recv_key, next_sequence_send_key, packet_acknowledgement_key,
    packet_commitment_key, packet_receipt_key, port_path, recv_start_sequence_key,
};

/// `ErrInvalidID` (`host` codespace, code 2).
#[must_use]
pub fn err_invalid_id(log: &str) -> SdkError {
    SdkError::new("host", 2, format!("{log}: invalid identifier"))
}

/// `IsValidID`: `^[a-zA-Z0-9\.\_\+\-\#\[\]\<\>]+$`.
#[must_use]
pub fn is_valid_id(id: &str) -> bool {
    ibc_types::host::is_valid_id(&gostr::to_go_bytes(id))
}

/// The default keeper serves Celestia's modern binaries. The legacy
/// driver and callers passing an explicit host keep their own rules.
pub const DEFAULT_HOST: IbcGo = IbcGo::for_release(
    sdk::version::Release::executing(sdk::version::CURRENT_APP_VERSION)
        .modules()
        .ibc,
)
.expect("the current Celestia binary requires a modern IBC host");

fn validate_identifier(ibc: IbcGo, kind: Identifier, id: &str) -> Result<(), SdkError> {
    ibc.validate_identifier(kind, &gostr::to_go_bytes(id))
        .map_err(|e| err_invalid_id(&e.log(id)))
}

/// Host check with the executing ibc-go release's client ID minimum.
pub fn client_identifier_validator_for(ibc: IbcGo, id: &str) -> Result<(), SdkError> {
    validate_identifier(ibc, Identifier::Client, id)
}

/// ibc-go v8 `IsClientIDFormat` (`modules/core/02-client/types/keys.go`):
/// `^\w+([\w-]+\w)?-[0-9]{1,20}$`. Go's `\w` is `[0-9A-Za-z_]`. The
/// client type holds word characters and hyphens, and it starts and ends
/// with a word character. ibc-go v6, which app versions 1 to 3 use, has
/// another format.
#[must_use]
pub fn is_client_id_format(id: &str) -> bool {
    let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    id.rsplit_once('-').is_some_and(|(head, n)| {
        let head = head.as_bytes();
        !n.is_empty()
            && n.len() <= 20
            && n.bytes().all(|b| b.is_ascii_digit())
            && head.first().is_some_and(word)
            && head.last().is_some_and(word)
            && head.iter().all(|b| word(b) || *b == b'-')
    })
}

/// `ClientIdentifierValidator` (9–64 characters).
pub fn client_identifier_validator(id: &str) -> Result<(), SdkError> {
    client_identifier_validator_for(DEFAULT_HOST, id)
}

/// `ConnectionIdentifierValidator` (10–64 characters).
pub fn connection_identifier_validator(id: &str) -> Result<(), SdkError> {
    validate_identifier(DEFAULT_HOST, Identifier::Connection, id)
}

/// `ChannelIdentifierValidator` (8–64 characters).
pub fn channel_identifier_validator(id: &str) -> Result<(), SdkError> {
    validate_identifier(DEFAULT_HOST, Identifier::Channel, id)
}

/// `PortIdentifierValidator` (2–128 characters).
pub fn port_identifier_validator(id: &str) -> Result<(), SdkError> {
    validate_identifier(DEFAULT_HOST, Identifier::Port, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    // All supported modern drivers use this default. A release with
    // different rules must select a host explicitly at dispatch.
    #[test]
    fn shared_host_covers_the_modern_execution_drivers() {
        for version in 2..=12 {
            let modules = sdk::version::Release::executing(version).modules();
            assert_eq!(IbcGo::for_release(modules.ibc), Some(DEFAULT_HOST));
        }
        let legacy = sdk::version::Release::executing(1).modules();
        assert_eq!(IbcGo::for_release(legacy.ibc), None);
    }

    use celestia_proto::ibc::core::client::v1::Height;

    // The keys used in state proofs keep the ICS-24 path and height encoding.
    #[test]
    fn paths() {
        let h = Height {
            revision_number: 1,
            revision_height: 20,
        };
        assert_eq!(
            full_consensus_state_key("07-tendermint-0", &h),
            b"clients/07-tendermint-0/consensusStates/1-20"
        );
        assert_eq!(
            full_client_state_key("09-localhost"),
            b"clients/09-localhost/clientState"
        );
        assert_eq!(
            connection_key("connection-localhost"),
            b"connections/connection-localhost"
        );
        assert_eq!(
            channel_key("transfer", "channel-0"),
            b"channelEnds/ports/transfer/channels/channel-0"
        );
        assert_eq!(
            packet_receipt_key("transfer", "channel-0", 3),
            b"receipts/ports/transfer/channels/channel-0/sequences/3"
        );
        assert_eq!(
            next_sequence_send_key("transfer", "channel-0"),
            b"nextSequenceSend/ports/transfer/channels/channel-0"
        );
        assert_eq!(port_path("icahost"), "ports/icahost");
    }

    // The selected minimum applies to Go bytes and preserves the supplied identifier.
    #[test]
    fn validates_the_original_client_id_for_the_selected_host() {
        let id = "ab-1";
        assert!(client_identifier_validator_for(IbcGo::V10, id).is_ok());
        let error = client_identifier_validator(id).unwrap_err();
        assert_eq!(error.codespace, "host");
        assert_eq!(error.code, 2);
        assert_eq!(
            error.log,
            "identifier ab-1 has invalid length: 4, must be between 9-64 characters: invalid identifier"
        );
        let bad = "a.....!";
        let error = client_identifier_validator_for(IbcGo::V10, bad).unwrap_err();
        assert!(
            error
                .log
                .starts_with("identifier a.....! must contain only")
        );
        let invalid = gostr::from_go_bytes(b"ab\xff");
        let error = client_identifier_validator_for(IbcGo::V10, &invalid).unwrap_err();
        assert!(
            error
                .log
                .contains("invalid length: 3, must be between 4-64")
        );
    }

    // Port and channel checks retain the host error for blank and malformed names.
    #[test]
    fn identifiers() {
        assert!(port_identifier_validator("transfer").is_ok());
        assert!(port_identifier_validator("t").is_err());
        assert!(port_identifier_validator("a/b").is_err());
        assert!(port_identifier_validator("a b").is_err());
        assert!(channel_identifier_validator("channel-0").is_ok());
        assert_eq!(port_identifier_validator(" ").unwrap_err().code, 2);
    }
}
