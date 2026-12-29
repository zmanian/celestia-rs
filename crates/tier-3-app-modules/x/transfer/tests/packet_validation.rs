//! Keep transfer errors in the application codespaces for each classic host.
use cosmos_sdk_ibc::IbcGo;
use x_transfer::relay::PacketData;

fn packet() -> PacketData {
    PacketData {
        denom: "transfer/channel-2/factory/a/token/".into(),
        amount: "0x10".into(),
        sender: "s".into(),
        receiver: "r".into(),
        memo: String::new(),
    }
}

// Only v8 rejects a trailing slash in a nonempty base. A short port
// fails on both hosts, each with its own hop description.
#[test]
fn host_selects_transfer_denom_rules() {
    let mut data = packet();
    let error = data.validate_basic().unwrap_err();
    assert_eq!(error.codespace, "transfer");
    assert_eq!(error.code, 3);
    assert_eq!(data.validate_for(IbcGo::V10).unwrap().to_string(), "16");
    data.denom = "p/channel-2/uatom".into();
    for (host, context) in [
        (IbcGo::V8, "invalid port ID at position 0: "),
        (IbcGo::V10, "invalid trace: invalid hop source port ID p: "),
    ] {
        let error = data.validate_for(host).unwrap_err();
        assert_eq!(error.codespace, "host");
        assert_eq!(error.code, 2);
        assert!(error.log.starts_with(context), "{}", error.log);
        assert!(error.log.ends_with(": invalid identifier"));
    }
}

// A packet with several bad fields must return the first keeper error.
// Version 8 retains the numeric amount in the application log.
#[test]
fn amount_and_participants_precede_the_denom() {
    let mut data = packet();
    data.sender.clear();
    data.receiver.clear();
    data.amount = "-1".into();
    let error = data.validate_basic().unwrap_err();
    assert_eq!(error.codespace, "transfer");
    assert_eq!(error.code, 5);
    assert_eq!(
        error.log,
        "amount must be strictly positive: got -1: invalid token amount"
    );
    let error = data.validate_for(IbcGo::V10).unwrap_err();
    assert_eq!(
        error.log,
        "amount must be strictly positive: invalid token amount"
    );
    data.amount = "1".into();
    let error = data.validate_basic().unwrap_err();
    assert_eq!(error.codespace, "ibc");
    assert_eq!(error.code, 5);
    assert_eq!(error.log, "sender address cannot be blank: invalid address");
}

// Forwarding reads one jsonpb value. The v10 application consumes a document.
#[test]
fn incoming_json_uses_the_active_packet_codec() -> Result<(), String> {
    let raw = br#"{"sender":"one","sender":null}"#;
    assert_eq!(PacketData::decode(raw)?.sender, "");
    let data = PacketData::decode_for(IbcGo::V10, raw)?.ok_or("nil packet")?;
    assert_eq!(data.sender, "one");
    assert!(PacketData::decode_for(IbcGo::V10, b"null")?.is_none());
    assert_eq!(PacketData::decode(b"null")?, PacketData::default());
    let raw = br#"{"memo":1e400,"memo":"final"} trailing"#;
    assert_eq!(PacketData::decode(raw)?.memo, "final");
    assert!(PacketData::decode_for(IbcGo::V10, raw).is_err());
    Ok(())
}

// The adapter protects reserved runes and restores Go quoting for both codecs.
#[test]
fn decoded_packet_preserves_go_strings_and_quotes_unknown_keys() -> Result<(), String> {
    let raw = br#"{"memo":"\udbff\udfff\ud800"}"#;
    for host in [IbcGo::V8, IbcGo::V10] {
        let data = PacketData::decode_for(host, raw)?.ok_or("nil packet")?;
        assert_eq!(
            gostr::to_go_bytes(&data.memo).as_ref(),
            "\u{10ffff}\u{fffd}".as_bytes()
        );
    }
    let raw = br#"{"\u0007":"extra"}"#;
    assert_eq!(
        PacketData::decode(raw).err().ok_or("missing v8 error")?,
        r#"unknown field "\a" in types.FungibleTokenPacketData"#,
    );
    assert_eq!(
        PacketData::decode_for(IbcGo::V10, raw)
            .err()
            .ok_or("missing v10 error")?,
        r#"json: unknown field "\a""#,
    );
    Ok(())
}
