//! Raw totals and recovery at the bank module boundary.
use super::*;
use sdk::{ExecMode, Header, Kind, MultiStore};

/// A stored zero would change the bank root after a complete burn.
#[test]
fn burning_the_last_coin_removes_the_raw_total() -> Result<()> {
    let mut ms = MultiStore::new();
    ms.mount(STORE_KEY, Kind::Iavl)?;
    ms.mount(x_auth::STORE_KEY, Kind::Iavl)?;
    let mut ctx = Context::new(&mut ms, Header::default(), ExecMode::Finalize);
    let amount = Coins(vec![Coin::new("utia", 7)]);
    mint_coins(&mut ctx, "transfer", &amount)?;
    assert_eq!(ctx.get(STORE_KEY, b"\x00utia")?, Some(b"7".to_vec()));
    burn_coins(&mut ctx, "transfer", &amount)?;
    assert_eq!(ctx.get(STORE_KEY, b"\x00utia")?, None);
    Ok(())
}

fn check_recovery(expected: &str) -> Result<()> {
    let mut ms = MultiStore::new();
    ms.mount(STORE_KEY, Kind::Iavl)?;
    ms.mount(x_auth::STORE_KEY, Kind::Iavl)?;
    let mut ctx = Context::new(&mut ms, Header::default(), ExecMode::Finalize);
    mint_coins(&mut ctx, "transfer", &Coins(vec![Coin::new("utia", 10)]))?;
    set_supply(&mut ctx, &Coin::new("utia", 7))?;
    let result = sdk::error::recover(|| {
        burn_coins(&mut ctx, "transfer", &Coins(vec![Coin::new("utia", 10)]))
    });
    let error = result.unwrap_err();
    assert!(error.is_panic());
    assert_eq!(error.log, expected);
    assert_eq!(ctx.get(STORE_KEY, b"\x00utia")?, Some(b"7".to_vec()));
    Ok(())
}

/// A failed subtraction leaves the supply key unchanged. Only modern
/// releases include the amount and denomination in the panic message.
#[test]
fn coin_subtraction_recovers_with_the_release_message() -> Result<()> {
    check_recovery("negative coin amount: -3utia")?;
    let _scope = sdk::version::SdkV046Scope::enter(1);
    check_recovery("negative coin amount")
}
