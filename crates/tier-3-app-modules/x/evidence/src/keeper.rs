//! Connect the versioned evidence handler to the existing staking and
//! slashing keepers. A failure propagates to the caller's block cache.

use celestia_proto::cosmos::evidence::v1beta1::Equivocation;
use cosmos_sdk_slashing::evidence::{self, Error, Keeper, MaxAge, Validator};
use protobuf_wkt::Timestamp;
use sdk::version::EvidenceVersion;
use sdk::{Context, Result, SdkError};

use super::{from_abci, set_evidence};

struct Adapter<'a, 's> {
    ctx: &'a mut Context<'s>,
    cons: &'a [u8],
    record: &'a Equivocation,
}

impl Adapter<'_, '_> {
    fn missing_info(&self) -> SdkError {
        sdk::error::go_panic(format!(
            "expected signing info for validator {} but not found",
            self.record.consensus_address
        ))
    }
}

impl Keeper for Adapter<'_, '_> {
    type Error = SdkError;

    fn validator(&mut self) -> Result<Option<Validator>> {
        let validator = x_staking::store::get_validator_by_cons_addr(self.ctx, self.cons)?;
        Ok(validator.map(|v| Validator {
            has_operator: !v.operator_address.is_empty(),
            unbonded: v.status == x_staking::types::BondStatus::Unbonded,
            jailed: v.jailed,
        }))
    }

    fn has_pubkey(&mut self) -> Result<bool> {
        let key = x_slashing::addr_pubkey_key(self.cons);
        Ok(self.ctx.get(x_slashing::STORE_KEY, &key)?.is_some())
    }

    fn has_signing_info(&mut self) -> Result<bool> {
        Ok(x_slashing::get_signing_info(self.ctx, self.cons)?.is_some())
    }

    fn is_tombstoned(&mut self) -> Result<bool> {
        let info = x_slashing::get_signing_info(self.ctx, self.cons)?
            .ok_or_else(|| self.missing_info())?;
        Ok(info.tombstoned)
    }

    fn slash(&mut self, power: i64, distribution_height: i64) -> Result<()> {
        let fraction = x_slashing::get_params(self.ctx)?.slash_fraction_double_sign;
        x_slashing::slash_with_reason(
            self.ctx,
            self.cons,
            &fraction,
            power,
            distribution_height,
            x_slashing::REASON_DOUBLE_SIGN,
        )
    }

    fn jail(&mut self) -> Result<()> {
        x_slashing::jail(self.ctx, self.cons)
    }

    fn jail_until(&mut self, seconds: i64) -> Result<()> {
        x_slashing::jail_until(self.ctx, self.cons, &Timestamp { seconds, nanos: 0 })
    }

    fn tombstone(&mut self) -> Result<()> {
        x_slashing::tombstone(self.ctx, self.cons)
    }

    fn persist(&mut self) -> Result<()> {
        set_evidence(self.ctx, self.record)
    }
}

fn apply(
    ctx: &mut Context<'_>,
    version: EvidenceVersion,
    kind: i32,
    record: &Equivocation,
    cons: &[u8],
) -> Result<()> {
    let time = record.time.unwrap_or_default();
    let infraction = evidence::Equivocation {
        kind,
        height: record.height,
        time: (time.seconds, time.nanos),
        power: record.power,
    };
    let limit = ctx.consensus_params.evidence.as_ref().map(|ev| MaxAge {
        blocks: ev.max_age_num_blocks,
        nanos: ev.max_age_duration.as_ref().map_or(0, |duration| {
            i64::try_from(sdk::time::duration_nanos(duration)).unwrap_or(i64::MAX)
        }),
    });
    let height = ctx.header.height;
    let now = (ctx.header.time.seconds, ctx.header.time.nanos);
    let mut adapter = Adapter { ctx, cons, record };
    infraction
        .handle(version, &mut adapter, height, now, limit)
        .map_err(|error| match error {
            Error::Keeper(error) => error,
            Error::MissingValidator => x_staking::errors::no_validator_found(),
            Error::MissingSigningInfo => adapter.missing_info(),
        })
}

// Only the explicit legacy driver executes v0.46. Low context versions
// outside that driver retain the upstream missing-validator result.
fn version(ctx: &Context<'_>) -> EvidenceVersion {
    match ctx.release().modules().evidence {
        EvidenceVersion::EmbeddedV0_46 if !ctx.is_sdk_v046() => EvidenceVersion::UpstreamV0_1_1,
        version => version,
    }
}

/// Process one predecoded equivocation with the executing Celestia keeper.
pub fn handle_equivocation(ctx: &mut Context<'_>, e: &Equivocation, cons: &[u8]) -> Result<()> {
    let version = version(ctx);
    apply(ctx, version, 1, e, cons)
}

/// Run the evidence keeper selected by the executing Celestia release.
pub fn begin_block(ctx: &mut Context<'_>) -> Result<()> {
    let version = version(ctx);
    begin_block_with_version(ctx, version)
}

/// Run the application's explicit evidence module, independent of the
/// Celestia release table. The legacy driver and embedded nodes use this.
pub fn begin_block_with_version(ctx: &mut Context<'_>, version: EvidenceVersion) -> Result<()> {
    for m in ctx.misbehavior.clone() {
        if evidence::recognized(m.r#type) {
            let (e, cons) = from_abci(&m);
            apply(ctx, version, m.r#type, &e, &cons)?;
        }
    }
    Ok(())
}
