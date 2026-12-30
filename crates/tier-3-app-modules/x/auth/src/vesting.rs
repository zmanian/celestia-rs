//! Vesting account behavior (`x/auth/vesting/types`): locked coins,
//! delegation tracking and celestia's reward `UpdateSchedule`.
//!
//! Go panics inside `TrackDelegation`/`TrackUndelegation` surface as
//! [`sdk::error::go_panic`] errors (`ErrPanic` once recovered by `runTx`).

use celestia_proto::cosmos::base::v1beta1::Coin as PbCoin;
use celestia_proto::cosmos::vesting::v1beta1 as pb;
use cosmos_sdk_coins::vesting::{self, Amounts, BalanceError, DelegatedCoins, Schedule};
use protobuf_wkt::Timestamp;
use sdk::coins::{Coin, Coins};
use sdk::{Result, SdkError};

use crate::Account;

fn panic(msg: impl Into<String>) -> SdkError {
    sdk::error::go_panic(msg)
}

#[cfg(test)]
fn coins(c: &[PbCoin]) -> Result<Coins> {
    Coins::from_proto(c)
}

/// `Coins.SafeSub`: `(a - b, any negative)`; zeros removed, sorted.
pub fn safe_sub(a: &Coins, b: &Coins) -> Result<(Coins, bool)> {
    a.safe_sub(b)
}

fn amounts(values: &[PbCoin]) -> Result<Amounts> {
    values
        .iter()
        .map(|c| Coin::from_proto(c).map(|coin| (coin.denom, coin.amount)))
        .collect()
}

fn into_coins(values: Amounts) -> Coins {
    Coins(
        values
            .into_iter()
            .map(|(d, n)| Coin::with_amount(d, n))
            .collect(),
    )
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

fn released(acc: &Account, now: i64, end: i64, original: &Amounts) -> Result<Amounts> {
    let periods = match acc {
        Account::PeriodicVesting(a) => a.vesting_periods.as_slice(),
        _ => &[],
    };
    schedule(acc, end)
        .vested(now, original, periods, |p| p.length, |p| amounts(&p.amount))
        .map_err(|e| match e {
            BalanceError::Period(err) => err,
            other => panic(other.to_string()),
        })
}

fn remaining(acc: &Account, now: i64, base: &pb::BaseVestingAccount) -> Result<Amounts> {
    let original = amounts(&base.original_vesting)?;
    if matches!(acc, Account::PermanentLocked(_)) {
        return Ok(original);
    }
    let vested = released(acc, now, base.end_time, &original)?;
    vesting::unvested(&original, vested).map_err(|e| panic(e.to_string()))
}

/// `GetVestedCoins(blockTime)`.
pub fn vested_coins(acc: &Account, now: &Timestamp) -> Result<Coins> {
    let Some(base) = base_vesting(acc) else {
        return Ok(Coins::new());
    };
    let original = amounts(&base.original_vesting)?;
    released(acc, now.seconds, base.end_time, &original).map(into_coins)
}

/// `GetVestingCoins(blockTime)`.
pub fn vesting_coins(acc: &Account, now: &Timestamp) -> Result<Coins> {
    let Some(base) = base_vesting(acc) else {
        return Ok(Coins::new());
    };
    remaining(acc, now.seconds, base).map(into_coins)
}

/// `LockedCoins(blockTime)` returns no value for non-vesting accounts.
pub fn locked_coins(acc: &Account, now: &Timestamp) -> Result<Option<Coins>> {
    let Some(base) = base_vesting(acc) else {
        return Ok(None);
    };
    let unvested = remaining(acc, now.seconds, base)?;
    let delegated = amounts(&base.delegated_vesting)?;
    let locked = vesting::locked(unvested, &delegated).map_err(|e| panic(e.to_string()))?;
    Ok(Some(into_coins(locked)))
}

fn track(
    base: &mut pb::BaseVestingAccount,
    amount: &Coins,
    change: impl FnOnce(Amounts, Amounts) -> std::result::Result<DelegatedCoins, vesting::TrackingError>,
) -> Result<()> {
    if amount.is_empty() {
        return Ok(());
    }
    // Publish both balances together, after every denomination succeeds.
    let tracked = change(
        amounts(&base.delegated_vesting)?,
        amounts(&base.delegated_free)?,
    )
    .map_err(|e| panic(e.to_string()))?;
    (base.delegated_vesting, base.delegated_free) =
        tracked.into_coins(|denom, value| Coin::with_amount(denom, value).to_proto());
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
    track(base, amount, |vesting, free| {
        DelegatedCoins::delegate(vesting, free, &balance.0, &unvested.0, &amount.0, |coin| {
            (&coin.denom, &coin.amount)
        })
    })
}

/// `TrackUndelegation(amount)`.
pub fn track_undelegation(acc: &mut Account, amount: &Coins) -> Result<()> {
    let Some(base) = base_vesting_mut(acc) else {
        return Ok(());
    };
    track(base, amount, |vesting, free| {
        DelegatedCoins::undelegate(
            vesting,
            free,
            amount
                .iter()
                .map(|coin| (coin.denom.as_str(), &coin.amount)),
        )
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
        let reward = amount.amount_of(&coin.denom);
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
    // The SDK validates completed periods only until the entire grant has vested.
    #[test]
    fn checked_periods_stop_at_the_release_boundary() -> Result<()> {
        let mut base = bva(17, 112);
        base.original_vesting
            .insert(0, Coin::new("uatom", 1).to_proto());
        base.delegated_vesting.push(Coin::new("utia", 5).to_proto());
        let acc = Account::PeriodicVesting(pb::PeriodicVestingAccount {
            base_vesting_account: Some(base),
            start_time: 100,
            vesting_periods: vec![
                pb::Period {
                    length: 1,
                    amount: vec![Coin::new("utia", 2).to_proto()],
                },
                pb::Period {
                    length: 3,
                    amount: vec![Coin::new("utia", 7).to_proto()],
                },
                pb::Period {
                    length: 2,
                    amount: vec![
                        Coin::new("utia", 6).to_proto(),
                        Coin::new("uatom", 1).to_proto(),
                    ],
                },
                pb::Period {
                    length: 6,
                    amount: vec![Coin::new("utia", 2).to_proto()],
                },
            ],
        });
        assert_eq!(vested_coins(&acc, &ts(104))?, utia(9));
        let expected = Coins(vec![Coin::new("uatom", 1), Coin::new("utia", 3)]);
        assert_eq!(locked_coins(&acc, &ts(105))?, Some(expected));
        // Go checks the argument to Coins.Add only for completed periods.
        let err = vested_coins(&acc, &ts(106)).unwrap_err();
        assert!(
            err.to_string()
                .contains("Wrong argument: coins must be sorted")
        );
        assert_eq!(vesting_coins(&acc, &ts(112))?, Coins::new());
        Ok(())
    }

    // A rounded zero stays visible in the payment but contributes no locked balance.
    #[test]
    fn continuous_keeps_rounded_zeros_only_in_the_vested_set() -> Result<()> {
        let mut base = bva(17, 112);
        base.original_vesting
            .insert(0, Coin::new("uatom", 1).to_proto());
        base.delegated_vesting
            .push(Coin::new("uatom", 1).to_proto());
        let acc = Account::ContinuousVesting(pb::ContinuousVestingAccount {
            base_vesting_account: Some(base),
            start_time: 100,
        });
        let expected = Coins(vec![Coin::new("uatom", 0), Coin::new("utia", 1)]);
        assert_eq!(vested_coins(&acc, &ts(101))?, expected);
        assert_eq!(locked_coins(&acc, &ts(101))?, Some(utia(16)));
        Ok(())
    }

    // SafeSub applies NewCoins to the payment before checking the balance.
    #[test]
    fn safe_sub_normalizes_the_payment_like_new_coins() -> Result<()> {
        let balance = Coins(vec![
            Coin::new("uatom", 2),
            Coin::new("uatom", 3),
            Coin::new("utia", 5),
        ]);
        let payment = Coins(vec![
            Coin::new("utia", 6),
            Coin::new("x", 0),
            Coin::new("uatom", 5),
        ]);
        let (remaining, negative) = safe_sub(&balance, &payment)?;
        assert!(negative);
        assert_eq!(remaining.to_string(), "-1utia");
        let repeated = Coins(vec![Coin::new("utia", 2), Coin::new("utia", 3)]);
        let err = safe_sub(&balance, &repeated).unwrap_err();
        assert_eq!(
            err.log,
            "invalid coin set 2utia,3utia: duplicate denomination utia"
        );
        Ok(())
    }
    // A late failure must leave both delegated lists exactly as they started.
    #[test]
    fn shared_coins_reject_a_partial_delegation() -> Result<()> {
        let mut account = Account::DelayedVesting(pb::DelayedVestingAccount {
            base_vesting_account: Some(bva(10, 100)),
        });
        track_delegation(&mut account, &ts(1), &utia(20), &utia(12))?;
        let before = base_vesting(&account).cloned();
        let balances = Coins(vec![Coin::new("utia", 8), Coin::new("uzzz", 1)]);
        let payments = Coins(vec![Coin::new("utia", 1), Coin::new("uzzz", 2)]);
        let rejected = track_delegation(&mut account, &ts(2), &balances, &payments);
        assert!(rejected.is_err());
        assert_eq!(base_vesting(&account), before.as_ref());
        Ok(())
    }
}
