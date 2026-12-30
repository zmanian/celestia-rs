//! Authorization expiration with the release selected by the block driver.

use celestia_proto::cosmos::authz::v1beta1::GrantQueueItem;
use prost::Message;
use protobuf_wkt::Timestamp;
use sdk::{Context, ExecMode, Header, Kind, MultiStore, Result};
use x_authz::{STORE_KEY, begin_block, grant_key, grant_queue_key};

fn remaining() -> Result<usize> {
    let mut store = MultiStore::new();
    store.mount(STORE_KEY, Kind::Iavl)?;
    let mut ctx = Context::new(&mut store, Header::default(), ExecMode::Finalize);
    ctx.header.time.seconds = 100;
    let expires = Timestamp {
        seconds: 99,
        nanos: 0,
    };
    let owner = [1; 20];
    let item = GrantQueueItem {
        msg_type_urls: vec!["/a".into(), "/b".into()],
    };
    for index in 1..=201_u8 {
        let target = [index; 20];
        ctx.set(
            STORE_KEY,
            grant_queue_key(&expires, &owner, &target),
            item.encode_to_vec(),
        )?;
        for url in &item.msg_type_urls {
            ctx.set(STORE_KEY, grant_key(&target, &owner, url), [1])?;
        }
    }
    begin_block(&mut ctx)?;
    let mut count = 0;
    for index in 1..=201_u8 {
        let target = [index; 20];
        let queued = ctx
            .get(STORE_KEY, &grant_queue_key(&expires, &owner, &target))?
            .is_some();
        for url in &item.msg_type_urls {
            let found = ctx
                .get(STORE_KEY, &grant_key(&target, &owner, url))?
                .is_some();
            assert_eq!(found, queued);
        }
        count += usize::from(queued);
    }
    Ok(count)
}

// The legacy SDK drains every row. The current Celestia limit counts
// rows even when the same two addresses authorize several messages.
#[test]
fn expiration_limit_follows_the_block_driver() -> Result<()> {
    assert_eq!(remaining()?, 1);
    let _scope = sdk::version::SdkV046Scope::enter(1);
    assert_eq!(remaining()?, 0);
    Ok(())
}
