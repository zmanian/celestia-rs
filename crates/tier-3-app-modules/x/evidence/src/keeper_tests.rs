//! Exercise the adapter with the application store and consensus context.

use celestia_proto::celestia_core_proto::abci;
use prost::Message;
use sdk::version::EvidenceVersion;
use sdk::{Context, ExecMode, Header, Kind, MultiStore};

use super::*;

fn stores() -> MultiStore {
    let mut ms = MultiStore::new();
    for name in [STORE_KEY, x_staking::STORE_KEY, x_slashing::STORE_KEY] {
        ms.mount(name, Kind::Iavl).expect("mount keeper store");
    }
    ms
}

// The two upstream modules return the staking lookup error. The Celestia
// replacement skips removed validators and the legacy driver checks keys first.
#[test]
fn missing_validator_uses_the_evidence_module_selected_by_the_application() {
    let mut ms = stores();
    let mut ctx = Context::new(&mut ms, Header::default(), ExecMode::Finalize);
    let message = abci::Misbehavior {
        r#type: 1,
        validator: Some(abci::Validator {
            address: vec![3; 20],
            power: 10,
        }),
        height: 10,
        ..Default::default()
    };
    ctx.misbehavior.push(message);
    for version in [
        EvidenceVersion::UpstreamV0_1_1,
        EvidenceVersion::UpstreamV0_2_0,
    ] {
        let error =
            begin_block_with_version(&mut ctx, version).expect_err("upstream validator lookup");
        assert_eq!(error.codespace, "staking");
        assert_eq!(error.code, 3);
    }
    begin_block_with_version(&mut ctx, EvidenceVersion::CelestiaV0_1_2).expect("removed validator");
    begin_block_with_version(&mut ctx, EvidenceVersion::EmbeddedV0_46).expect("missing legacy key");
    ctx.misbehavior[0].r#type = 0;
    begin_block_with_version(&mut ctx, EvidenceVersion::UpstreamV0_2_0)
        .expect("unrecognized evidence");
}

// Go encodes a non-nullable time for both the digest and the stored value.
#[test]
fn keeper_store_normalizes_the_required_timestamp_before_hashing() {
    let mut ms = stores();
    let mut ctx = Context::new(&mut ms, Header::default(), ExecMode::Finalize);
    let mut e = Equivocation {
        height: 10,
        power: 3,
        consensus_address: "operator".into(),
        time: None,
    };
    set_evidence(&mut ctx, &e).expect("store evidence");
    let k = key(&hash(&e));
    e.time = Some(sdk::time::go_zero());
    let raw = ctx
        .get(STORE_KEY, &k)
        .expect("evidence lookup")
        .expect("evidence");
    assert_eq!(raw, Any::pack(&e).encode_to_vec());
}
