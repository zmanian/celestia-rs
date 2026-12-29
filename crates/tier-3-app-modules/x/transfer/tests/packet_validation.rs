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
