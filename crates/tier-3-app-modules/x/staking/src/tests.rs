//! Keeper flow tests (no hooks installed).
#![expect(
    deprecated,
    reason = "test code: sets the deprecated MsgCreateValidator.delegator_address"
)]

use celestia_proto::Any;
use celestia_proto::cosmos::base::v1beta1::Coin as PbCoin;
use celestia_proto::cosmos::crypto::ed25519;
use celestia_proto::cosmos::staking::v1beta1 as pb;
use math::{Int, LegacyDec};
use sdk::coins::Coin;
use sdk::{Context, ExecMode, Header, Kind, MultiStore};

use crate::types::{BondStatus, dec_str};
use crate::{BONDED_POOL, NOT_BONDED_POOL, store};

fn ms() -> MultiStore {
    let mut m = MultiStore::new();
    for s in [crate::STORE_KEY, x_auth::STORE_KEY, x_bank::STORE_KEY] {
        m.mount(s, Kind::Iavl).unwrap();
    }
    m
}

fn header(height: i64, secs: i64) -> Header {
    Header {
        chain_id: "test".into(),
        height,
        time: protobuf_wkt::Timestamp {
            seconds: secs,
            nanos: 0,
        },
        ..Header::default()
    }
}

fn acc(n: u8) -> Vec<u8> {
    vec![n; 20]
}

fn fund(ctx: &mut Context<'_>, a: &[u8], amt: u64) {
    let acct = x_auth::new_account_with_address(ctx, a).unwrap();
    x_auth::set_account(ctx, &acct).unwrap();
    x_bank::set_balance(ctx, a, &Coin::new("utia", amt)).unwrap();
}

fn setup(ctx: &mut Context<'_>) {
    let genesis = serde_json::json!({
        "params": {
            "unbonding_time": "1000s",
            "max_validators": 2,
            "max_entries": 7,
            "historical_entries": 3,
            "bond_denom": "utia",
            "min_commission_rate": "0.050000000000000000"
        },
        "last_total_power": "0",
        "exported": false
    });
    crate::init_genesis(ctx, &genesis).unwrap();
}

fn pubkey(n: u8) -> Any {
    Any::pack(&ed25519::PubKey { key: vec![n; 32] })
}

fn create(ctx: &mut Context<'_>, n: u8, amt: u64) -> pb::MsgCreateValidator {
    let msg = create_msg(n, amt);
    crate::handle_create_validator(ctx, &msg).unwrap();
    msg
}

fn create_msg(n: u8, amt: u64) -> pb::MsgCreateValidator {
    pb::MsgCreateValidator {
        description: Some(pb::Description {
            moniker: format!("v{n}"),
            ..Default::default()
        }),
        commission: Some(pb::CommissionRates {
            rate: dec_str(&LegacyDec::from_str_go("0.1").unwrap()),
            max_rate: dec_str(&LegacyDec::from_str_go("0.2").unwrap()),
            max_change_rate: dec_str(&LegacyDec::from_str_go("0.01").unwrap()),
        }),
        min_self_delegation: "1".into(),
        delegator_address: String::new(),
        validator_address: crate::addr::val_to_string(&acc(n)).unwrap(),
        pubkey: Some(pubkey(n)),
        value: Some(PbCoin {
            denom: "utia".into(),
            amount: amt.to_string(),
        }),
    }
}

fn coin(amt: u64) -> Option<PbCoin> {
    Some(PbCoin {
        denom: "utia".into(),
        amount: amt.to_string(),
    })
}

fn pool(ctx: &mut Context<'_>, name: &str) -> Int {
    x_bank::get_balance(ctx, &x_auth::module_address(name), "utia")
        .unwrap()
        .amount
}

#[test]
fn create_bond_delegate_undelegate_and_mature() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    fund(&mut ctx, &acc(9), 10_000_000);
    create(&mut ctx, 1, 5_000_000);
    assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from_u64(5_000_000));

    let updates = crate::end_block(&mut ctx).unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].power, 5);
    assert_eq!(pool(&mut ctx, BONDED_POOL), Int::from_u64(5_000_000));
    assert_eq!(
        store::get_last_total_power(&mut ctx).unwrap(),
        Int::from_u64(5)
    );

    let val = crate::addr::val_to_string(&acc(1)).unwrap();
    let del = x_auth::bech32(&acc(9)).unwrap();
    crate::handle_delegate(
        &mut ctx,
        &pb::MsgDelegate {
            delegator_address: del.clone(),
            validator_address: val.clone(),
            amount: coin(3_000_000),
        },
    )
    .unwrap();
    assert_eq!(pool(&mut ctx, BONDED_POOL), Int::from_u64(8_000_000));
    let updates = crate::end_block(&mut ctx).unwrap();
    assert_eq!(updates[0].power, 8);

    // Undelegate 1_000_000 at height 2; matures 1000s later.
    let mut ctx = Context::new(ctx.multistore(), header(2, 1_000_010), ExecMode::Finalize);
    let resp = crate::handle_undelegate(
        &mut ctx,
        &pb::MsgUndelegate {
            delegator_address: del.clone(),
            validator_address: val.clone(),
            amount: coin(1_000_000),
        },
    )
    .unwrap();
    assert_eq!(resp.completion_time.unwrap().seconds, 1_001_010);
    assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from_u64(1_000_000));
    let ubd = store::get_ubd(&mut ctx, &acc(9), &acc(1)).unwrap().unwrap();
    assert_eq!(ubd.entries[0].unbonding_id, 1);

    // Cancel half of it.
    crate::handle_cancel_unbonding_delegation(
        &mut ctx,
        &pb::MsgCancelUnbondingDelegation {
            delegator_address: del.clone(),
            validator_address: val.clone(),
            amount: coin(400_000),
            creation_height: 2,
        },
    )
    .unwrap();
    let ubd = store::get_ubd(&mut ctx, &acc(9), &acc(1)).unwrap().unwrap();
    assert_eq!(ubd.entries[0].balance, Int::from_u64(600_000));
    assert_eq!(pool(&mut ctx, BONDED_POOL), Int::from_u64(7_400_000));

    // Not mature yet.
    crate::end_block(&mut ctx).unwrap();
    assert!(
        store::get_ubd(&mut ctx, &acc(9), &acc(1))
            .unwrap()
            .is_some()
    );
    let mut ctx = Context::new(ctx.multistore(), header(3, 1_001_010), ExecMode::Finalize);
    crate::end_block(&mut ctx).unwrap();
    assert!(
        store::get_ubd(&mut ctx, &acc(9), &acc(1))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        x_bank::get_balance(&mut ctx, &acc(9), "utia")
            .unwrap()
            .amount,
        Int::from_u64(7_600_000)
    );
    let ev = ctx.events.events().last().unwrap();
    assert_eq!(ev.r#type, "complete_unbonding");
    assert_eq!(ev.attributes[0].value, "600000utia");
}

#[test]
fn msg_validation_errors() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    let mut msg = create(&mut ctx, 1, 1_000_000);
    // Same operator again.
    let e = crate::handle_create_validator(&mut ctx, &msg).unwrap_err();
    assert_eq!((e.codespace, e.code), ("staking", 4));
    // Commission above the celestia maximum (60%).
    fund(&mut ctx, &acc(2), 10_000_000);
    msg.validator_address = crate::addr::val_to_string(&acc(2)).unwrap();
    msg.pubkey = Some(pubkey(2));
    msg.commission = Some(pb::CommissionRates {
        rate: dec_str(&LegacyDec::from_str_go("0.7").unwrap()),
        max_rate: dec_str(&LegacyDec::from_str_go("0.8").unwrap()),
        max_change_rate: dec_str(&LegacyDec::from_str_go("0.01").unwrap()),
    });
    let e = crate::handle_create_validator(&mut ctx, &msg).unwrap_err();
    assert_eq!((e.codespace, e.code), ("staking", 11));
    // Below the minimum commission rate.
    msg.commission = Some(pb::CommissionRates {
        rate: dec_str(&LegacyDec::from_str_go("0.01").unwrap()),
        max_rate: dec_str(&LegacyDec::from_str_go("0.2").unwrap()),
        max_change_rate: dec_str(&LegacyDec::from_str_go("0.01").unwrap()),
    });
    let e = crate::handle_create_validator(&mut ctx, &msg).unwrap_err();
    assert_eq!((e.codespace, e.code), ("staking", 40));
    // Self-redelegation.
    let v1 = crate::addr::val_to_string(&acc(1)).unwrap();
    let e = crate::handle_begin_redelegate(
        &mut ctx,
        &pb::MsgBeginRedelegate {
            delegator_address: x_auth::bech32(&acc(1)).unwrap(),
            validator_src_address: v1.clone(),
            validator_dst_address: v1,
            amount: coin(10),
        },
    )
    .unwrap_err();
    assert_eq!((e.codespace, e.code), ("staking", 29));
}

#[test]
fn slash_burns_and_changes_exchange_rate() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    x_bank::set_supply(&mut ctx, &Coin::new("utia", 10_000_000)).unwrap();
    create(&mut ctx, 1, 3_000_000);
    crate::end_block(&mut ctx).unwrap();
    let mut ctx = Context::new(ctx.multistore(), header(5, 1_000_050), ExecMode::Finalize);
    let v = store::validator(&mut ctx, &acc(1)).unwrap();
    let cons = v.cons_addr().unwrap();
    let burned = crate::slash(
        &mut ctx,
        &cons,
        5,
        3,
        &LegacyDec::from_str_go("0.01").unwrap(),
    )
    .unwrap();
    assert_eq!(burned, Int::from_u64(30_000));
    let supply = x_bank::get_supply(&mut ctx, "utia").unwrap();
    assert_eq!(supply.amount, Int::from_u64(9_970_000));
    let v = store::validator(&mut ctx, &acc(1)).unwrap();
    assert_eq!(v.tokens, Int::from_u64(2_970_000));
    assert_eq!(pool(&mut ctx, BONDED_POOL), Int::from_u64(2_970_000));
    // shares/tokens now != 1: 1_000_000 tokens buy 3e6/2.97e6 * 1e6 shares.
    let shares = v.shares_from_tokens(&Int::from_u64(1_000_000)).unwrap();
    assert_eq!(shares.to_string(), "1010101.010101010101010101");
    let t = v.tokens_from_shares_truncated(&shares).unwrap();
    assert_eq!(t.to_string(), "999999.999999999999999999");

    crate::jail(&mut ctx, &cons).unwrap();
    let updates = crate::end_block(&mut ctx).unwrap();
    assert_eq!(updates[0].power, 0);
    let v = store::validator(&mut ctx, &acc(1)).unwrap();
    assert_eq!(v.status, BondStatus::Unbonding);
    assert_eq!(v.unbonding_time.seconds, 1_001_050);
    assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from_u64(2_970_000));

    // The charge still uses the power at the infraction. A sub-token
    // amount leaves the pool alone, then a full slash is capped at the
    // remaining stake and comes from the not-bonded pool.
    let tiny = LegacyDec::from_str_go("0.0000001").unwrap();
    let burned = crate::slash(&mut ctx, &cons, 5, 3, &tiny).unwrap();
    assert!(burned.is_zero());
    assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from_u64(2_970_000));

    let burned = crate::slash(&mut ctx, &cons, 5, 3, &LegacyDec::one()).unwrap();
    assert_eq!(burned, Int::from_u64(2_970_000));
    let supply = x_bank::get_supply(&mut ctx, "utia").unwrap();
    assert_eq!(supply.amount, Int::from_u64(7_000_000));
    assert!(pool(&mut ctx, NOT_BONDED_POOL).is_zero());
    assert!(pool(&mut ctx, BONDED_POOL).is_zero());
    let v = store::validator(&mut ctx, &acc(1)).unwrap();
    assert!(v.tokens.is_zero());
}

#[test]
fn json_msg_to_wire_rewrites_decimals() {
    let mut v = serde_json::json!({
        "@type": "/cosmos.staking.v1beta1.MsgCreateValidator",
        "commission": {"rate": "0.100000000000000000", "max_rate": "0.2", "max_change_rate": "0.01"}
    });
    crate::msgs::json_msg_to_wire(&mut v).unwrap();
    assert_eq!(v["commission"]["rate"], "100000000000000000");
    assert_eq!(v["commission"]["max_change_rate"], "10000000000000000");
}

/// Redelegating away from an unbonded validator completes at once; Go's
/// `getBeginInfo` returns its zero `time.Time`, so the response's
/// `completion_time` is 0001-01-01T00:00:00Z (seconds -62135596800), not
/// the Unix epoch. Found on mainnet block 14,894,680 (the tx's `data`, and
/// so `LastResultsHash`, differed).
#[test]
fn redelegation_from_unbonded_validator_completes_at_go_zero_time() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    fund(&mut ctx, &acc(2), 10_000_000);
    fund(&mut ctx, &acc(9), 10_000_000);
    // No EndBlock: both validators stay unbonded.
    create(&mut ctx, 1, 5_000_000);
    create(&mut ctx, 2, 5_000_000);
    let src = crate::addr::val_to_string(&acc(1)).unwrap();
    let dst = crate::addr::val_to_string(&acc(2)).unwrap();
    let del = x_auth::bech32(&acc(9)).unwrap();
    crate::handle_delegate(
        &mut ctx,
        &pb::MsgDelegate {
            delegator_address: del.clone(),
            validator_address: src.clone(),
            amount: coin(1_000_000),
        },
    )
    .unwrap();
    assert_eq!(
        store::get_validator(&mut ctx, &acc(1))
            .unwrap()
            .unwrap()
            .status,
        BondStatus::Unbonded
    );
    let resp = crate::handle_begin_redelegate(
        &mut ctx,
        &pb::MsgBeginRedelegate {
            delegator_address: del,
            validator_src_address: src,
            validator_dst_address: dst,
            amount: coin(400_000),
        },
    )
    .unwrap();
    assert_eq!(resp.completion_time, Some(sdk::time::go_zero()));
    let ev = ctx.events.events().last().unwrap();
    assert_eq!(ev.r#type, "redelegate");
    assert_eq!(ev.attributes[3].value, "0001-01-01T00:00:00Z");
}

/// Redelegating the last shares away from an unbonded validator: `Unbond`
/// removes the validator, and Go's `getBeginInfo` then returns
/// `ErrNoValidatorFound` (its named `err`), failing the redelegation.
/// Rust succeeded (deliver-diff `staking-lifecycle` seed 5017, #74).
#[test]
fn redelegating_last_shares_of_unbonded_validator_fails() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    fund(&mut ctx, &acc(2), 10_000_000);
    // No EndBlock: both validators stay unbonded.
    create(&mut ctx, 1, 5_000_000);
    create(&mut ctx, 2, 5_000_000);
    let msg = |amount: u64| pb::MsgBeginRedelegate {
        delegator_address: x_auth::bech32(&acc(1)).unwrap(),
        validator_src_address: crate::addr::val_to_string(&acc(1)).unwrap(),
        validator_dst_address: crate::addr::val_to_string(&acc(2)).unwrap(),
        amount: coin(amount),
    };
    // Part of the self-delegation: the validator keeps shares.
    crate::handle_begin_redelegate(&mut ctx, &msg(1_000_000)).unwrap();
    // The rest: the validator is removed, then the lookup fails.
    let e = crate::handle_begin_redelegate(&mut ctx, &msg(4_000_000)).unwrap_err();
    assert_eq!((e.codespace, e.code), ("staking", 3));
    assert_eq!(e.log, "validator does not exist");
}

// An allowed rate reaches the missing validator. Out-of-range rates
// fail earlier, even if the requested operator does not exist.
#[test]
fn edit_validator_reads_the_executing_commission_limits_before_lookup() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    for (version, rate, error) in [
        (4, "0.25", ("staking", 3)),
        (4, "0.250000000000000001", ("sdk", 18)),
        (9, "0.250000000000000001", ("staking", 3)),
        (9, "0.60", ("staking", 3)),
        (9, "0.600000000000000001", ("sdk", 18)),
        (9, "0.049999999999999999", ("sdk", 18)),
    ] {
        ctx.consensus_params
            .version
            .get_or_insert_with(Default::default)
            .app = version;
        let msg = pb::MsgEditValidator {
            description: Some(pb::Description {
                moniker: "[do-not-modify]".into(),
                ..Default::default()
            }),
            validator_address: crate::addr::val_to_string(&acc(1)).unwrap(),
            commission_rate: dec_str(&LegacyDec::from_str_go(rate).unwrap()),
            ..Default::default()
        };
        let err = crate::handle_edit_validator(&mut ctx, &msg).unwrap_err();
        assert_eq!((err.codespace, err.code), error, "v{version} {rate}");
    }
}

#[test]
fn edit_validator_checks_min_self_before_nil_rate() {
    // Go: a non-positive `min_self_delegation` fails before the nil
    // `commission_rate` is dereferenced; a nil `min_self_delegation`
    // panics.
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    let msg = pb::MsgEditValidator {
        description: Some(pb::Description {
            moniker: "m".into(),
            ..Default::default()
        }),
        validator_address: crate::addr::val_to_string(&acc(1)).unwrap(),
        commission_rate: String::new(),
        min_self_delegation: "-0".into(),
    };
    // description {moniker "m"}, commission_rate "", min_self_delegation "-0".
    let raw = [
        0x0a, 0x03, 0x0a, 0x01, b'm', 0x1a, 0x00, 0x22, 0x02, b'-', b'0',
    ];
    let e = crate::handle_edit_validator_wire(&mut ctx, &msg, &raw).unwrap_err();
    assert_eq!((e.codespace, e.code), ("sdk", 18));
    let raw = [0x0a, 0x03, 0x0a, 0x01, b'm', 0x1a, 0x00, 0x22, 0x00];
    let msg = pb::MsgEditValidator {
        min_self_delegation: String::new(),
        ..msg
    };
    let e = crate::handle_edit_validator_wire(&mut ctx, &msg, &raw).unwrap_err();
    assert!(e.is_panic());
}

#[test]
fn reads_of_an_unchanged_validator_decode_its_record_once() {
    use crate::memo::{Count, decodes};
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    // Index 77 is used by no other test here, so the memo has not seen
    // these record bytes or this address yet.
    fund(&mut ctx, &acc(77), 10_000_000);
    create(&mut ctx, 77, 5_000_000);
    let op = acc(77);
    let first = store::validator(&mut ctx, &op).unwrap();

    let (v0, o0) = (decodes(Count::Validator), decodes(Count::Operator));
    for _ in 0..3 {
        let v = store::validator(&mut ctx, &op).unwrap();
        assert_eq!(v, first);
        assert_eq!(v.operator().unwrap(), op);
    }
    assert_eq!(
        decodes(Count::Validator),
        v0,
        "unchanged record decoded again"
    );
    assert_eq!(decodes(Count::Operator), o0, "same address decoded again");

    // New bytes are decoded once, and reads see the new record.
    let mut changed = first.clone();
    changed.tokens = Int::from_u64(6_000_000);
    store::set_validator(&mut ctx, &changed).unwrap();
    let v1 = decodes(Count::Validator);
    for _ in 0..3 {
        assert_eq!(store::validator(&mut ctx, &op).unwrap(), changed);
    }
    assert_eq!(decodes(Count::Validator), v1 + 1);

    // The old bytes, written back, still decode to the old record.
    store::set_validator(&mut ctx, &first).unwrap();
    assert_eq!(store::validator(&mut ctx, &op).unwrap(), first);
}

/// cosmos-sdk v0.52.12 `CreateValidator` unpacks any registered public key
/// (secp256r1 and `LegacyAminoPubKey` too), looks its consensus address up,
/// checks the denom and description, and only then rejects a key type the
/// consensus params do not allow (staking code 6).
#[test]
fn registered_but_unsupported_pubkey_types_fail_like_go() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    ctx.consensus_params.validator = Some(
        celestia_proto::celestia_core_proto::tendermint::types::ValidatorParams {
            pub_key_types: vec!["ed25519".into()],
        },
    );
    crate::set_other_pubkey_info(|any| {
        assert_eq!(any.type_url, "/cosmos.crypto.secp256r1.PubKey");
        Ok(("secp256r1", vec![7u8; 32]))
    });
    let r1 = Any {
        type_url: "/cosmos.crypto.secp256r1.PubKey".into(),
        value: vec![0x0a, 33, 2],
    };
    let mut msg = create_msg(1, 5_000_000);
    msg.pubkey = Some(r1);
    let err = crate::handle_create_validator(&mut ctx, &msg).unwrap_err();
    assert_eq!((err.codespace, err.code), ("staking", 6), "{}", err.log);
    // The denom is checked first.
    msg.value.as_mut().unwrap().denom = "foo".into();
    let err = crate::handle_create_validator(&mut ctx, &msg).unwrap_err();
    assert_eq!((err.codespace, err.code), ("sdk", 18), "{}", err.log);
}

// The legacy keeper appends both entries. A wrapped ID in the indexed
// keeper must still create indexes, merge balances and enqueue both calls.
#[test]
fn unbonding_entries_follow_the_executing_keeper() {
    use crate::{STORE_KEY, delegation::set_ubd_entry, keys};

    let del = acc(1);
    let val = acc(2);
    let time = header(40, 1_500).time;
    for legacy in [true, false] {
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(3));
        let mut m = ms();
        let mut ctx = Context::new(&mut m, header(40, 500), ExecMode::Finalize);
        ctx.set(
            STORE_KEY,
            keys::UNBONDING_ID.to_vec(),
            u64::MAX.to_be_bytes().to_vec(),
        )
        .unwrap();
        for amount in [7u64, 11] {
            let u = set_ubd_entry(&mut ctx, &del, &val, 40, time, &Int::from(amount)).unwrap();
            store::insert_ubd_queue(&mut ctx, &u, &time).unwrap();
        }
        let u = store::get_ubd(&mut ctx, &del, &val).unwrap().unwrap();
        let queue = store::get_ubd_queue_time_slice(&mut ctx, &time).unwrap();
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0], queue[1]);
        let counter = ctx.get(STORE_KEY, keys::UNBONDING_ID).unwrap().unwrap();
        let primary = ctx.get(STORE_KEY, &keys::unbonding_index(0)).unwrap();
        let kind = ctx.get(STORE_KEY, &keys::unbonding_type(0)).unwrap();
        if legacy {
            assert_eq!(counter, u64::MAX.to_be_bytes());
            assert_eq!(u.entries.len(), 2);
            assert_eq!(u.entries[0].balance, Int::from(7u64));
            assert_eq!(u.entries[1].balance, Int::from(11u64));
            assert_eq!(primary, None);
            assert_eq!(kind, None);
        } else {
            assert_eq!(counter, 1u64.to_be_bytes());
            assert_eq!(u.entries.len(), 1);
            assert_eq!(u.entries[0].balance, Int::from(18u64));
            assert_eq!(u.entries[0].initial_balance, Int::from(18u64));
            assert_eq!(u.entries[0].unbonding_id, 0);
            assert_eq!(primary, Some(keys::ubd(&del, &val)));
            assert_eq!(kind, Some(1u64.to_be_bytes().to_vec()));
            assert_eq!(ctx.get(STORE_KEY, &keys::unbonding_index(1)).unwrap(), None);
        }
    }
}

// Cancellation at the exact deadline preserves the hold and prior slash.
// One nanosecond later the balance check still precedes the time check.
#[test]
fn cancelling_an_unbonding_at_its_deadline_preserves_prior_slashes() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 100), ExecMode::Finalize);
    setup(&mut ctx);
    let owner = acc(1);
    fund(&mut ctx, &owner, 5_000_000);
    create(&mut ctx, 1, 5_000_000);
    crate::end_block(&mut ctx).unwrap();
    let mut ctx = Context::new(ctx.multistore(), header(2, 110), ExecMode::Finalize);
    let del = x_auth::bech32(&owner).unwrap();
    let val = crate::addr::val_to_string(&owner).unwrap();
    crate::handle_undelegate(
        &mut ctx,
        &pb::MsgUndelegate {
            delegator_address: del.clone(),
            validator_address: val.clone(),
            amount: coin(1_000_000),
        },
    )
    .unwrap();
    let mut record = store::get_ubd(&mut ctx, &owner, &owner).unwrap().unwrap();
    let entry = &mut record.entries[0];
    // Model three tokens lost to an earlier slash while the entry is on hold.
    entry.initial_balance = Int::from_u64(1_000_003);
    entry.unbonding_on_hold_ref_count = 1;
    let deadline = entry.completion_time;
    let id = entry.unbonding_id;
    store::set_ubd(&mut ctx, &record).unwrap();
    let cancel = |height, amount| pb::MsgCancelUnbondingDelegation {
        delegator_address: del.clone(),
        validator_address: val.clone(),
        creation_height: height,
        amount: coin(amount),
    };
    let mut ctx = Context::new(
        ctx.multistore(),
        header(3, deadline.seconds),
        ExecMode::Finalize,
    );
    let err = crate::handle_cancel_unbonding_delegation(&mut ctx, &cancel(1, 1)).unwrap_err();
    assert_eq!(err.codespace, "sdk");
    assert_eq!(err.code, 38);
    crate::handle_cancel_unbonding_delegation(&mut ctx, &cancel(2, 400_000)).unwrap();
    let current = store::get_ubd(&mut ctx, &owner, &owner).unwrap().unwrap();
    assert_eq!(current.entries.len(), 1);
    let entry = &current.entries[0];
    assert_eq!(entry.initial_balance, Int::from_u64(600_003));
    assert_eq!(entry.balance, Int::from_u64(600_000));
    assert_eq!(entry.unbonding_id, id);
    assert_eq!(entry.unbonding_on_hold_ref_count, 1);
    assert_eq!(entry.completion_time, deadline);
    assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from_u64(600_000));
    let mut late = header(4, deadline.seconds);
    late.time.nanos = 1;
    let mut ctx = Context::new(ctx.multistore(), late, ExecMode::Finalize);
    for (amount, expected) in [(600_001, "greater than"), (600_000, "already processed")] {
        let err =
            crate::handle_cancel_unbonding_delegation(&mut ctx, &cancel(2, amount)).unwrap_err();
        assert_eq!(err.codespace, "sdk");
        assert_eq!(err.code, 18);
        assert!(err.log.contains(expected));
    }
    assert_eq!(
        store::get_ubd(&mut ctx, &owner, &owner).unwrap().unwrap(),
        current
    );
    assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from_u64(600_000));
}

// The staking keeper stops at a gap when the retention window shrinks.
// Equal powers use the consensus keys even when operator order differs.
#[test]
fn history_prunes_until_a_gap_and_orders_equal_power_by_consensus_address() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    for n in [1, 2] {
        fund(&mut ctx, &acc(n), 10_000_000);
        create(&mut ctx, n, 5_000_000);
    }
    assert_eq!(crate::end_block(&mut ctx).unwrap().len(), 2);
    // Re-create a contiguous expired tail with a gap at height four.
    // The test genesis keeps three entries at the current height ten.
    for height in [3, 5, 6, 7, 8] {
        let key = store::historical_info_key(&ctx, height);
        ctx.set(
            crate::STORE_KEY,
            key,
            prost::Message::encode_to_vec(&pb::HistoricalInfo::default()),
        )
        .unwrap();
    }
    let mut ctx = Context::new(ctx.multistore(), header(10, 1_000_010), ExecMode::Finalize);
    crate::abci::track_historical_info(&mut ctx).unwrap();
    for height in [3, 8] {
        assert!(
            store::get_historical_info(&mut ctx, height)
                .unwrap()
                .is_some()
        );
    }
    for height in [4, 5, 6, 7] {
        assert!(
            store::get_historical_info(&mut ctx, height)
                .unwrap()
                .is_none()
        );
    }
    let info = store::get_historical_info(&mut ctx, 10).unwrap().unwrap();
    assert_eq!(info.header.unwrap().height, 10);
    assert_eq!(info.valset.len(), 2);
    let mut validators = store::get_last_validators(&mut ctx).unwrap();
    validators.sort_by_key(|v| v.cons_addr().unwrap());
    assert_eq!(
        info.valset[0].operator_address,
        validators[0].to_proto().operator_address
    );
    assert_eq!(
        info.valset[1].operator_address,
        validators[1].to_proto().operator_address
    );

    let mut params = store::get_params(&mut ctx).unwrap();
    params.historical_entries = 0;
    store::set_params(&mut ctx, &params).unwrap();
    crate::abci::track_historical_info(&mut ctx).unwrap();
    assert!(store::get_historical_info(&mut ctx, 10).unwrap().is_none());
}

// The operator may leave exactly the minimum in place. One more
// base unit triggers jail and the staking write must retain that flag.
#[test]
fn operator_unbond_checks_remaining_self_delegation() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    let owner = acc(1);
    fund(&mut ctx, &owner, 10_000_000);
    let mut create = create_msg(1, 5_000_000);
    create.min_self_delegation = "3000000".into();
    crate::handle_create_validator(&mut ctx, &create).unwrap();
    crate::end_block(&mut ctx).unwrap();

    let mut ctx = Context::new(ctx.multistore(), header(2, 1_000_010), ExecMode::Finalize);
    for (amount, left, jailed) in [(2_000_000, 3_000_000, false), (1, 2_999_999, true)] {
        let msg = pb::MsgUndelegate {
            delegator_address: x_auth::bech32(&owner).unwrap(),
            validator_address: create.validator_address.clone(),
            amount: coin(amount),
        };
        crate::handle_undelegate(&mut ctx, &msg).unwrap();
        let v = store::validator(&mut ctx, &owner).unwrap();
        assert_eq!(v.tokens, Int::from_u64(left));
        assert_eq!(v.jailed, jailed);
    }
}

// The legacy keeper deletes the whole time slice after its loop. A
// modern keeper only changes the queue while finishing an address.
#[test]
fn legacy_deletes_the_mature_batch_even_without_addresses() {
    for legacy in [false, true] {
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(3));
        let mut m = ms();
        let mut ctx = Context::new(&mut m, header(40, 500), ExecMode::Finalize);
        let time = ctx.header.time;
        let key = crate::keys::validator_queue(&time, 40);
        store::set_unbonding_validators_queue(&mut ctx, &time, 40, vec![]).unwrap();
        assert!(ctx.has(crate::STORE_KEY, &key).unwrap());
        crate::validator::unbond_all_mature_validators(&mut ctx).unwrap();
        assert_eq!(ctx.has(crate::STORE_KEY, &key).unwrap(), !legacy);
    }
}

// Completion stores the unbonded status with the old IDs. It deletes
// only the ID indexes, and an operator on hold stays in the time slice.
#[test]
fn completing_a_validator_keeps_held_peers_and_stored_ids() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(40, 500), ExecMode::Finalize);
    setup(&mut ctx);
    let time = ctx.header.time;
    for n in [1, 2] {
        fund(&mut ctx, &acc(n), 10_000_000);
        create(&mut ctx, n, 5_000_000);
        let mut v = store::must_get_validator(&mut ctx, &acc(n)).unwrap();
        v.status = BondStatus::Unbonding;
        v.unbonding_height = 40;
        v.unbonding_time = time;
        v.unbonding_on_hold_ref_count = i64::from(n == 1);
        let id = u64::from(n);
        v.unbonding_ids = vec![id];
        store::set_validator(&mut ctx, &v).unwrap();
        store::insert_unbonding_validator_queue(&mut ctx, &v).unwrap();
        ctx.set(
            crate::STORE_KEY,
            crate::keys::unbonding_index(id),
            crate::keys::validator(&acc(n)),
        )
        .unwrap();
    }
    crate::validator::unbond_all_mature_validators(&mut ctx).unwrap();
    let first = store::must_get_validator(&mut ctx, &acc(1)).unwrap();
    let second = store::must_get_validator(&mut ctx, &acc(2)).unwrap();
    assert_eq!(first.status, BondStatus::Unbonding);
    assert_eq!(second.status, BondStatus::Unbonded);
    assert_eq!(second.unbonding_ids, [2]);
    assert!(
        ctx.has(crate::STORE_KEY, &crate::keys::unbonding_index(1))
            .unwrap()
    );
    assert!(
        !ctx.has(crate::STORE_KEY, &crate::keys::unbonding_index(2))
            .unwrap()
    );
    let pending = store::get_unbonding_validators(&mut ctx, &time, 40).unwrap();
    assert_eq!(pending, vec![first.operator_address]);
}

// Only the indexed keeper honors a hold when a delegation matures.
#[test]
fn slash_at_maturity_uses_the_active_keepers_hold_rules() {
    use crate::delegation::set_ubd_entry;
    use crate::slash::slash_unbonding_delegation;

    for legacy in [true, false] {
        let mut m = ms();
        m.mount("params", Kind::Iavl).unwrap();
        let now = header(40, 500);
        let deadline = now.time;
        let mut ctx = Context::new(&mut m, now, ExecMode::Finalize);
        setup(&mut ctx);
        ctx.set(
            "params",
            b"staking/BondDenom".to_vec(),
            br#""utia""#.to_vec(),
        )
        .unwrap();
        let coins = Coin::new("utia", 7u64);
        let address = x_auth::module_address(NOT_BONDED_POOL);
        x_bank::set_balance(&mut ctx, &address, &coins).unwrap();
        x_bank::set_supply(&mut ctx, &coins).unwrap();
        let del = acc(1);
        let val = acc(2);
        let mut ubd = set_ubd_entry(&mut ctx, &del, &val, 30, deadline, &Int::from(7u64)).unwrap();
        // Carry the same input into both keepers. Only the indexed keeper
        // honors a hold. A prior slash reduced the remaining balance to 7.
        ubd.entries[0].initial_balance = Int::from(11u64);
        ubd.entries[0].unbonding_on_hold_ref_count = 1;
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(3));
        let total = slash_unbonding_delegation(&mut ctx, ubd, 30, &LegacyDec::one()).unwrap();
        let record = store::get_ubd(&mut ctx, &del, &val).unwrap().unwrap();
        let balance = if legacy { 7u64 } else { 0 };
        assert_eq!(total, Int::from(if legacy { 0u64 } else { 11 }));
        assert_eq!(record.entries[0].balance, Int::from(balance));
        assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from(balance));
    }
}

// The pending withdrawal pays part of the modern assessment. The share
// calculation still uses all twenty original destination shares.
#[test]
fn redelegation_slash_charges_the_correct_pools() {
    for legacy in [true, false] {
        let mut m = ms();
        m.mount("params", Kind::Iavl).unwrap();
        let mut ctx = Context::new(&mut m, header(1, 500), ExecMode::Finalize);
        setup(&mut ctx);
        ctx.set(
            "params",
            b"staking/BondDenom".to_vec(),
            br#""utia""#.to_vec(),
        )
        .unwrap();
        fund(&mut ctx, &acc(9), 20);
        for id in [1, 2] {
            fund(&mut ctx, &acc(id), 5_000_000);
            create(&mut ctx, id, 5_000_000);
        }
        x_bank::set_supply(&mut ctx, &Coin::new("utia", 10_000_020u64)).unwrap();
        crate::end_block(&mut ctx).unwrap();
        let del = x_auth::bech32(&acc(9)).unwrap();
        let src = crate::addr::val_to_string(&acc(1)).unwrap();
        let dst = crate::addr::val_to_string(&acc(2)).unwrap();
        crate::handle_delegate(
            &mut ctx,
            &pb::MsgDelegate {
                delegator_address: del.clone(),
                validator_address: src.clone(),
                amount: coin(20),
            },
        )
        .unwrap();
        crate::handle_begin_redelegate(
            &mut ctx,
            &pb::MsgBeginRedelegate {
                delegator_address: del.clone(),
                validator_src_address: src,
                validator_dst_address: dst.clone(),
                amount: coin(20),
            },
        )
        .unwrap();
        crate::handle_undelegate(
            &mut ctx,
            &pb::MsgUndelegate {
                delegator_address: del,
                validator_address: dst,
                amount: coin(4),
            },
        )
        .unwrap();
        let source = store::validator(&mut ctx, &acc(1)).unwrap();
        let red = store::get_red(&mut ctx, &acc(9), &acc(1), &acc(2))
            .unwrap()
            .unwrap();
        let factor = LegacyDec::from_str_go("0.5").unwrap();
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(3));
        let assessed =
            crate::slash::slash_redelegation(&mut ctx, &source, red, 1, &factor).unwrap();
        assert_eq!(assessed, Int::from_u64(10));
        let pending = store::get_ubd(&mut ctx, &acc(9), &acc(2)).unwrap().unwrap();
        let remainder = Int::from_u64(if legacy { 4 } else { 0 });
        assert_eq!(pending.entries[0].balance, remainder);
        assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), remainder);
        assert_eq!(pool(&mut ctx, BONDED_POOL), Int::from_u64(10_000_006));
        let d = store::get_delegation(&mut ctx, &acc(9), &acc(2))
            .unwrap()
            .unwrap();
        assert_eq!(d.shares, LegacyDec::new(6));
    }
}

// A fully slashed entry still completes. Only indexed keepers delete
// the ID key, even if the counter wrapped to the default integer zero.
#[test]
fn completion_obeys_the_executing_keepers_index_layout() {
    use crate::{STORE_KEY, delegation, keys};
    for legacy in [true, false] {
        let mut m = ms();
        m.mount("params", Kind::Iavl).unwrap();
        let mut ctx = Context::new(&mut m, header(40, 500), ExecMode::Finalize);
        setup(&mut ctx);
        ctx.set(
            "params",
            b"staking/BondDenom".to_vec(),
            br#""utia""#.to_vec(),
        )
        .unwrap();
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(3));
        let del = acc(1);
        let val = acc(2);
        let now = ctx.header.time;
        let key = keys::unbonding_index(0);
        ctx.set(
            STORE_KEY,
            keys::UNBONDING_ID.to_vec(),
            u64::MAX.to_be_bytes().to_vec(),
        )
        .unwrap();
        let mut entry =
            delegation::set_ubd_entry(&mut ctx, &del, &val, 1, now, &Int::from(9u64)).unwrap();
        entry.entries[0].balance = Int::zero();
        store::set_ubd(&mut ctx, &entry).unwrap();
        if legacy {
            ctx.set(STORE_KEY, key.clone(), vec![42]).unwrap();
        }
        assert!(ctx.get(STORE_KEY, &key).unwrap().is_some());
        let paid = delegation::complete_unbonding(&mut ctx, &del, &val).unwrap();
        assert!(paid.is_empty());
        assert!(store::get_ubd(&mut ctx, &del, &val).unwrap().is_none());
        assert_eq!(
            ctx.get(STORE_KEY, &key).unwrap(),
            legacy.then_some(vec![42])
        );
    }
}

/// Celestia keepers compare the original power bytes, including unknown fields.
#[test]
fn last_power_compares_the_record_bytes() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    create(&mut ctx, 1, 5_000_000);
    crate::end_block(&mut ctx).unwrap();
    let key = crate::keys::last_validator_power(&acc(1));
    let store = crate::STORE_KEY;
    let mut previous = ctx.get(store, &key).unwrap().unwrap();
    assert_eq!(previous, [8, 5]);
    previous.extend([0x10, 1]);
    ctx.set(store, key.clone(), previous).unwrap();

    ctx.header.height += 1;
    let updates = crate::end_block(&mut ctx).unwrap();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].power, 5);
    assert_eq!(ctx.get(store, &key).unwrap(), Some(vec![8, 5]));

    ctx.header.height += 1;
    assert!(crate::end_block(&mut ctx).unwrap().is_empty());
}

// The pinned Go keepers select operator three before removing operator
// two. The pool transfer includes one more token than their power gap.
#[test]
fn validator_replacement_nets_complete_token_balances() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    for (n, amount) in [(1, 8_000_001), (2, 6_000_002)] {
        fund(&mut ctx, &acc(n), 10_000_000);
        create(&mut ctx, n, amount);
    }
    crate::end_block(&mut ctx).unwrap();
    assert_eq!(pool(&mut ctx, BONDED_POOL), Int::from_u64(14_000_003));

    ctx.header.height += 1;
    for (n, amount) in [(3, 7_000_003), (4, 1_000_004)] {
        fund(&mut ctx, &acc(n), 10_000_000);
        create(&mut ctx, n, amount);
    }
    let updates = crate::end_block(&mut ctx).unwrap();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].power, 7);
    assert_eq!(updates[1].power, 0);
    assert_eq!(
        store::get_last_total_power(&mut ctx).unwrap(),
        Int::from_u64(15)
    );
    assert_eq!(
        store::get_last_validator_power(&mut ctx, &acc(3)).unwrap(),
        7
    );
    let key = crate::keys::last_validator_power(&acc(2));
    assert!(ctx.get(crate::STORE_KEY, &key).unwrap().is_none());
    assert_eq!(pool(&mut ctx, BONDED_POOL), Int::from_u64(15_000_004));
    assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::from_u64(7_000_006));
    ctx.header.height += 1;
    assert!(crate::end_block(&mut ctx).unwrap().is_empty());
}

// v0.46 keeps distinct spellings. Later keepers compare the decoded
// operator bytes and delete the time and height key with its last address.
#[test]
fn queue_removal_matches_the_executing_sdk() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    create(&mut ctx, 1, 5_000_000);
    let val = store::must_get_validator(&mut ctx, &acc(1)).unwrap();
    let operator = val.operator_address.clone();
    let upper = operator.to_ascii_uppercase();
    let time = &val.unbonding_time;
    let height = val.unbonding_height;
    for legacy in [true, false] {
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(3));
        let batch = vec![upper.clone(), operator.clone(), operator.clone()];
        store::set_unbonding_validators_queue(&mut ctx, time, height, batch).unwrap();
        store::delete_validator_queue(&mut ctx, &val).unwrap();
        let left = store::get_unbonding_validators(&mut ctx, time, height).unwrap();
        let key = crate::keys::validator_queue(time, height);
        if legacy {
            assert_eq!(left.as_slice(), std::slice::from_ref(&upper));
            assert!(ctx.has(crate::STORE_KEY, &key).unwrap());
        } else {
            assert!(left.is_empty());
            assert!(!ctx.has(crate::STORE_KEY, &key).unwrap());
        }
    }
}

// An invalid maximum wins before an absent rate, and key, coin and description checks run earlier.
#[test]
fn create_validator_numbers_follow_sdk_order() {
    let error = |msg: &pb::MsgCreateValidator| {
        crate::msgs::check_create_fields(msg)
            .err()
            .expect("invalid creation fields")
    };
    let mut msg = create_msg(1, 10);
    msg.min_self_delegation.clear();
    msg.commission = Some(pb::CommissionRates {
        max_rate: "-1".into(),
        ..Default::default()
    });
    let err = error(&msg);
    assert_eq!(err.codespace, "staking");
    assert_eq!(err.code, 9);
    msg.commission.as_mut().unwrap().max_rate = "1".into();
    assert!(error(&msg).is_panic());
    msg.commission = None;
    assert_eq!(error(&msg).log, "empty commission: invalid request");
    msg.description = None;
    assert_eq!(error(&msg).log, "empty description: invalid request");
    msg.value = None;
    assert_eq!(
        error(&msg).log,
        "invalid delegation amount: invalid request"
    );
    msg.pubkey = None;
    let err = error(&msg);
    assert_eq!(err.codespace, "staking");
    assert_eq!(err.code, 39);
}

// At the cap the existing owner wins. Above it the error prints the declared maximum.
#[test]
fn create_validator_reports_the_declared_maximum_before_owner_lookup() {
    let mut m = ms();
    let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
    setup(&mut ctx);
    fund(&mut ctx, &acc(1), 10_000_000);
    let mut msg = create(&mut ctx, 1, 1_000_000);
    let rates = msg.commission.as_mut().unwrap();
    rates.rate = dec_str(&LegacyDec::from_str_go("0.600000000000000001").unwrap());
    rates.max_rate = dec_str(&LegacyDec::one());
    let err = crate::handle_create_validator(&mut ctx, &msg).unwrap_err();
    assert_eq!(err.codespace, "staking");
    assert_eq!(err.code, 11);
    assert_eq!(
        err.log,
        "cannot set validator commission rate to greater than maximum rate of \
         0.600000000000000000, proposed 1.000000000000000000: commission cannot be more than the max rate"
    );
    msg.commission.as_mut().unwrap().rate = dec_str(&LegacyDec::from_percent(60));
    let err = crate::handle_create_validator(&mut ctx, &msg).unwrap_err();
    assert_eq!(err.codespace, "staking");
    assert_eq!(err.code, 4);
}

// The original stake of a depleted entry still reduces the validator's
// charge. These are the 0.1 cases from the SDK historical charge traces.
#[test]
fn past_slash_deducts_withdrawn_and_redelegated_stake() {
    for (height, expected) in [(6, 0u64), (7, 50_001), (8, 50_001), (9, 100_000)] {
        let mut m = ms();
        let mut ctx = Context::new(&mut m, header(1, 1_000_000), ExecMode::Finalize);
        setup(&mut ctx);
        fund(&mut ctx, &acc(1), 10_000_000);
        x_bank::set_supply(&mut ctx, &Coin::new("utia", 10_000_000)).unwrap();
        let src = create(&mut ctx, 1, 1_500_000);
        crate::end_block(&mut ctx).unwrap();
        let mut ctx = Context::new(ctx.multistore(), header(42, 1_000_050), ExecMode::Finalize);
        let v = store::validator(&mut ctx, &acc(1)).unwrap();
        let cons = v.cons_addr().unwrap();
        let deadline = header(60, 1_000_100).time;
        let mut withdrawal = crate::delegation::set_ubd_entry(
            &mut ctx,
            &acc(3),
            &acc(1),
            6,
            deadline,
            &Int::from_u64(600_001),
        )
        .unwrap();
        withdrawal.entries[0].balance = Int::zero();
        store::set_ubd(&mut ctx, &withdrawal).unwrap();
        let moved = crate::types::Redelegation {
            delegator_address: x_auth::bech32(&acc(3)).unwrap(),
            validator_src_address: src.validator_address,
            validator_dst_address: crate::addr::val_to_string(&acc(2)).unwrap(),
            entries: vec![crate::types::RedEntry {
                creation_height: 8,
                completion_time: deadline,
                initial_balance: Int::from_u64(499_999),
                shares_dst: LegacyDec::from_str_go("10.5").unwrap(),
                unbonding_id: 2,
                unbonding_on_hold_ref_count: 0,
            }],
        };
        store::set_red(&mut ctx, &moved).unwrap();
        let factor = LegacyDec::from_str_go("0.1").unwrap();
        let burned = crate::slash(&mut ctx, &cons, height, 1, &factor).unwrap();
        assert_eq!(burned, Int::from_u64(expected));
        assert_eq!(
            pool(&mut ctx, BONDED_POOL),
            Int::from_u64(1_500_000 - expected)
        );
        assert_eq!(pool(&mut ctx, NOT_BONDED_POOL), Int::zero());
    }
}
