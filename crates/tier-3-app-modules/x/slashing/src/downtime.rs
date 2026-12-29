//! Staking and parameter access for the SDK's downtime branch.

use super::{
    Duration, SdkError, SigningInfo, Timestamp, delete_missed_block_bitmap, errs, event,
    get_params, v046_clear_missed_blocks, v046_slash_fraction_downtime,
};
use cosmos_sdk_slashing::{DowntimeKeeper, SigningWindow};
use sdk::{Context, Result};

pub(super) fn apply(
    ctx: &mut Context<'_>,
    cons: &[u8],
    address: String,
    power: i64,
    window: SigningWindow,
    info: &mut SigningInfo,
) -> Result<()> {
    let Some(penalty) = window.downtime(ctx.header.height, info.missed_blocks_counter, power)
    else {
        return Ok(());
    };
    let legacy = ctx.is_sdk_v046();
    let Some(validator) = x_staking::store::get_validator_by_cons_addr(ctx, cons)? else {
        // A missing operator is only logged by the v0.46 keeper.
        if legacy {
            return Ok(());
        }
        return Err(x_staking::errors::no_validator_found());
    };
    if validator.jailed {
        return Ok(());
    }
    let sdk = ctx.sdk_version();
    let mut keeper = Keeper {
        ctx,
        cons,
        address,
        legacy,
    };
    penalty.execute(sdk, &mut keeper, info)
}

struct Keeper<'a, 'store> {
    ctx: &'a mut Context<'store>,
    cons: &'a [u8],
    address: String,
    legacy: bool,
}

impl DowntimeKeeper for Keeper<'_, '_> {
    type Error = SdkError;
    type Timestamp = Timestamp;
    type Validator = ();

    fn slash(&mut self, height: i64, power: i64) -> Result<()> {
        let fraction = if self.legacy {
            v046_slash_fraction_downtime(self.ctx)?
        } else {
            get_params(self.ctx)?.slash_fraction_downtime
        };
        let burned = x_staking::slash(self.ctx, self.cons, height, power, &fraction)?;
        self.ctx.events.emit(event(
            "slash",
            [
                ("address", self.address.clone()),
                ("power", power.to_string()),
                ("reason", "missing_signature".to_owned()),
                ("jailed", self.address.clone()),
                ("burned_coins", burned.to_string()),
            ],
        ));
        Ok(())
    }

    fn jail(&mut self, (): ()) -> Result<()> {
        x_staking::jail(self.ctx, self.cons)
    }

    fn jailed_until(&mut self) -> Result<Timestamp> {
        let delay = if self.legacy {
            let jail = x_params::v046::get_i64(self.ctx, "slashing", "DowntimeJailDuration")?;
            Duration {
                seconds: jail / 1_000_000_000,
                nanos: i32::try_from(jail % 1_000_000_000)
                    .map_err(|e| errs::logic(e.to_string()))?,
            }
        } else {
            get_params(self.ctx)?.downtime_jail_duration
        };
        Ok(sdk::time::add_duration(&self.ctx.header.time, &delay))
    }

    fn clear_misses(&mut self) -> Result<()> {
        if self.legacy {
            v046_clear_missed_blocks(self.ctx, self.cons)?;
            // Go evaluates this metered log argument even with logging disabled.
            v046_slash_fraction_downtime(self.ctx)?;
            Ok(())
        } else {
            delete_missed_block_bitmap(self.ctx, self.cons)
        }
    }
}
