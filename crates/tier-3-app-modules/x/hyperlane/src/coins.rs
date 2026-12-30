//! Minimal port of `sdk.Coin` / `sdk.Coins` (cosmos-sdk `types/coin.go`)
//! covering what hyperlane uses.

use std::fmt;

use celestia_proto::cosmos::base::v1beta1::Coin as ProtoCoin;
use math::Int;

use crate::errors::panic_err;
use sdk::Result;

/// `sdk.ValidateDenom`: `[a-zA-Z][a-zA-Z0-9/:._-]{2,127}`.
pub fn validate_denom(denom: &str) -> std::result::Result<(), String> {
    if sdk::coins::is_valid_denom(denom) {
        Ok(())
    } else {
        Err(format!("invalid denom: {denom}"))
    }
}

/// `sdk.Coin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coin {
    /// Denomination.
    pub denom: String,
    /// Amount.
    pub amount: Int,
}

impl Coin {
    /// `sdk.NewCoin`: validates (Go panics on an invalid coin).
    pub fn new(denom: impl Into<String>, amount: Int) -> Result<Self> {
        let c = Self {
            denom: denom.into(),
            amount,
        };
        c.validate().map_err(panic_err)?;
        Ok(c)
    }

    /// `Coin.Validate`.
    pub fn validate(&self) -> std::result::Result<(), String> {
        validate_denom(&self.denom)?;
        if self.amount.is_negative() {
            return Err(format!("negative coin amount: {}", self.amount));
        }
        Ok(())
    }

    /// From the protobuf form (amount is the gogoproto `math.Int` customtype).
    pub fn from_proto(c: &ProtoCoin) -> Result<Self> {
        Ok(Self {
            denom: c.denom.clone(),
            amount: Int::unmarshal(c.amount.as_bytes())
                .map_err(|e| sdk::error::sdk::tx_decode(e.to_string()))?,
        })
    }

    /// To the protobuf form.
    #[must_use]
    pub fn to_proto(&self) -> ProtoCoin {
        ProtoCoin {
            denom: self.denom.clone(),
            amount: self.amount.to_string(),
        }
    }
}

impl fmt::Display for Coin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.amount, self.denom)
    }
}

/// `sdk.Coins`: sorted by denom, no zero amounts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coins(pub Vec<Coin>);

impl Coins {
    /// `sdk.NewCoins`: removes zero coins, sorts, validates (Go panics on an
    /// invalid set).
    pub fn new(coins: impl IntoIterator<Item = Coin>) -> Result<Self> {
        sdk::coins::integer::new_coins(
            sdk::version::sdk_version(0),
            coins.into_iter().collect(),
            |c: &Coin| (&c.denom, &c.amount),
        )
        .map(Self)
        .map_err(|e| panic_err(e.to_string()))
    }

    /// `Coins.Validate`.
    pub fn validate(&self) -> std::result::Result<(), String> {
        sdk::coins::integer::validate(sdk::version::sdk_version(0), &self.0, |c| {
            (&c.denom, &c.amount)
        })
    }

    /// From protobuf coins as stored (no re-validation, like gogoproto).
    pub fn from_proto(v: &[ProtoCoin]) -> Result<Self> {
        v.iter()
            .map(Coin::from_proto)
            .collect::<Result<_>>()
            .map(Self)
    }

    /// To protobuf coins.
    #[must_use]
    pub fn to_proto(&self) -> Vec<ProtoCoin> {
        self.0.iter().map(Coin::to_proto).collect()
    }

    /// `Empty`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `IsZero`: every amount is zero (true for the empty set).
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|c| c.amount.is_zero())
    }

    /// `AmountOf`.
    #[must_use]
    pub fn amount_of(&self, denom: &str) -> Int {
        sdk::coins::find(&self.0, denom, |c| &c.denom).map_or_else(Int::zero, |c| c.amount.clone())
    }

    /// `Add`.
    pub fn add(&self, other: &Self) -> Result<Self> {
        sdk::coins::integer::add(
            &self.0,
            &other.0,
            |c| (&c.denom, &c.amount),
            |denom, amount| Coin { denom, amount },
        )
        .map(Self)
        .map_err(|e| panic_err(e.to_string()))
    }

    /// `SafeSub`: returns the difference and whether any amount is negative.
    pub fn safe_sub(&self, other: &Self) -> Result<(Self, bool)> {
        sdk::coins::integer::safe_sub(
            sdk::version::sdk_version(0),
            &self.0,
            &other.0,
            |c| (&c.denom, &c.amount),
            |denom, amount| Coin { denom, amount },
        )
        .map(|(diff, negative)| (Self(diff), negative))
        .map_err(|e| panic_err(e.to_string()))
    }

    /// `IsAllGTE`.
    #[must_use]
    pub fn is_all_gte(&self, other: &Self) -> bool {
        sdk::coins::integer::is_all_gte(&self.0, &other.0, |c| (&c.denom, &c.amount))
    }

    /// `IsAllGT`: every denom of `other` is in `self` (`DenomsSubsetOf`)
    /// with a strictly greater amount; false for an empty `self`, true for
    /// an empty `other`.
    #[must_use]
    pub fn is_all_gt(&self, other: &Self) -> bool {
        sdk::coins::integer::is_all_gt(&self.0, &other.0, |c| (&c.denom, &c.amount))
    }

    /// `IsAnyGT`.
    #[must_use]
    pub fn is_any_gt(&self, other: &Self) -> bool {
        sdk::coins::integer::is_any_gt(&self.0, &other.0, |c| (&c.denom, &c.amount))
    }
}

impl fmt::Display for Coins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, c) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            write!(f, "{c}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(d: &str, a: i64) -> Coin {
        Coin {
            denom: d.into(),
            amount: Int::from(a),
        }
    }

    #[test]
    fn new_sorts_and_drops_zero() {
        let cs = Coins::new([c("utib", 2), c("utia", 1), c("uxyz", 0)]).unwrap();
        assert_eq!(cs.to_string(), "1utia,2utib");
        assert!(Coins::new([c("utia", 1), c("utia", 2)]).is_err());
        assert!(Coins::new([c("u", 1)]).is_err());
    }

    /// `Coins.Validate`: the first coin prints whole, later ones by denom
    /// (a failed gov proposal stores the panic text, deliver-diff
    /// `v9-upgrade` seed 7431).
    #[test]
    fn validate_texts_are_go_s() {
        assert_eq!(
            Coins(vec![c("utia", -1)]).validate(),
            Err("coin -1utia amount is not positive".into())
        );
        assert_eq!(
            Coins(vec![c("utia", 1), c("utib", -1)]).validate(),
            Err("coin utib amount is not positive".into())
        );
        assert_eq!(
            Coins::new([c("utia", -1)]).unwrap_err().log,
            "invalid coin set -1utia: coin -1utia amount is not positive"
        );
    }

    #[test]
    fn arithmetic() {
        let a = Coins::new([c("utia", 5)]).unwrap();
        let b = Coins::new([c("utia", 7)]).unwrap();
        assert_eq!(a.add(&b).unwrap().to_string(), "12utia");
        let (d, neg) = a.safe_sub(&b).unwrap();
        assert!(neg);
        assert_eq!(d.to_string(), "-2utia");
        let (d, neg) = b.safe_sub(&b).unwrap();
        assert!(!neg);
        assert!(d.is_empty());
        assert!(b.is_all_gte(&a));
        assert!(!a.is_all_gte(&b));
        assert!(b.is_any_gt(&a));
        assert!(!b.is_any_gt(&Coins::default()));
        assert!(Coins::default().is_all_gte(&Coins::default()));
        assert!(!Coins::default().is_all_gte(&a));
    }
    // A duplicate on either side of the midpoint exposes which match Go returns.
    #[test]
    fn amount_of_selects_the_sdk_midpoint() {
        let middle = c("utia", 2);
        let raw = Coins(vec![c("utia", 1), middle.clone(), c("utia", 1)]);
        assert_eq!(raw.amount_of("utia"), middle.amount);
        assert!(raw.amount_of("uatom").is_zero());
    }
    // Coins.Add groups repeated denominations and checks the left ordering first.
    #[test]
    fn add_groups_repeated_denominations_like_the_sdk() -> Result<()> {
        let left = Coins(vec![c("uatom", 1), c("uatom", 2), c("utia", 4)]);
        let right = Coins(vec![c("uatom", 3), c("utia", 5)]);
        let total = left.add(&right)?;
        assert_eq!(total, Coins(vec![c("uatom", 6), c("utia", 9)]));
        let descending = Coins(vec![c("utia", 2), c("uatom", 1)]);
        let err = descending.add(&descending).unwrap_err();
        assert_eq!(err.log, "Coins (self) must be sorted");
        let err = left.add(&descending).unwrap_err();
        assert_eq!(err.log, "Wrong argument: coins must be sorted");
        Ok(())
    }

    // SafeSub applies NewCoins to the payment before checking the balance.
    #[test]
    fn safe_sub_normalizes_the_payment_like_new_coins() -> Result<()> {
        let balance = Coins(vec![c("uatom", 2), c("uatom", 3), c("utia", 5)]);
        let payment = Coins(vec![c("utia", 6), c("x", 0), c("uatom", 5)]);
        let (remaining, negative) = balance.safe_sub(&payment)?;
        assert!(negative);
        assert_eq!(remaining.to_string(), "-1utia");
        let repeated = Coins(vec![c("utia", 2), c("utia", 3)]);
        let err = balance.safe_sub(&repeated).unwrap_err();
        assert_eq!(
            err.log,
            "invalid coin set 2utia,3utia: duplicate denomination utia"
        );
        Ok(())
    }
    // Raw comparisons use Go's midpoint for duplicates and treat zero
    // amounts differently in the "all" and "any" predicates.
    #[test]
    fn shared_coins_preserve_the_go_comparison_order() {
        let left = Coins(vec![c("utia", 8), c("utia", 2), c("utia", 7)]);
        let right = Coins(vec![c("utia", 3)]);
        assert!(!left.is_all_gt(&right));
        assert!(!left.is_all_gte(&right));
        assert!(left.is_any_gt(&right));
        let absent = Coins(vec![c("uother", 0)]);
        assert!(left.is_all_gte(&absent));
        assert!(!left.is_all_gt(&absent));
        assert!(!left.is_any_gt(&Coins(vec![c("utia", 0)])));
    }
}
