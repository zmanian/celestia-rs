//! SDK v0.53 mode checks run separately because the SDK choice is process-wide.
#![expect(clippy::unwrap_used, reason = "test fixtures")]

use celestia_proto::cosmos::crypto::multisig::v1beta1::MultiSignature;
use celestia_proto::cosmos::tx::v1beta1::{ModeInfo, mode_info};
use prost::Message as _;
use x_ante::{Fail, set_sdk_v053, txview::mode_info_to_sig_data};

fn multi(modes: Vec<ModeInfo>) -> ModeInfo {
    ModeInfo {
        sum: Some(mode_info::Sum::Multi(mode_info::Multi {
            bitarray: None,
            mode_infos: modes,
        })),
    }
}

fn signature(child: Vec<u8>) -> Vec<u8> {
    MultiSignature {
        signatures: vec![child],
    }
    .encode_to_vec()
}

/// SDK v0.53 rejects missing or extra signatures at each level of a multisig.
#[test]
fn checks_each_multisig_size_before_its_children() {
    set_sdk_v053(true).unwrap();
    let modes = multi(vec![multi(vec![ModeInfo::default()])]);
    let missing = signature(Vec::new());
    assert!(matches!(
        mode_info_to_sig_data(&modes, &missing),
        Err(Fail::Err(error)) if error.log == "expected 1 multisig signatures, got 0"
    ));
    let extra = signature(signature(vec![1]));
    assert!(matches!(
        mode_info_to_sig_data(&multi(vec![multi(Vec::new())]), &extra),
        Err(Fail::Err(error)) if error.log == "expected 0 multisig signatures, got 1"
    ));
    let single = ModeInfo {
        sum: Some(mode_info::Sum::Single(mode_info::Single { mode: 1 })),
    };
    assert!(mode_info_to_sig_data(&multi(vec![multi(vec![single])]), &extra).is_ok());
}
