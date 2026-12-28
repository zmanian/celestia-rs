//! The stake grant checks the redelegation destination and charges in list order.

use celestia_proto::Any;
use celestia_proto::cosmos::base::v1beta1::Coin;
use celestia_proto::cosmos::staking::v1beta1::{
    MsgBeginRedelegate, StakeAuthorization,
    stake_authorization::{Policy, Validators},
};
use prost::{Message, Name};
use sdk::{Context, ExecMode, Header, MultiStore};
use x_authz::Authorization;

fn over_limit() -> sdk::Result<sdk::SdkError> {
    let coin = |n: &str| Coin {
        denom: "utia".into(),
        amount: n.into(),
    };
    let mut store = MultiStore::new();
    let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
    let msg = Any {
        type_url: MsgBeginRedelegate::type_url(),
        value: MsgBeginRedelegate {
            validator_src_address: "source".into(),
            validator_dst_address: "destination".into(),
            amount: Some(coin("8")),
            ..Default::default()
        }
        .encode_to_vec(),
    };
    let grant = Authorization::Stake(StakeAuthorization {
        max_tokens: Some(coin("7")),
        authorization_type: 3,
        policy: Some(Policy::AllowList(Validators {
            address: vec!["first".into(), "destination".into(), "last".into()],
        })),
    });
    let Err(err) = grant.accept(&mut ctx, &msg) else {
        return Err(sdk::error::internal("accepted a grant above the limit"));
    };
    assert_eq!(ctx.gas.consumed(), 20);
    assert_eq!(err.codespace, "undefined");
    assert_eq!(err.code, 1);
    Ok(err)
}

// SDK v0.46 omits the balance from Coin.SafeSub errors. The legacy
// block driver selects this behavior even when both releases are linked.
#[test]
fn staking_allowance_error_uses_the_executing_sdk() -> sdk::Result<()> {
    assert_eq!(over_limit()?.log, "negative coin amount: -1utia");
    let _scope = sdk::version::SdkV046Scope::enter(1);
    assert_eq!(over_limit()?.log, "negative coin amount");
    Ok(())
}
