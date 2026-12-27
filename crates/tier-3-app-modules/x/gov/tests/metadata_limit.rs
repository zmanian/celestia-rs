//! Another chain's limit for metadata. It is set once per process, so this is
//! a test binary of its own.
#![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

use celestia_proto::Any;
use sdk::router::MsgRouter;
use sdk::store::{Kind, MultiStore};
use sdk::{Context, ExecMode, Header, Result};
use x_gov::keeper::{MAX_METADATA_LEN, set_max_metadata_len, submit_proposal};

struct NoMessages;

impl MsgRouter for NoMessages {
    fn has_handler(&self, _: &str) -> bool {
        false
    }

    fn validate_basic(&self, _: &Any) -> Result<()> {
        Ok(())
    }

    fn handle(&self, _: &mut Context<'_>, _: &Any) -> Result<Any> {
        unreachable!("there are no messages")
    }
}

/// The chain can override the proposal metadata limit once at startup.
#[test]
fn a_chain_can_set_its_limit_for_metadata() {
    set_max_metadata_len(300).unwrap();
    set_max_metadata_len(300).unwrap();
    assert_eq!(set_max_metadata_len(MAX_METADATA_LEN), Err(300));

    let mut stores = MultiStore::new();
    stores.mount(x_gov::STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut stores, Header::default(), ExecMode::Finalize);
    let mut is_too_long = |metadata: usize, summary: usize| {
        let (metadata, summary) = ("m".repeat(metadata), "s".repeat(summary));
        let result = submit_proposal(
            ctx,
            &NoMessages,
            &[],
            &metadata,
            "title",
            &summary,
            &[1; 20],
            false,
        );
        let too_long = [
            x_gov::errors::metadata_too_long(),
            x_gov::errors::summary_too_long(),
        ];
        // The limits come first; an empty store then has no parameters.
        result.is_err_and(|e| too_long.iter().any(|t| t.code == e.code))
    };
    assert!(!is_too_long(300, 12_000));
    assert!(is_too_long(301, 1));
    assert!(is_too_long(1, 12_001));
}
