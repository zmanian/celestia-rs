//! Check the go-string boundary and both classic acknowledgement checks.

use x_ibc::channel::{
    AckResponse, ack_marshalling_mismatch_for, decode_acknowledgement_go,
    marshal_acknowledgement_go,
};
use x_ibc::host::IbcGo;

// Both results report success, but their JSON commitments differ.
#[test]
fn nil_and_empty_results_keep_distinct_wire_encodings() -> Result<(), String> {
    for (wire, nil, success) in [
        (b"{}".as_slice(), false, false),
        (br#"{"result":null}"#, true, true),
        (br#"{"result":""}"#, false, true),
        (br#"{"result":"AAE="}"#, false, true),
        (br#"{"error":"\u003c\u0026\u003e"}"#, false, false),
    ] {
        let (ack, nil_result) = decode_acknowledgement_go(wire)?;
        assert_eq!(nil_result, nil);
        assert_eq!(ack.success(), success);
        assert_eq!(marshal_acknowledgement_go(&ack, nil_result), wire);
        for version in [IbcGo::V8, IbcGo::V10] {
            assert!(!ack_marshalling_mismatch_for(version, wire));
        }
    }
    assert_eq!(
        AckResponse::Result(Vec::new()).marshal(),
        r#"{"result":""}"#
    );
    Ok(())
}

// The channel must let the application handle opaque acknowledgements.
#[test]
fn channel_only_compares_decodable_json() {
    for version in [IbcGo::V8, IbcGo::V10] {
        assert!(ack_marshalling_mismatch_for(version, br#"{"error":"<&>"}"#));
        assert!(ack_marshalling_mismatch_for(
            version,
            br#"{ "result":"AQ=="}"#
        ));
        assert!(!ack_marshalling_mismatch_for(version, &[0xff, 0]));
    }
}
