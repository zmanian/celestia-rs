//! Vesting account behavior (`x/auth/vesting/types`): locked coins,
//! delegation tracking and celestia's reward `UpdateSchedule`.
//!
//! Go panics inside `TrackDelegation`/`TrackUndelegation` surface as
//! [`sdk::error::go_panic`] errors (`ErrPanic` once recovered by `runTx`).

use celestia_proto::cosmos::base::v1beta1::Coin as PbCoin;
use celestia_proto::cosmos::vesting::v1beta1 as pb;
use cosmos_sdk_coins::vesting::{Delegated, Release, Schedule};
use protobuf_wkt::Timestamp;
use sdk::coins::{Amount, Coin, Coins};
use sdk::{Result, SdkError};
use std::collections::BTreeMap;

use crate::Account;

fn panic(msg: impl Into<String>) -> SdkError {
    sdk::error::go_panic(msg)
}

fn coins(c: &[PbCoin]) -> Result<Coins> {
    Coins::from_proto(c)
}

/// `Coins.SafeSub`: `(a - b, any negative)`; zeros removed, sorted.
pub fn safe_sub(a: &Coins, b: &Coins) -> Result<(Coins, bool)> {
    let neg: Vec<Coin> = b
        .iter()
        .filter(|c| !c.is_zero())
        .map(|c| Coin::with_amount(c.denom.clone(), c.amount.neg()))
        .collect();
    let mut neg = neg;
    neg.sort_by(|x, y| x.denom.cmp(&y.denom));
    let d = a.add(&Coins(neg))?;
    let n = d.iter().any(|c| c.amount.is_negative());
    Ok((d, n))
}

/// `Coins.Sub` (panics on a negative result).
fn sub(a: &Coins, b: &Coins) -> Result<Coins> {
    let (d, neg) = safe_sub(a, b)?;
    if neg {
        return Err(panic("negative coin amount"));
    }
    Ok(d)
}

fn base_vesting(acc: &Account) -> Option<&pb::BaseVestingAccount> {
    match acc {
        Account::ContinuousVesting(a) => a.base_vesting_account.as_ref(),
        Account::DelayedVesting(a) => a.base_vesting_account.as_ref(),
        Account::PeriodicVesting(a) => a.base_vesting_account.as_ref(),
        Account::PermanentLocked(a) => a.base_vesting_account.as_ref(),
        Account::Base(_) | Account::Module(_) | Account::Interchain(_) => None,
    }
}

fn base_vesting_mut(acc: &mut Account) -> Option<&mut pb::BaseVestingAccount> {
    match acc {
        Account::ContinuousVesting(a) => {
            Some(a.base_vesting_account.get_or_insert_with(Default::default))
        }
        Account::DelayedVesting(a) => {
            Some(a.base_vesting_account.get_or_insert_with(Default::default))
        }
        Account::PeriodicVesting(a) => {
            Some(a.base_vesting_account.get_or_insert_with(Default::default))
        }
        Account::PermanentLocked(a) => {
            Some(a.base_vesting_account.get_or_insert_with(Default::default))
        }
        Account::Base(_) | Account::Module(_) | Account::Interchain(_) => None,
    }
}

/// Whether `acc` implements `VestingAccount`.
#[must_use]
pub fn is_vesting(acc: &Account) -> bool {
    base_vesting(acc).is_some()
}

fn schedule(acc: &Account, end: i64) -> Schedule {
    match acc {
        Account::ContinuousVesting(a) => Schedule::Continuous {
            start: a.start_time,
            end,
        },
        Account::PeriodicVesting(a) => Schedule::Periodic {
            start: a.start_time,
            end,
        },
        Account::DelayedVesting(_) => Schedule::Delayed { end },
        _ => Schedule::Permanent,
    }
}

/// `GetVestedCoins(blockTime)`.
pub fn vested_coins(acc: &Account, now: &Timestamp) -> Result<Coins> {
    let Some(base) = base_vesting(acc) else {
        return Ok(Coins::new());
    };
    let original = coins(&base.original_vesting)?;
    let periods = match acc {
        Account::PeriodicVesting(a) => a.vesting_periods.as_slice(),
        _ => &[],
    };
    let release = schedule(acc, base.end_time)
        .release(now.seconds, periods.iter().map(|p| p.length))
        .map_err(|e| panic(e.panic_message()))?;
    match release {
        Release::None => Ok(Coins::new()),
        Release::Full => Ok(original),
        Release::Fraction(scalar) => {
            // Go keeps rounded zeros here and removes them on subtraction.
            let mut vested = original;
            for coin in &mut vested.0 {
                coin.amount = scalar
                    .apply(&coin.amount)
                    .map_err(|e| panic(e.to_string()))?;
            }
            Ok(vested)
        }
        Release::Periods(n) => {
            let mut vested = Coins::new();
            for period in &periods[..n] {
                vested = vested.add(&coins(&period.amount)?)?;
            }
            Ok(vested)
        }
    }
}

/// `GetVestingCoins(blockTime)`.
pub fn vesting_coins(acc: &Account, now: &Timestamp) -> Result<Coins> {
    let Some(bva) = base_vesting(acc) else {
        return Ok(Coins::new());
    };
    let original = coins(&bva.original_vesting)?;
    if matches!(acc, Account::PermanentLocked(_)) {
        return Ok(original);
    }
    let mut vested = vested_coins(acc, now)?.0;
    vested.retain(|c| !c.is_zero());
    vested.sort_by(|a, b| a.denom.cmp(&b.denom));
    sub(&original, &Coins(vested))
}

/// Sorted SDK coins use binary search, including when the requested
/// denomination has no entry in a delegated balance.
fn lookup(coins: &Coins, denom: &str) -> Amount {
    coins
        .0
        .binary_search_by(|c| c.denom.as_str().cmp(denom))
        .map_or_else(|_| Amount::zero(), |i| coins.0[i].amount.clone())
}

/// `LockedCoins(blockTime)` returns no value for non-vesting accounts.
pub fn locked_coins(acc: &Account, now: &Timestamp) -> Result<Option<Coins>> {
    let Some(base) = base_vesting(acc) else {
        return Ok(None);
    };
    let mut locked = vesting_coins(acc, now)?;
    let delegated = coins(&base.delegated_vesting)?;
    for coin in &mut locked.0 {
        let state = Delegated {
            vesting: lookup(&delegated, &coin.denom),
            free: Amount::zero(),
        };
        coin.amount = state
            .locked(&coin.amount)
            .map_err(|e| panic(e.to_string()))?;
    }
    locked.0.retain(|c| !c.is_zero());
    Ok(Some(locked))
}

fn track(
    base: &mut pb::BaseVestingAccount,
    amount: &Coins,
    mut change: impl FnMut(&Delegated, &Coin) -> Result<Delegated>,
) -> Result<()> {
    if amount.is_empty() {
        return Ok(());
    }
    // Decode each collection once. Assemble the two sorted SDK coin sets
    // only after every denomination has passed its balance checks.
    let mut tracked = BTreeMap::<String, Delegated>::new();
    for c in coins(&base.delegated_vesting)?.0 {
        tracked.entry(c.denom).or_default().vesting = c.amount;
    }
    for c in coins(&base.delegated_free)?.0 {
        tracked.entry(c.denom).or_default().free = c.amount;
    }
    for coin in amount {
        let state = tracked.entry(coin.denom.clone()).or_default();
        *state = change(state, coin)?;
    }
    base.delegated_vesting.clear();
    base.delegated_free.clear();
    for (denom, state) in tracked {
        if !state.vesting.is_zero() {
            base.delegated_vesting
                .push(Coin::with_amount(&denom, state.vesting).to_proto());
        }
        if !state.free.is_zero() {
            base.delegated_free
                .push(Coin::with_amount(denom, state.free).to_proto());
        }
    }
    Ok(())
}

/// `TrackDelegation(blockTime, balance, amount)`.
pub fn track_delegation(
    acc: &mut Account,
    now: &Timestamp,
    balance: &Coins,
    amount: &Coins,
) -> Result<()> {
    let unvested = vesting_coins(acc, now)?;
    let Some(base) = base_vesting_mut(acc) else {
        return Ok(());
    };
    track(base, amount, |state, coin| {
        state
            .delegate(
                &lookup(balance, &coin.denom),
                &lookup(&unvested, &coin.denom),
                &coin.amount,
            )
            .map_err(|e| panic(e.to_string()))
    })
}

/// `TrackUndelegation(amount)`.
pub fn track_undelegation(acc: &mut Account, amount: &Coins) -> Result<()> {
    let Some(base) = base_vesting_mut(acc) else {
        return Ok(());
    };
    track(base, amount, |state, coin| {
        state
            .undelegate(&coin.amount)
            .map_err(|e| panic(e.to_string()))
    })
}

/// Update the original vesting schedule using the executing binary.
pub fn update_schedule(acc: &mut Account, now: &Timestamp, amount: &Coins) -> Result<()> {
    update_schedule_for(sdk::version::sdk_version(0), acc, now, amount)
}

/// Apply the SDK's reward extension to existing denominations only.
pub fn update_schedule_for(
    version: sdk::version::SdkVersion,
    acc: &mut Account,
    now: &Timestamp,
    amount: &Coins,
) -> Result<()> {
    let Some(base) = base_vesting(acc) else {
        return Ok(());
    };
    let rule = schedule(acc, base.end_time);
    let Some(base) = base_vesting_mut(acc) else {
        return Ok(());
    };
    for coin in &mut base.original_vesting {
        let reward = lookup(amount, &coin.denom);
        if reward.is_zero() {
            continue;
        }
        let original = Coin::from_proto(coin)?.amount;
        let next = rule
            .reward(version, now.seconds, &original, &reward)
            .map_err(|e| panic(e.panic_message()))?;
        if next != original {
            coin.amount = next.to_string();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use celestia_proto::cosmos::auth::v1beta1::BaseAccount;

    fn bva(orig: u64, end: i64) -> pb::BaseVestingAccount {
        pb::BaseVestingAccount {
            base_account: Some(BaseAccount::default()),
            original_vesting: vec![Coin::new("utia", orig).to_proto()],
            delegated_free: vec![],
            delegated_vesting: vec![],
            end_time: end,
        }
    }

    fn ts(s: i64) -> Timestamp {
        Timestamp {
            seconds: s,
            nanos: 0,
        }
    }

    fn utia(n: u64) -> Coins {
        Coins(vec![Coin::new("utia", n)])
    }

    // The extension applies to an original denomination only while it is vesting.
    #[test]
    fn reward_update_uses_the_executing_sdk() -> Result<()> {
        use sdk::version::{CosmosSdk, SdkVersion};
        let rewards = Coins(vec![Coin::new("uother", 4), Coin::new("utia", 7)]);
        for (sdk, expected) in [
            (SdkVersion::Celestia(CosmosSdk::V0_46), 100),
            (SdkVersion::Celestia(CosmosSdk::V0_50Celestia1_29), 107),
            (SdkVersion::Celestia(CosmosSdk::V0_52_12), 107),
            (SdkVersion::OsmosisV0_50_14V30, 100),
            (SdkVersion::UpstreamV0_53_9, 100),
        ] {
            let mut acc = Account::DelayedVesting(pb::DelayedVestingAccount {
                base_vesting_account: Some(bva(100, 300)),
            });
            update_schedule_for(sdk, &mut acc, &ts(299), &rewards)?;
            assert_eq!(vesting_coins(&acc, &ts(299))?, utia(expected));
            let before = base_vesting(&acc).cloned();
            update_schedule_for(sdk, &mut acc, &ts(300), &rewards)?;
            assert_eq!(base_vesting(&acc), before.as_ref());
        }
        Ok(())
    }

    // Refund free coins before vesting coins and drop exhausted entries.
    #[test]
    fn tracks_multiple_denominations_and_caps_the_refund() -> Result<()> {
        let mut base = bva(30, 100);
        base.original_vesting
            .insert(0, Coin::new("uother", 60).to_proto());
        let mut acc = Account::DelayedVesting(pb::DelayedVestingAccount {
            base_vesting_account: Some(base),
        });
        let deposit = Coins(vec![Coin::new("uother", 45), Coin::new("utia", 40)]);
        track_delegation(&mut acc, &ts(50), &deposit, &deposit)?;
        assert_eq!(
            locked_coins(&acc, &ts(50))?,
            Some(Coins(vec![Coin::new("uother", 15)]))
        );
        let refund = Coins(vec![Coin::new("uother", 46), Coin::new("utia", 12)]);
        track_undelegation(&mut acc, &refund)?;
        let b = base_vesting(&acc).cloned().unwrap_or_default();
        assert_eq!(coins(&b.delegated_vesting)?, utia(28));
        assert!(b.delegated_free.is_empty());
        Ok(())
    }

    #[test]
    fn continuous_vesting_rounds_half_even() -> Result<()> {
        let acc = Account::ContinuousVesting(pb::ContinuousVestingAccount {
            base_vesting_account: Some(bva(1000, 300)),
            start_time: 0,
        });
        // 1000 * 1/3 = 333.33 -> 333 vested, 667 locked.
        assert_eq!(locked_coins(&acc, &ts(100))?, Some(utia(667)));
        assert_eq!(locked_coins(&acc, &ts(0))?, Some(utia(1000)));
        assert_eq!(locked_coins(&acc, &ts(300))?, Some(Coins::new()));
        Ok(())
    }

    #[test]
    fn delegation_tracking_splits_vesting_and_free() -> Result<()> {
        let mut acc = Account::DelayedVesting(pb::DelayedVestingAccount {
            base_vesting_account: Some(bva(1000, 300)),
        });
        track_delegation(&mut acc, &ts(10), &utia(1500), &utia(1200))?;
        let b = base_vesting(&acc).cloned().unwrap_or_default();
        assert_eq!(coins(&b.delegated_vesting)?, utia(1000));
        assert_eq!(coins(&b.delegated_free)?, utia(200));
        // Everything vesting is delegated: nothing is locked.
        assert_eq!(locked_coins(&acc, &ts(10))?, Some(Coins::new()));
        track_undelegation(&mut acc, &utia(300))?;
        let b = base_vesting(&acc).cloned().unwrap_or_default();
        assert_eq!(coins(&b.delegated_free)?, Coins::new());
        assert_eq!(coins(&b.delegated_vesting)?, utia(900));
        assert!(track_delegation(&mut acc, &ts(10), &utia(1), &utia(5)).is_err());
        update_schedule(&mut acc, &ts(10), &utia(7))?;
        let b = base_vesting(&acc).cloned().unwrap_or_default();
        assert_eq!(coins(&b.original_vesting)?, utia(1007));
        Ok(())
    }

    #[test]
    fn periodic_and_permanent() -> Result<()> {
        let mut b = bva(30, 30);
        b.end_time = 30;
        let acc = Account::PeriodicVesting(pb::PeriodicVestingAccount {
            base_vesting_account: Some(b),
            start_time: 0,
            vesting_periods: vec![
                pb::Period {
                    length: 10,
                    amount: vec![Coin::new("utia", 10).to_proto()],
                },
                pb::Period {
                    length: 20,
                    amount: vec![Coin::new("utia", 20).to_proto()],
                },
            ],
        });
        assert_eq!(locked_coins(&acc, &ts(15))?, Some(utia(20)));
        let acc = Account::PermanentLocked(pb::PermanentLockedAccount {
            base_vesting_account: Some(bva(5, 0)),
        });
        assert_eq!(locked_coins(&acc, &ts(1_000_000))?, Some(utia(5)));
        Ok(())
    }
}
