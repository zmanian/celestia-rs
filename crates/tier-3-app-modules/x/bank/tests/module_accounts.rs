//! Another chain's module accounts. They are set once per process, so this is
//! a test binary of its own.
#![allow(clippy::unwrap_used, reason = "tests fail by panicking")]

use sdk::store::{Kind, MultiStore};
use sdk::{Context, ExecMode, Header};
use x_auth::ModuleAccounts;

const ACCOUNTS: ModuleAccounts = ModuleAccounts {
    permissions: &[
        ("fee_collector", &[]),
        ("gov", &[x_auth::BURNER]),
        ("tokenfactory", &[x_auth::MINTER, x_auth::BURNER]),
    ],
    receivers: &["gov"],
    also_blocked: &["retired"],
};

/// The bank module uses the blocked addresses of the configured chain.
#[test]
fn a_chain_can_set_its_module_accounts() {
    x_auth::set_module_accounts(ACCOUNTS).unwrap();
    x_auth::set_module_accounts(ACCOUNTS).unwrap();
    let in_force = x_auth::set_module_accounts(x_auth::CELESTIA_ACCOUNTS).unwrap_err();
    assert_eq!(in_force, ACCOUNTS);

    let is_blocked = |name| x_bank::is_blocked(&x_auth::module_address(name));
    for name in ["fee_collector", "tokenfactory", "retired"] {
        assert!(is_blocked(name), "{name}");
    }
    // Celestia's own accounts are ordinary addresses here.
    for name in ["gov", "warp", "fibre"] {
        assert!(!is_blocked(name), "{name}");
    }

    let mut stores = MultiStore::new();
    stores.mount(x_auth::STORE_KEY, Kind::Iavl).unwrap();
    let ctx = &mut Context::new(&mut stores, Header::default(), ExecMode::Finalize);
    let account = x_auth::get_module_account(ctx, "tokenfactory").unwrap();
    assert_eq!(account.unwrap().permissions, ["minter", "burner"]);
    for name in ["warp", "retired"] {
        assert_eq!(x_auth::get_module_account(ctx, name).unwrap(), None);
    }
}
