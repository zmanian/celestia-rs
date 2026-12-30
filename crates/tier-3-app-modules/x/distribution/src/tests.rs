//! Reward flow tests with the distribution staking hooks installed.
#![expect(
    deprecated,
    reason = "test code: sets the deprecated MsgCreateValidator.delegator_address"
)]

use std::sync::Arc;

use celestia_proto::Any;
use celestia_proto::celestia_core_proto::abci::{Validator as AbciValidator, VoteInfo};
use celestia_proto::cosmos::base::v1beta1::Coin as PbCoin;
use celestia_proto::cosmos::crypto::ed25519;
use celestia_proto::cosmos::distribution::v1beta1 as pb;
use celestia_proto::cosmos::staking::v1beta1 as spb;
use math::{Int, LegacyDec};
use sdk::coins::{Coin, Coins};
use sdk::{Context, ExecMode, Header, Kind, MultiStore};

use crate::store;

fn header(height: i64) -> Header {
    Header {
        chain_id: "test".into(),
        height,
        time: protobuf_wkt::Timestamp {
            seconds: 1_000_000 + height,
            nanos: 0,
        },
        ..Header::default()
    }
}

fn dec(s: &str) -> String {
    String::from_utf8(LegacyDec::from_str_go(s).unwrap().marshal()).unwrap()
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test code: keeps the allocate, withdraw and commission flow in one test"
)]
fn allocate_withdraw_rewards_and_commission() {
    // Allocations reach the delegator and validator through distinct withdrawals.
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let mut m = MultiStore::new();
    for s in [
        x_staking::STORE_KEY,
        crate::STORE_KEY,
        x_auth::STORE_KEY,
        x_bank::STORE_KEY,
    ] {
        m.mount(s, Kind::Iavl).unwrap();
    }
    let mut ctx = Context::new(&mut m, header(0), ExecMode::Finalize);
    crate::init_genesis(
        &mut ctx,
        &serde_json::json!({
            "params": {"community_tax": "0.02", "base_proposer_reward": "0", "bonus_proposer_reward": "0", "withdraw_addr_enabled": true},
            "fee_pool": {"community_pool": []}
        }),
    )
    .unwrap();
    x_staking::init_genesis(
        &mut ctx,
        &serde_json::json!({
            "params": {"unbonding_time": "1000s", "max_validators": 10, "max_entries": 7,
                       "historical_entries": 0, "bond_denom": "utia", "min_commission_rate": "0.05"},
            "last_total_power": "0"
        }),
    )
    .unwrap();
    let op = vec![1u8; 20];
    let acct = x_auth::new_account_with_address(&mut ctx, &op).unwrap();
    x_auth::set_account(&mut ctx, &acct).unwrap();
    x_bank::set_balance(&mut ctx, &op, &Coin::new("utia", 10_000_000)).unwrap();
    let pk = ed25519::PubKey { key: vec![7; 32] };
    x_staking::handle_create_validator(
        &mut ctx,
        &spb::MsgCreateValidator {
            description: Some(spb::Description {
                moniker: "v".into(),
                ..Default::default()
            }),
            commission: Some(spb::CommissionRates {
                rate: dec("0.1"),
                max_rate: dec("0.2"),
                max_change_rate: dec("0.01"),
            }),
            min_self_delegation: "1".into(),
            delegator_address: String::new(),
            validator_address: x_staking::addr::val_to_string(&op).unwrap(),
            pubkey: Some(Any::pack(&pk)),
            value: Some(PbCoin {
                denom: "utia".into(),
                amount: "5000000".into(),
            }),
        },
    )
    .unwrap();
    x_staking::apply_and_return_validator_set_updates(&mut ctx).unwrap();
    // Starting info as in the Go devnet: previous period 1, reference 2.
    assert_eq!(store::get_current(&mut ctx, &op).unwrap().period, 2);
    assert_eq!(
        store::get_historical(&mut ctx, &op, 1)
            .unwrap()
            .reference_count,
        2
    );

    // Block 2: 1_000_000utia of fees, one vote with all the power.
    let mut ctx = Context::new(ctx.multistore(), header(2), ExecMode::Finalize);
    let fc = x_auth::get_module_account(&mut ctx, x_auth::FEE_COLLECTOR)
        .unwrap()
        .unwrap();
    let fc = x_auth::Account::Module(fc).address().unwrap();
    x_bank::set_balance(&mut ctx, &fc, &Coin::new("utia", 1_000_000)).unwrap();
    let cons = hash::sha256(&pk.key)[..20].to_vec();
    ctx.vote_infos = vec![VoteInfo {
        validator: Some(AbciValidator {
            address: cons,
            power: 5,
        }),
        block_id_flag: 2,
    }];
    crate::begin_block(&mut ctx).unwrap();
    let d = |s: &str| LegacyDec::from_str_go(s).unwrap();
    assert_eq!(
        store::get_fee_pool(&mut ctx).unwrap().amount_of("utia"),
        d("20000")
    );
    assert_eq!(
        store::get_commission(&mut ctx, &op)
            .unwrap()
            .amount_of("utia"),
        d("98000")
    );
    assert_eq!(
        store::get_outstanding(&mut ctx, &op)
            .unwrap()
            .amount_of("utia"),
        d("980000")
    );
    assert_eq!(
        store::get_current(&mut ctx, &op)
            .unwrap()
            .rewards
            .amount_of("utia"),
        d("882000")
    );

    let resp = crate::handle_withdraw_delegator_reward(
        &mut ctx,
        &pb::MsgWithdrawDelegatorReward {
            delegator_address: x_auth::bech32(&op).unwrap(),
            validator_address: x_staking::addr::val_to_string(&op).unwrap(),
        },
    )
    .unwrap();
    assert_eq!(
        Coins::from_proto(&resp.amount).unwrap().to_string(),
        "882000utia"
    );
    assert_eq!(
        store::get_historical(&mut ctx, &op, 2)
            .unwrap()
            .cumulative_reward_ratio
            .to_string(),
        "0.176400000000000000utia"
    );
    let resp = crate::handle_withdraw_validator_commission(
        &mut ctx,
        &pb::MsgWithdrawValidatorCommission {
            validator_address: x_staking::addr::val_to_string(&op).unwrap(),
        },
    )
    .unwrap();
    assert_eq!(
        Coins::from_proto(&resp.amount).unwrap().to_string(),
        "98000utia"
    );
    assert!(store::get_outstanding(&mut ctx, &op).unwrap().is_empty());
    assert_eq!(
        x_bank::get_balance(&mut ctx, &op, "utia").unwrap().amount,
        Int::from_u64(5_000_000 + 882_000 + 98_000)
    );
    let e = crate::handle_withdraw_validator_commission(
        &mut ctx,
        &pb::MsgWithdrawValidatorCommission {
            validator_address: x_staking::addr::val_to_string(&op).unwrap(),
        },
    )
    .unwrap_err();
    assert_eq!((e.codespace, e.code), ("distribution", 7));
}

#[test]
fn slash_event_handler_runs_before_the_events_iteration_gas() {
    // Go's `IterateValidatorSlashEventsBetween` calls the handler while
    // the iterator stands on the event: the iterator's creation charges
    // the first event, each `Next` charges the event it moves past, so the
    // handler's own gas comes in between (an out-of-gas in the handler of
    // the first event comes before the second charge).
    let mut m = MultiStore::new();
    m.mount(crate::STORE_KEY, Kind::Iavl).unwrap();
    let mut ctx = Context::new(&mut m, header(1), ExecMode::Finalize);
    let val = [7u8; 20];
    let f = LegacyDec::from_str_go("0.1").unwrap();
    store::set_slash_event(&mut ctx, &val, 3, 1, &f).unwrap();
    store::set_slash_event(&mut ctx, &val, 4, 2, &f).unwrap();
    let start = ctx.gas.consumed();
    let mut seen = Vec::new();
    store::for_each_slash_event_between(&mut ctx, &val, 1, 10, |ctx, h, p, _| {
        seen.push((h, p, ctx.gas.consumed() - start));
        Ok(false)
    })
    .unwrap();
    // key 38 bytes, value 22 bytes: 3 * (38 + 22) + 30 per charge.
    assert_eq!(seen, vec![(3, 1, 210), (4, 2, 420)]);
    assert_eq!(ctx.gas.consumed() - start, 630);
}

// The legacy genesis driver initializes the parameter subspace before staking.
fn seed_legacy_staking(ctx: &mut Context<'_>) {
    for (key, value) in [
        ("UnbondingTime", r#""1000000000000""#),
        ("MaxValidators", "10"),
        ("MaxEntries", "7"),
        ("HistoricalEntries", "0"),
        ("BondDenom", r#""utia""#),
        ("MinCommissionRate", r#""0.05""#),
    ] {
        x_params::set_raw(ctx, "staking", key.as_bytes(), value.as_bytes().to_vec()).unwrap();
    }
}

/// A store with one bonded validator whose operator is `[1; 20]`.
fn store_with_validator() -> MultiStore {
    let mut m = MultiStore::new();
    for s in [
        x_staking::STORE_KEY,
        crate::STORE_KEY,
        x_auth::STORE_KEY,
        x_params::STORE_KEY,
        x_bank::STORE_KEY,
    ] {
        m.mount(s, Kind::Iavl).unwrap();
    }
    m.mount(x_params::TSTORE_KEY, Kind::Transient).unwrap();
    {
        let mut ctx = Context::new(&mut m, header(0), ExecMode::Finalize);
        if ctx.is_sdk_v046() {
            seed_legacy_staking(&mut ctx);
        }
        crate::init_genesis(
        &mut ctx,
        &serde_json::json!({
            "params": {"community_tax": "0.02", "base_proposer_reward": "0", "bonus_proposer_reward": "0", "withdraw_addr_enabled": true},
            "fee_pool": {"community_pool": []}
        }),
    )
    .unwrap();
        x_staking::init_genesis(
        &mut ctx,
        &serde_json::json!({
            "params": {"unbonding_time": "1000s", "max_validators": 10, "max_entries": 7,
                       "historical_entries": 0, "bond_denom": "utia", "min_commission_rate": "0.05"},
            "last_total_power": "0"
        }),
    )
    .unwrap();
        let op = vec![1u8; 20];
        let acct = x_auth::new_account_with_address(&mut ctx, &op).unwrap();
        x_auth::set_account(&mut ctx, &acct).unwrap();
        x_bank::set_balance(&mut ctx, &op, &Coin::new("utia", 10_000_000)).unwrap();
        let pk = ed25519::PubKey { key: vec![7; 32] };
        x_staking::handle_create_validator(
            &mut ctx,
            &spb::MsgCreateValidator {
                description: Some(spb::Description {
                    moniker: "v".into(),
                    ..Default::default()
                }),
                commission: Some(spb::CommissionRates {
                    rate: dec("0.1"),
                    max_rate: dec("0.2"),
                    max_change_rate: dec("0.01"),
                }),
                min_self_delegation: "1".into(),
                delegator_address: String::new(),
                validator_address: x_staking::addr::val_to_string(&op).unwrap(),
                pubkey: Some(Any::pack(&pk)),
                value: Some(PbCoin {
                    denom: "utia".into(),
                    amount: "5000000".into(),
                }),
            },
        )
        .unwrap();
    }
    m
}

/// The v0.46 staking keeper returns nil for missing records. The newer
/// keepers return staking errors. Starting with the v0.51.8 fork, a missing
/// delegation still permits a lookup of accrued user rewards.
#[test]
fn withdraw_without_delegation_follows_the_release() {
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let prev = sdk::version::app_version();
    for (version, legacy, namespace, code) in [
        (3, true, "distribution", 5),
        (3, false, "distribution", 5),
        (4, false, "staking", 19),
        (5, false, "staking", 19),
        (6, false, "distribution", 5),
        (12, false, "distribution", 5),
    ] {
        sdk::version::set_app_version(version);
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(version));
        let mut m = store_with_validator();
        let mut ctx = Context::new(&mut m, header(0), ExecMode::Finalize);
        let err = crate::keeper::withdraw_delegation_rewards_for(&mut ctx, &[2; 20], &[3; 20])
            .unwrap_err();
        let expected = if legacy {
            ("distribution", 6)
        } else {
            ("staking", 3)
        };
        assert_eq!((err.codespace, err.code), expected, "v{version}");
        let err = crate::keeper::withdraw_delegation_rewards_for(&mut ctx, &[2; 20], &[1; 20])
            .unwrap_err();
        assert_eq!((err.codespace, err.code), (namespace, code), "v{version}");
    }
    sdk::version::set_app_version(prev);
}

/// Go adds `CurrentRewards.Period + 1` in `uint64`, which wraps.
#[test]
fn increment_validator_period_wraps_like_go_uint64() {
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let mut m = store_with_validator();
    let mut ctx = Context::new(&mut m, header(1), ExecMode::Finalize);
    let op = vec![1u8; 20];
    store::set_historical(
        &mut ctx,
        &op,
        u64::MAX - 1,
        &store::HistoricalRewards {
            cumulative_reward_ratio: sdk::dec_coins::DecCoins::new(),
            reference_count: 1,
        },
    )
    .unwrap();
    store::set_current(
        &mut ctx,
        &op,
        &store::CurrentRewards {
            rewards: sdk::dec_coins::DecCoins::new(),
            period: u64::MAX,
        },
    )
    .unwrap();
    let v = x_staking::store::get_validator(&mut ctx, &op)
        .unwrap()
        .unwrap();
    let ended = crate::keeper::increment_validator_period(&mut ctx, &v).unwrap();
    assert_eq!(ended, u64::MAX);
    assert_eq!(store::get_current(&mut ctx, &op).unwrap().period, 0);
    assert_eq!(
        store::get_historical(&mut ctx, &op, u64::MAX)
            .unwrap()
            .reference_count,
        1
    );
}

#[test]
fn release_order_matches_the_executing_reward_keeper() {
    // Only the newer keeper retains the old reference when reward addition fails.
    use sdk::dec_coins::{DecCoin, DecCoins};
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let previous = sdk::version::app_version();
    for version in [11, 9] {
        sdk::version::set_app_version(version);
        let mut m = store_with_validator();
        let mut ctx = Context::new(&mut m, header(1), ExecMode::Finalize);
        let op = [1u8; 20];
        let mut validator = x_staking::store::get_validator(&mut ctx, &op)
            .unwrap()
            .unwrap();
        validator.tokens = Int::from_u64(1);
        // Both decimals are in range. Their sum crosses the SDK bound.
        let amount = LegacyDec::from_str_go(
            "57896044618658097711785492504343953926634992332820282019728792003956564819968",
        )
        .unwrap();
        let coins = DecCoins(vec![DecCoin::new("utia", amount)]);
        store::set_historical(
            &mut ctx,
            &op,
            8,
            &store::HistoricalRewards {
                cumulative_reward_ratio: coins.clone(),
                reference_count: 2,
            },
        )
        .unwrap();
        store::set_current(
            &mut ctx,
            &op,
            &store::CurrentRewards {
                rewards: coins,
                period: 9,
            },
        )
        .unwrap();
        let err =
            sdk::error::recover(|| crate::keeper::increment_validator_period(&mut ctx, &validator))
                .unwrap_err();
        let old = store::get_historical(&mut ctx, &op, 8).unwrap();
        assert_eq!(store::get_current(&mut ctx, &op).unwrap().period, 9);
        if version == 9 {
            assert!(err.is_panic());
            assert_eq!(old.reference_count, 1);
        } else {
            assert!(!err.is_panic());
            assert!(err.log.contains("reward ratio overflow"));
            assert_eq!(old.reference_count, 2);
        }
    }
    sdk::version::set_app_version(previous);
}

#[test]
fn historical_reference_limit_matches_celestia() {
    // Celestia checks the old count and so permits the third reference.
    let mut stores = store_with_validator();
    let ctx = &mut Context::new(&mut stores, header(1), ExecMode::Finalize);
    let op = [1; 20];
    let history = store::HistoricalRewards {
        cumulative_reward_ratio: sdk::dec_coins::DecCoins::new(),
        reference_count: 2,
    };
    store::set_historical(ctx, &op, 19, &history).unwrap();
    crate::keeper::increment_reference_count(ctx, &op, 19).unwrap();
    assert_eq!(
        store::get_historical(ctx, &op, 19).unwrap().reference_count,
        3
    );
    let err = crate::keeper::increment_reference_count(ctx, &op, 19).unwrap_err();
    assert!(err.is_panic());
    assert!(err.log.contains("reference count should never exceed 2"));
    for count in [2, 1, 0] {
        crate::keeper::decrement_reference_count(ctx, &op, 19).unwrap();
        assert_eq!(
            store::get_historical(ctx, &op, 19).unwrap().reference_count,
            count
        );
    }
    assert!(
        ctx.get(crate::STORE_KEY, &store::historical_key(&op, 19))
            .unwrap()
            .is_none()
    );
    let err = crate::keeper::decrement_reference_count(ctx, &op, 19).unwrap_err();
    assert!(err.is_panic());
    assert!(err.log.contains("cannot set negative reference count"));
}

// The staking hook pays old rewards immediately and accrues later ones.
#[test]
fn staking_hook_pays_legacy_and_accrues_modern_whole_coins() {
    use sdk::dec_coins::DecCoins;
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let prev = sdk::version::app_version();
    for (version, legacy) in [(3, true), (3, false), (4, false), (9, false), (12, false)] {
        sdk::version::set_app_version(version);
        let _scope = legacy.then(|| sdk::version::SdkV046Scope::enter(version));
        let mut m = store_with_validator();
        let mut ctx = Context::new(&mut m, header(2), ExecMode::Finalize);
        let op = [1u8; 20];
        let module = x_auth::get_module_account(&mut ctx, crate::MODULE_NAME)
            .unwrap()
            .unwrap();
        let account = x_auth::Account::Module(module).address().unwrap();
        let fees = Coin::new("utia", 11);
        x_bank::set_balance(&mut ctx, &account, &fees).unwrap();
        let tokens = DecCoins::from_coins(&Coins(vec![fees])).unwrap();
        let val = x_staking::store::get_validator(&mut ctx, &op)
            .unwrap()
            .unwrap();
        let del = x_staking::store::get_delegation(&mut ctx, &op, &op)
            .unwrap()
            .unwrap();
        crate::keeper::allocate_tokens_to_validator(&mut ctx, &val, &tokens).unwrap();
        let paid = crate::keeper::withdraw_delegation_rewards(&mut ctx, &val, &del, false).unwrap();
        let accrued = store::get_user_outstanding(&mut ctx, &op, &op).unwrap();
        let balance = x_bank::get_balance(&mut ctx, &op, "utia").unwrap().amount;
        if legacy {
            assert_eq!(paid.to_string(), "9utia");
            assert_eq!(balance, Int::from_u64(5_000_009));
            assert!(accrued.is_none());
        } else {
            assert_eq!(paid.to_string(), "0utia");
            assert_eq!(balance, Int::from_u64(5_000_000));
            assert_eq!(accrued.unwrap().to_string(), "9utia");
        }
        assert_eq!(
            store::get_fee_pool(&mut ctx).unwrap().amount_of("utia"),
            LegacyDec::from_str_go("0.9").unwrap()
        );
        assert_eq!(
            store::get_outstanding(&mut ctx, &op)
                .unwrap()
                .amount_of("utia"),
            LegacyDec::from_str_go("1.1").unwrap()
        );
    }
    sdk::version::set_app_version(prev);
}

/// The keeper settles fractional-only commission without asking for an
/// address. Whole coins reach the destination resolver after accounting.
#[test]
fn validator_commission_resolves_the_destination_only_after_accounting() {
    use sdk::dec_coins::{DecCoin, DecCoins};

    let mut m = store_with_validator();
    let mut ctx = Context::new(&mut m, header(1), ExecMode::Finalize);
    let op = [1u8; 20];
    let coins = |s| {
        DecCoins(vec![DecCoin::new(
            "utia",
            LegacyDec::from_str_go(s).unwrap(),
        )])
    };
    store::set_outstanding(&mut ctx, &op, &coins("8.5")).unwrap();
    store::set_commission(&mut ctx, &op, &coins("0.5")).unwrap();
    let paid = crate::keeper::withdraw_validator_commission_with(&mut ctx, &op, |_, _| {
        Err(sdk::error::go_panic("unexpected destination lookup"))
    })
    .unwrap();
    assert!(paid.is_empty());
    assert_eq!(store::get_commission(&mut ctx, &op).unwrap(), coins("0.5"));
    assert_eq!(store::get_outstanding(&mut ctx, &op).unwrap(), coins("8.5"));

    store::set_commission(&mut ctx, &op, &coins("3.25")).unwrap();
    let error = crate::keeper::withdraw_validator_commission_with(&mut ctx, &op, |ctx, val| {
        assert_eq!(val, op);
        assert_eq!(store::get_commission(ctx, val)?, coins("0.25"));
        assert_eq!(store::get_outstanding(ctx, val)?, coins("5.5"));
        Err(sdk::error::sdk::unauthorized("rejected destination"))
    })
    .unwrap_err();
    assert!(error.log.contains("rejected destination"));
}

// A zero-token period must balance community and outstanding rewards before updating history.
#[test]
fn empty_validator_routes_current_rewards_before_history() {
    use sdk::dec_coins::{DecCoin, DecCoins};

    let mut m = store_with_validator();
    let mut ctx = Context::new(&mut m, header(1), ExecMode::Finalize);
    let op = [1_u8; 20];
    let coins = |value| {
        DecCoins(vec![DecCoin::new(
            "utia",
            LegacyDec::from_str_go(value).unwrap(),
        )])
    };
    let mut validator = x_staking::store::get_validator(&mut ctx, &op)
        .unwrap()
        .unwrap();
    validator.tokens = Int::zero();
    store::set_fee_pool(&mut ctx, &coins("1.125")).unwrap();
    store::set_current(
        &mut ctx,
        &op,
        &store::CurrentRewards {
            rewards: coins("1.875"),
            period: 9,
        },
    )
    .unwrap();
    store::set_historical(
        &mut ctx,
        &op,
        8,
        &store::HistoricalRewards {
            cumulative_reward_ratio: coins("2.25"),
            reference_count: 2,
        },
    )
    .unwrap();

    // Both balances are calculated before the keeper writes the first.
    store::set_outstanding(&mut ctx, &op, &coins("1")).unwrap();
    let result = crate::keeper::increment_validator_period(&mut ctx, &validator);
    assert!(result.is_err_and(|err| err.log.contains("negative coin amount")));
    assert_eq!(store::get_fee_pool(&mut ctx).unwrap(), coins("1.125"));
    assert_eq!(
        store::get_historical(&mut ctx, &op, 8)
            .unwrap()
            .reference_count,
        2
    );

    store::set_outstanding(&mut ctx, &op, &coins("9.875")).unwrap();
    let ended = crate::keeper::increment_validator_period(&mut ctx, &validator).unwrap();
    assert_eq!(ended, 9);
    assert_eq!(store::get_fee_pool(&mut ctx).unwrap(), coins("3"));
    assert_eq!(store::get_outstanding(&mut ctx, &op).unwrap(), coins("8"));
    assert_eq!(
        store::get_historical(&mut ctx, &op, 8)
            .unwrap()
            .reference_count,
        1
    );
    assert_eq!(
        store::get_historical(&mut ctx, &op, 9)
            .unwrap()
            .cumulative_reward_ratio,
        coins("2.25")
    );
    let next = store::get_current(&mut ctx, &op).unwrap();
    assert_eq!(next.period, 10);
    assert_eq!(next.rewards, DecCoins::new());
}

// Only the later Celestia app defers these fees. Every height records its proposer.
#[test]
fn carried_fees_follow_the_celestia_upgrade_without_votes() {
    let previous = sdk::version::app_version();
    for (version, height, moved) in [(11, 1, false), (11, 2, true), (12, 2, false)] {
        sdk::version::set_app_version(version);
        let mut stores = MultiStore::new();
        for key in [x_auth::STORE_KEY, x_bank::STORE_KEY, crate::STORE_KEY] {
            stores.mount(key, Kind::Iavl).unwrap();
        }
        let mut block = header(height);
        block.proposer_address = vec![9; 20];
        let mut ctx = Context::new(&mut stores, block, ExecMode::Finalize);
        store::set_fee_pool(&mut ctx, &sdk::dec_coins::DecCoins::new()).unwrap();
        let collector = x_bank::module_account_addr(&mut ctx, x_auth::FEE_COLLECTOR).unwrap();
        x_bank::set_balance(&mut ctx, &collector, &Coin::new("utia", 7)).unwrap();
        crate::begin_block(&mut ctx).unwrap();
        let left = x_bank::get_all_balances(&mut ctx, &collector).unwrap();
        assert_eq!(left.is_empty(), moved);
        let pool = store::get_fee_pool(&mut ctx).unwrap();
        assert_eq!(
            pool.amount_of("utia"),
            LegacyDec::new(if moved { 7 } else { 0 })
        );
        assert_eq!(store::get_previous_proposer(&mut ctx).unwrap(), vec![9; 20]);
    }
    sdk::version::set_app_version(previous);
}

// Fees depend on voting power even when the validator missed this vote.
#[test]
fn absent_vote_still_receives_its_reward() {
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let previous = sdk::version::app_version();
    for version in [9, 11, 12] {
        sdk::version::set_app_version(version);
        let mut stores = store_with_validator();
        let mut ctx = Context::new(&mut stores, header(2), ExecMode::Finalize);
        let collector = x_bank::module_account_addr(&mut ctx, x_auth::FEE_COLLECTOR).unwrap();
        x_bank::set_balance(&mut ctx, &collector, &Coin::new("utia", 7)).unwrap();
        ctx.vote_infos = vec![VoteInfo {
            validator: Some(AbciValidator {
                address: hash::sha256(&[7; 32])[..20].to_vec(),
                power: 5,
            }),
            block_id_flag: 1,
        }];
        crate::begin_block(&mut ctx).unwrap();
        let earned = store::get_outstanding(&mut ctx, &[1; 20]).unwrap();
        assert_eq!(
            earned.amount_of("utia"),
            LegacyDec::from_str_go("6.86").unwrap()
        );
        let pool = store::get_fee_pool(&mut ctx).unwrap();
        assert_eq!(
            pool.amount_of("utia"),
            LegacyDec::from_str_go("0.14").unwrap()
        );
    }
    sdk::version::set_app_version(previous);
}

// An invalid commission stops before any write. Removing one validator preserves its neighbors.
#[test]
fn removal_keeps_other_validators_and_pays_fractional_dust_before_cleanup() {
    use sdk::dec_coins::{DecCoin, DecCoins};
    use x_staking::StakingHooks as _;

    let mut m = MultiStore::new();
    m.mount(crate::STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut m, header(1), ExecMode::Finalize);
    let op = [1_u8; 20];
    let other = [2_u8; 20];
    let coins = |value| {
        DecCoins(vec![DecCoin::new(
            "utia",
            LegacyDec::from_str_go(value).unwrap(),
        )])
    };
    let records = |val: &[u8]| {
        [
            store::historical_key(val, 1),
            store::historical_key(val, 2),
            store::slash_event_key(val, 3, 1),
            store::slash_event_key(val, 4, 2),
            store::current_key(val),
        ]
    };
    for key in records(&op).into_iter().chain(records(&other)) {
        ctx.set(crate::STORE_KEY, key, [1]).unwrap();
    }
    store::set_fee_pool(ctx, &coins("1.25")).unwrap();
    store::set_outstanding(ctx, &op, &coins("3.75")).unwrap();
    store::set_commission(ctx, &op, &coins("4")).unwrap();
    let error = crate::Hooks
        .after_validator_removed(ctx, &[], &op)
        .unwrap_err();
    assert!(error.to_string().contains("negative coin amount"));
    assert_eq!(store::get_fee_pool(ctx).unwrap(), coins("1.25"));
    assert_eq!(store::get_outstanding(ctx, &op).unwrap(), coins("3.75"));

    // No bank store is mounted. Fractional commission cannot trigger a send.
    store::set_commission(ctx, &op, &coins("0.25")).unwrap();
    crate::Hooks.after_validator_removed(ctx, &[], &op).unwrap();
    assert_eq!(store::get_fee_pool(ctx).unwrap(), coins("5"));
    for key in records(&op)
        .into_iter()
        .chain([store::commission_key(&op), store::outstanding_key(&op)])
    {
        assert!(ctx.get(crate::STORE_KEY, &key).unwrap().is_none());
    }
    for key in records(&other) {
        assert_eq!(ctx.get(crate::STORE_KEY, &key).unwrap(), Some(vec![1]));
    }
}

// Empty rewards and commission are stored values. Check presence directly
// because the public getters also return zero for absent records.
#[test]
fn initial_rewards_are_visible_before_the_first_delegation() {
    let mut m = MultiStore::new();
    m.mount(crate::STORE_KEY, Kind::Iavl).unwrap();
    let mut ctx = Context::new(&mut m, header(1), ExecMode::Finalize);
    let op = [5; 20];
    crate::keeper::initialize_validator(&mut ctx, &op).unwrap();
    let history = store::get_historical(&mut ctx, &op, 0).unwrap();
    assert_eq!(history.reference_count, 1);
    assert!(history.cumulative_reward_ratio.is_zero());
    let current = store::get_current(&mut ctx, &op).unwrap();
    assert_eq!(current.period, 1);
    assert!(current.rewards.is_zero());
    for key in [store::commission_key(&op), store::outstanding_key(&op)] {
        assert_eq!(ctx.get(crate::STORE_KEY, &key).unwrap(), Some(Vec::new()));
    }
}

/// Repeated infractions at the same height retain separate reward periods.
/// The event uses the period being closed, including its second reference.
#[test]
fn slashes_at_the_same_height_close_distinct_periods() {
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let op = [1; 20];
    let mut m = store_with_validator();
    let mut ctx = Context::new(&mut m, header(17), ExecMode::Finalize);
    let first = store::get_current(&mut ctx, &op).unwrap().period;
    let fraction = LegacyDec::from_str_go("0.125").unwrap();
    assert_eq!(first, 2);
    for period in [first, first + 1] {
        let start = ctx.gas.consumed();
        crate::keeper::update_validator_slash_fraction(&mut ctx, &op, &fraction).unwrap();
        assert_eq!(ctx.gas.consumed() - start, 21_552);
        let history = store::get_historical(&mut ctx, &op, period).unwrap();
        assert_eq!(history.reference_count, 2);
        let key = store::slash_event_key(&op, 17, period);
        let value = ctx.get(crate::STORE_KEY, &key).unwrap().unwrap();
        let event = pb::ValidatorSlashEvent {
            validator_period: period,
            fraction: dec("0.125"),
        };
        assert_eq!(value, prost::Message::encode_to_vec(&event));
    }
    assert_eq!(store::get_current(&mut ctx, &op).unwrap().period, first + 2);
    let invalid = LegacyDec::from_str_go("1.000000000000000001").unwrap();
    let start = ctx.gas.consumed();
    let err = crate::keeper::update_validator_slash_fraction(&mut ctx, &op, &invalid).unwrap_err();
    assert!(err.is_panic());
    assert_eq!(ctx.gas.consumed(), start);
}

/// Delegation rewards use a truncated initial stake. The historical
/// record retains one reference for the validator and one for the owner.
#[test]
fn starting_stake_keeps_the_truncated_share_conversion() {
    x_staking::set_hooks(Arc::new(crate::Hooks));
    let op = [1; 20];
    let mut m = store_with_validator();
    let mut ctx = Context::new(&mut m, header(23), ExecMode::Finalize);
    let mut validator = x_staking::store::get_validator(&mut ctx, &op)
        .unwrap()
        .unwrap();
    validator.tokens = Int::from_u64(2);
    validator.delegator_shares = LegacyDec::new(3);
    x_staking::store::set_validator(&mut ctx, &validator).unwrap();
    let mut delegation = x_staking::store::get_delegation(&mut ctx, &op, &op)
        .unwrap()
        .unwrap();
    delegation.shares = LegacyDec::one();
    x_staking::store::set_delegation(&mut ctx, &delegation).unwrap();
    let period = crate::keeper::increment_validator_period(&mut ctx, &validator).unwrap();
    let start = ctx.gas.consumed();
    crate::keeper::initialize_delegation(&mut ctx, &op, &op).unwrap();
    assert_eq!(ctx.gas.consumed() - start, 12_401);
    let saved = store::get_starting_info(&mut ctx, &op, &op).unwrap();
    assert_eq!(saved.height, 23);
    assert_eq!(saved.previous_period, period);
    assert_eq!(saved.stake.as_scaled().to_string(), "666666666666666666");
    let retained = store::get_historical(&mut ctx, &op, period).unwrap();
    assert_eq!(retained.reference_count, 2);
}
