//! The shared direct sign modes preserve the application's original bytes.

use celestia_proto::Any;
use celestia_proto::cosmos::tx::v1beta1::{AuthInfo, Fee, SignDoc, SignDocDirectAux, Tip};
use prost::Message as _;
use sdk::tx::Tx;
use sdk::version::SdkV046Scope;
use x_ante::signing::{SIGN_MODE_DIRECT, SIGN_MODE_DIRECT_AUX, SignerData, get_sign_bytes};

#[test]
#[expect(
    deprecated,
    reason = "test both generations of auxiliary signing with AuthInfo.tip"
)]
fn signing_uses_the_executing_sdk_and_preserves_go_strings() {
    // Compare against the generated protobufs. A present empty tip has
    // distinct wire bytes and only the original handler signs over it.
    let signer = SignerData {
        chain_id: gostr::from_go_bytes(b"chain-\xff").into_owned(),
        account_number: 128,
        sequence: 7,
        pub_key: Any {
            type_url: "/key".into(),
            value: vec![1, 2],
        },
        address: "signer".into(),
    };
    let tx = Tx {
        body_bytes: vec![0x12, 1, 0xfe],
        auth_info_bytes: vec![0x80, 0x01, 0x01],
        auth_info: AuthInfo {
            fee: Some(Fee {
                payer: "payer".into(),
                ..Fee::default()
            }),
            tip: Some(Tip::default()),
            ..AuthInfo::default()
        },
        ..Tx::default()
    };
    let sign = |mode| get_sign_bytes(mode, &signer, &tx).ok().and_then(Result::ok);
    let direct = SignDoc {
        body_bytes: tx.body_bytes.clone(),
        auth_info_bytes: tx.auth_info_bytes.clone(),
        chain_id: signer.chain_id.clone(),
        account_number: signer.account_number,
    };
    assert_eq!(sign(SIGN_MODE_DIRECT), Some(direct.encode_to_vec()));
    let mut auxiliary = SignDocDirectAux {
        body_bytes: tx.body_bytes.clone(),
        public_key: Some(signer.pub_key.clone()),
        chain_id: signer.chain_id.clone(),
        account_number: signer.account_number,
        sequence: signer.sequence,
        tip: None,
    };
    assert_eq!(sign(SIGN_MODE_DIRECT_AUX), Some(auxiliary.encode_to_vec()));
    let _legacy = SdkV046Scope::enter(3);
    auxiliary.tip.clone_from(&tx.auth_info.tip);
    assert_eq!(sign(SIGN_MODE_DIRECT_AUX), Some(auxiliary.encode_to_vec()));
    assert_eq!(sign(SIGN_MODE_DIRECT), Some(direct.encode_to_vec()));
}

/// Tx.GetSigners compares the original fee payer text only in the v0.46
/// driver. Both drivers preserve first signer order across messages.
#[test]
fn signers_apply_the_executing_payer_rule() -> sdk::Result<()> {
    use celestia_proto::cosmos::bank::v1beta1::MsgSend;
    use x_ante::txview::signers;

    let first = [2; 20];
    let second = [1; 20];
    let payer = x_auth::bech32(&first)?;
    let mut tx = Tx::default();
    for sender in [first, second, first] {
        let msg = MsgSend {
            from_address: x_auth::bech32(&sender)?,
            to_address: x_auth::bech32(&[3; 20])?,
            amount: vec![],
        };
        tx.body.messages.push(Any {
            type_url: "/cosmos.bank.v1beta1.MsgSend".into(),
            value: msg.encode_to_vec(),
        });
    }
    tx.auth_info.fee = Some(Fee {
        payer: payer.to_ascii_uppercase(),
        ..Fee::default()
    });
    assert_eq!(signers(&tx)?, [first, second]);
    {
        let _legacy = SdkV046Scope::enter(3);
        assert_eq!(signers(&tx)?, [first, second, first]);
        tx.auth_info.fee = Some(Fee {
            payer,
            ..Fee::default()
        });
        assert_eq!(signers(&tx)?, [first, second]);
    }
    let third = [3; 20];
    tx.auth_info.fee = Some(Fee {
        payer: x_auth::bech32(&third)?,
        ..Fee::default()
    });
    assert_eq!(signers(&tx)?, [first, second, third]);
    Ok(())
}

/// A missing fee amount outranks an earlier negative amount. Invalid
/// payer text outranks an empty signature list. Recheck skips this step.
#[test]
fn basic_validation_keeps_error_precedence() {
    use celestia_proto::cosmos::base::v1beta1::Coin;
    use sdk::error::sdk as errors;
    use sdk::{Context, ExecMode, Header, MultiStore};
    use x_ante::basic::{MAX_GAS_WANTED, validate_basic};

    let mut store = MultiStore::new();
    let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
    let mut tx = Tx::default();
    let mut fee = Fee {
        gas_limit: MAX_GAS_WANTED + 1,
        payer: "invalid".into(),
        amount: vec![
            Coin {
                denom: "uatom".into(),
                amount: "-1".into(),
            },
            Coin {
                denom: "uosmo".into(),
                amount: String::new(),
            },
        ],
        ..Fee::default()
    };
    tx.auth_info.fee = Some(fee.clone());
    let too_much = errors::invalid_request(format!(
        "invalid gas supplied; {} > {MAX_GAS_WANTED}",
        fee.gas_limit
    ));
    assert_eq!(validate_basic(&ctx, &tx), Err(too_much.into()));

    fee.gas_limit = MAX_GAS_WANTED;
    tx.auth_info.fee = Some(fee.clone());
    let nil = errors::insufficient_fee("invalid fee provided: null");
    assert_eq!(validate_basic(&ctx, &tx), Err(nil.into()));

    fee.amount.truncate(1);
    tx.auth_info.fee = Some(fee.clone());
    let negative = errors::insufficient_fee("invalid fee provided: -1uatom");
    assert_eq!(validate_basic(&ctx, &tx), Err(negative.into()));

    fee.amount.push(Coin {
        denom: "uosmo".into(),
        amount: "2".into(),
    });
    tx.auth_info.fee = Some(fee.clone());
    let coins = errors::insufficient_fee("invalid fee provided: -1uatom,2uosmo");
    assert_eq!(validate_basic(&ctx, &tx), Err(coins.into()));

    fee.amount.clear();
    tx.auth_info.fee = Some(fee.clone());
    assert!(matches!(
        validate_basic(&ctx, &tx),
        Err(x_ante::Fail::Err(err)) if err.code == 7
    ));
    fee.payer.clear();
    tx.auth_info.fee = Some(fee);
    assert_eq!(
        validate_basic(&ctx, &tx),
        Err(errors::no_signatures("").into())
    );
    ctx.mode = ExecMode::ReCheck;
    assert_eq!(validate_basic(&ctx, &tx), Ok(()));
}

/// The fee payer and the signer codec have different registered prefix
/// errors. Converting raw bytes and formatting an empty account also differ.
#[test]
fn address_entry_points_keep_distinct_errors() -> sdk::Result<()> {
    use sdk::address::prefixes;
    use x_ante::txview;

    let address = [8; 20];
    let operator = encoding::bech32::encode(prefixes().valoper, &address)
        .map_err(|e| x_ante::internal(e.to_string()))?;
    assert_eq!(
        txview::bech32_to_bytes(&operator, prefixes().valoper)?,
        address
    );
    assert!(matches!(
        txview::bech32_to_bytes(&operator, prefixes().acc),
        Err(e) if e.codespace == "sdk" && e.code == 35
    ));
    assert!(matches!(
        txview::acc_address_from_bech32(&operator),
        Err(e) if e.codespace == "undefined" && e.code == 1
    ));

    assert_eq!(txview::bytes_to_bech32(&[]), "");
    let empty = encoding::bech32::encode(prefixes().acc, &[])
        .map_err(|e| x_ante::internal(e.to_string()))?;
    assert!(!empty.is_empty());
    assert!(matches!(txview::acc_address_from_bech32(&empty), Err(e) if e.code == 9));
    let longest = [3; txview::MAX_ADDR_LEN];
    let text = txview::bytes_to_bech32(&longest);
    assert_eq!(txview::acc_address_from_bech32(&text)?, longest);
    let too_long = [3; txview::MAX_ADDR_LEN + 1];
    assert!(matches!(txview::verify_address_format(&too_long), Err(e) if e.code == 9));
    Ok(())
}
