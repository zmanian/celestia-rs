//! ICS-02 parses sequence numbers separately from the ICS-24 length check.

use x_ibc::host::{is_client_id_format, parse_client_identifier};

// The three ibc-go keepers accept localhost and leading zeroes. Only
// overflow of a well-formed decimal sequence returns undefined/1.
#[test]
fn keeper_client_ids_preserve_the_go_error_codes() {
    let localhost = "09-localhost";
    assert!(!is_client_id_format(localhost));
    assert_eq!(parse_client_identifier(localhost).unwrap(), (localhost, 0));
    assert_eq!(parse_client_identifier("a--b-01").unwrap(), ("a--b", 1));
    assert_eq!(
        parse_client_identifier("a-18446744073709551615").unwrap(),
        ("a", u64::MAX),
    );

    let overflow = "a-18446744073709551616";
    assert!(is_client_id_format(overflow));
    let err = parse_client_identifier(overflow).unwrap_err();
    assert_eq!(err.codespace, "undefined");
    assert_eq!(err.code, 1);
    assert_eq!(
        err.log,
        "failed to parse client identifier sequence: strconv.ParseUint: parsing \"18446744073709551616\": value out of range"
    );

    for id in ["a.b-1", "07-tendermint--1", "a-000000000000000000000"] {
        let err = parse_client_identifier(id).unwrap_err();
        assert_eq!(err.codespace, "host");
        assert_eq!(err.code, 2);
        assert!(err.log.ends_with(": invalid identifier"));
    }
}

// Celestia's v6 and v8 keepers use strconv.Itoa(int(revision)) on
// 64-bit hosts. The Gaia host uses FormatUint for the same suffix.
#[test]
fn header_revision_formatting_follows_the_host() {
    use x_ibc::client::{parse_chain_id, set_revision_number, set_revision_number_for};
    use x_ibc::host::IbcGo;
    let revision = parse_chain_id("test-18446744073709551615").unwrap();
    assert_eq!(revision, u64::MAX);
    assert_eq!(set_revision_number("test-9", revision), "test--1");
    let id = set_revision_number_for(IbcGo::V10, "test-9", revision);
    assert_eq!(id, "test-18446744073709551615");
}
