//! Pin the feegrant adapter's protobuf changes and SDK errors.

use celestia_proto::cosmos::{
    base::v1beta1::Coin,
    feegrant::v1beta1::{BasicAllowance, PeriodicAllowance},
};
use sdk::coins::Coins;
use sdk::time::{duration_from_nanos, from_nanos};
use sdk::{Context, ExecMode, Header, MultiStore};
use x_feegrant::Allowance;

fn coin(denom: &str, amount: &str) -> Coin {
    Coin {
        denom: denom.into(),
        amount: amount.into(),
    }
}

fn use_at(grant: &mut Allowance, time_ns: i128, fee: u64) -> (bool, sdk::Result<()>) {
    let mut store = MultiStore::new();
    let header = Header {
        time: from_nanos(time_ns),
        ..Header::default()
    };
    let mut ctx = Context::new(&mut store, header, ExecMode::Check);
    let payment = Coins(vec![sdk::coins::Coin::new("utia", fee)]);
    grant.accept(&mut ctx, &payment, &[])
}

// The last payment at the exact expiry time consumes the grant.
// The same payment a nanosecond later removes the grant with code 3.
#[test]
fn basic_grant_expiration_is_inclusive() {
    let mut grant = Allowance::Basic(BasicAllowance {
        spend_limit: vec![coin("utia", "1")],
        expiration: Some(from_nanos(100)),
    });
    let before = grant.clone();
    let (remove, result) = use_at(&mut grant, 99, 2);
    assert!(!remove);
    let err = result.unwrap_err();
    assert_eq!(err.code, 2);
    assert_eq!(err.log, "basic allowance: fee limit exceeded");
    assert_eq!(grant, before);

    let (remove, result) = use_at(&mut grant, 101, 1);
    assert!(remove);
    let err = result.unwrap_err();
    assert_eq!(err.code, 3);
    assert_eq!(err.log, "basic allowance: fee allowance expired");
    assert_eq!(grant, before);

    let (remove, result) = use_at(&mut grant, 100, 1);
    assert!(remove);
    result.unwrap();
}

// A limiting denomination switches the entire refill to the lifetime list.
// At exactly one period late the keeper still advances from the old deadline.
#[test]
fn periodic_reset_uses_the_whole_lifetime_list() {
    for (now, next) in [(100, 110), (110, 110), (111, 121)] {
        let mut grant = Allowance::Periodic(PeriodicAllowance {
            basic: Some(BasicAllowance {
                spend_limit: vec![coin("uatom", "1"), coin("utia", "1")],
                expiration: None,
            }),
            period_spend_limit: vec![coin("uatom", "2")],
            period_can_spend: Vec::new(),
            period: Some(duration_from_nanos(10)),
            period_reset: Some(from_nanos(100)),
        });
        let (remove, result) = use_at(&mut grant, now, 1);
        assert!(!remove);
        result.unwrap();
        let Allowance::Periodic(grant) = grant else {
            panic!("expected a periodic grant")
        };
        assert_eq!(grant.period_reset, Some(from_nanos(next)));
        assert_eq!(grant.period_can_spend, vec![coin("uatom", "1")]);
        assert_eq!(grant.basic.unwrap().spend_limit, vec![coin("uatom", "1")]);
    }
}

// Empty protobuf lists represent unrestricted basic limits. A period
// rejection still updates its receiver before the transaction rolls back.
#[test]
fn periodic_refusal_keeps_the_negative_difference() {
    let mut grant = Allowance::Periodic(PeriodicAllowance {
        basic: Some(BasicAllowance::default()),
        period_can_spend: vec![coin("utia", "1")],
        period_reset: Some(from_nanos(100)),
        ..PeriodicAllowance::default()
    });
    let (remove, result) = use_at(&mut grant, 99, 2);
    assert!(!remove);
    let err = result.unwrap_err();
    assert_eq!(err.code, 2);
    assert_eq!(err.log, "period limit: fee limit exceeded");
    let Allowance::Periodic(grant) = grant else {
        panic!("expected a periodic grant")
    };
    assert_eq!(grant.period_can_spend, vec![coin("utia", "-1")]);
}
