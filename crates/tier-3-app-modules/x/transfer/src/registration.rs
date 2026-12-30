//! The bank and transfer stores share one SDK message cache.

use cosmos_sdk_ibc::transfer::voucher::{Entry, Keeper, Voucher};
use cosmos_sdk_store::bank;
use sdk::{Context, Result, SdkError};

struct Cache<'a, 'b>(&'a mut Context<'b>);

fn metadata_key(denom: &str) -> Vec<u8> {
    bank::denom_key(bank::DENOM_METADATA, denom.as_bytes())
}

impl Keeper for Cache<'_, '_> {
    type Error = SdkError;

    fn has(&mut self, entry: Entry<'_>) -> Result<bool> {
        match entry {
            Entry::Trace(key) => self.0.has(crate::STORE_KEY, key),
            Entry::Metadata(denom) => self.0.has(x_bank::STORE_KEY, &metadata_key(denom)),
        }
    }

    fn set(&mut self, entry: Entry<'_>, value: Vec<u8>) -> Result<()> {
        match entry {
            Entry::Trace(key) => self.0.set(crate::STORE_KEY, key.to_vec(), value),
            Entry::Metadata(denom) => self.0.set(x_bank::STORE_KEY, metadata_key(denom), value),
        }
    }
}

/// Install missing transfer and bank records in the current message cache.
/// The voucher carries the receiving application's IBC version.
pub fn register_voucher(ctx: &mut Context<'_>, voucher: &Voucher<'_>) -> Result<()> {
    voucher.register(&mut Cache(ctx))
}
