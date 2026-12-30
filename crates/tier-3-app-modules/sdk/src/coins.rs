//! `sdk.Coin` / `sdk.Coins`.
//!
//! Amounts are `math::Int` (256-bit bounded, exact Go semantics).

use std::fmt;

use celestia_proto::cosmos::base::v1beta1 as pb;
pub use cosmos_sdk_coins::{CoinTotals, integer};
pub use cosmos_sdk_types::coins::find;
use cosmos_sdk_types::{DenomRules, coins::CoinError};

use crate::error::{Result, sdk};

/// A coin amount (`math.Int`).
pub type Amount = math::Int;

/// Maps a math error to an ABCI error.
#[must_use]
pub fn math_err(e: math::MathError) -> crate::SdkError {
    sdk::invalid_coins(e.panic_message())
}

/// Go's panic from `math.Int.Add` (`Coin.Add`, `Coins.Add`) when a sum
/// exceeds 256 bits.
#[must_use]
pub fn add_panic(e: math::MathError) -> crate::SdkError {
    crate::error::go_panic(e.panic_message())
}

/// One coin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Coin {
    /// Denomination.
    pub denom: String,
    /// Amount.
    pub amount: Amount,
}

// All supported Celestia and upstream SDK releases use the standard
// pattern. This check also runs before any application has been selected.
const DENOMS: DenomRules = DenomRules::Standard;

/// `sdk.ValidateDenom`.
#[must_use]
pub fn is_valid_denom(d: &str) -> bool {
    DENOMS.validate(d).is_ok()
}

/// Go's recovered nil-pointer panic: a method of a nil `math.Int` (a coin
/// whose `amount` field was empty or absent) dereferences it.
fn nil_amount_panic() -> crate::SdkError {
    crate::error::go_panic("runtime error: invalid memory address or nil pointer dereference")
}

/// `coin.IsPositive()` on the coin as Go decoded it (`""` is a nil amount:
/// `Err` is Go's nil-pointer panic).
pub fn raw_is_positive(c: &pb::Coin) -> Result<bool> {
    if c.amount.is_empty() {
        return Err(nil_amount_panic());
    }
    Ok(Amount::parse(&c.amount).is_ok_and(|a| a.is_positive()))
}

/// `coin.IsNegative()` on the coin as Go decoded it (`Err`: the panic of a
/// nil amount).
pub fn raw_is_negative(c: &pb::Coin) -> Result<bool> {
    if c.amount.is_empty() {
        return Err(nil_amount_panic());
    }
    Ok(Amount::parse(&c.amount).is_ok_and(|a| a.is_negative()))
}

fn check_raw_coins(coins: &[pb::Coin]) -> std::result::Result<(), CoinError<'_, crate::SdkError>> {
    cosmos_sdk_types::coins::validate(
        crate::version::sdk_version(0),
        coins,
        |coin| &coin.denom,
        raw_is_positive,
    )
}

/// `sdk.Coins.Validate()` on raw messages. The outer error preserves
/// the recovered panic of a nil amount reached by the SDK.
pub fn raw_coins_validate(coins: &[pb::Coin]) -> Result<std::result::Result<(), String>> {
    match check_raw_coins(coins) {
        Ok(()) => Ok(Ok(())),
        Err(error) => error
            .into_message(|| raw_coins_string(&coins[..1]))
            .map(Err),
    }
}

/// `sdk.Coins.IsValid()` skips building the diagnostic string.
pub fn raw_coins_is_valid(coins: &[pb::Coin]) -> Result<bool> {
    match check_raw_coins(coins) {
        Ok(()) => Ok(true),
        Err(CoinError::Amount(e)) => Err(e),
        Err(_) => Ok(false),
    }
}

/// `sdk.Coins.String()` of coins as Go decoded them (`<nil>` for a nil
/// amount).
#[must_use]
pub fn raw_coins_string(coins: &[pb::Coin]) -> String {
    coins
        .iter()
        .map(|c| {
            let amount = if c.amount.is_empty() {
                "<nil>".to_owned()
            } else {
                Amount::parse(&c.amount).map_or_else(|_| c.amount.clone(), |a| a.to_string())
            };
            format!("{amount}{}", c.denom)
        })
        .collect::<Vec<_>>()
        .join(",")
}

impl Coin {
    /// Creates a coin.
    pub fn new(denom: impl Into<String>, amount: u64) -> Self {
        Self {
            denom: denom.into(),
            amount: Amount::from_u64(amount),
        }
    }

    /// Creates a coin from an [`Amount`].
    pub fn with_amount(denom: impl Into<String>, amount: Amount) -> Self {
        Self {
            denom: denom.into(),
            amount,
        }
    }

    /// Parses a proto coin.
    pub fn from_proto(c: &pb::Coin) -> Result<Self> {
        let amount = Amount::parse(&c.amount)
            .map_err(|_| sdk::invalid_coins(format!("invalid amount {}", c.amount)))?;
        Ok(Self {
            denom: c.denom.clone(),
            amount,
        })
    }

    /// To proto.
    #[must_use]
    pub fn to_proto(&self) -> pb::Coin {
        pb::Coin {
            denom: self.denom.clone(),
            amount: self.amount.to_string(),
        }
    }

    /// `Coin.IsValid`: valid denom and non-negative amount.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        is_valid_denom(&self.denom) && !self.amount.is_negative()
    }

    /// Zero amount.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.amount.is_zero()
    }
}

impl fmt::Display for Coin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.amount, self.denom)
    }
}

/// Sorted, de-duplicated, non-zero coins (`sdk.Coins`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Coins(pub Vec<Coin>);

impl From<CoinTotals> for Coins {
    fn from(totals: CoinTotals) -> Self {
        Self(
            totals
                .into_iter()
                .map(|(denom, amount)| Coin::with_amount(denom, amount))
                .collect(),
        )
    }
}

/// `sdk.NewCoins`: removes zero amounts, sorts, then panics on invalid
/// denominations, duplicates or non-positive amounts. This differs from
/// [`Coins::sanitized`], which returns an ordinary validation error.
pub fn new_coins_go(raw: &[pb::Coin]) -> Result<Coins> {
    if raw.iter().any(|c| c.amount.is_empty()) {
        return Err(nil_amount_panic());
    }
    let coins = Coins::from_proto(raw).map_err(|e| crate::error::go_panic(e.log))?;
    integer::new_coins(crate::version::sdk_version(0), coins.0, |c| {
        (&c.denom, &c.amount)
    })
    .map(Coins)
    .map_err(|e| crate::error::go_panic(e.to_string()))
}

impl Coins {
    /// Empty.
    #[must_use]
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// From proto coins as given (no sorting; use [`Self::is_valid`]).
    pub fn from_proto(cs: &[pb::Coin]) -> Result<Self> {
        Ok(Self(
            cs.iter().map(Coin::from_proto).collect::<Result<_>>()?,
        ))
    }

    /// `sdk.NewCoins`: sanitizes (drops zeros, sorts) and validates.
    pub fn sanitized(v: Vec<Coin>) -> Result<Self> {
        integer::new_coins(crate::version::sdk_version(0), v, |c| (&c.denom, &c.amount))
            .map(Self)
            .map_err(|e| sdk::invalid_coins(e.coins))
    }

    /// To proto.
    #[must_use]
    pub fn to_proto(&self) -> Vec<pb::Coin> {
        self.0.iter().map(Coin::to_proto).collect()
    }

    /// `Coins.IsValid`: strictly ascending denoms, all valid and positive.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        match self.0.len() {
            0 => true,
            1 => is_valid_denom(&self.0[0].denom) && self.0[0].amount.is_positive(),
            _ => {
                self.0
                    .iter()
                    .all(|c| is_valid_denom(&c.denom) && c.amount.is_positive())
                    && self.0.windows(2).all(|w| w[0].denom < w[1].denom)
            }
        }
    }

    /// Amount of `denom` (zero if absent).
    #[must_use]
    pub fn amount_of(&self, denom: &str) -> Amount {
        find(&self.0, denom, |c| &c.denom).map_or_else(Amount::zero, |c| c.amount.clone())
    }

    /// True when empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterates.
    pub fn iter(&self) -> std::slice::Iter<'_, Coin> {
        self.0.iter()
    }

    /// `Coins.Add` (both sorted): merged, zeros removed.
    pub fn add(&self, other: &Self) -> Result<Self> {
        integer::add(
            &self.0,
            &other.0,
            |c| (&c.denom, &c.amount),
            Coin::with_amount,
        )
        .map(Self)
        .map_err(|err| crate::error::go_panic(err.to_string()))
    }

    /// `Coins.SafeSub` normalizes the payment before subtracting it.
    pub fn safe_sub(&self, payment: &Self) -> Result<(Self, bool)> {
        integer::safe_sub(
            crate::version::sdk_version(0),
            &self.0,
            &payment.0,
            |c| (&c.denom, &c.amount),
            Coin::with_amount,
        )
        .map(|(diff, negative)| (Self(diff), negative))
        .map_err(|e| crate::error::go_panic(e.to_string()))
    }
}

impl<'a> IntoIterator for &'a Coins {
    type Item = &'a Coin;
    type IntoIter = std::slice::Iter<'a, Coin>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl fmt::Display for Coins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        f.write_str(&parts.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct NewCoinsVector {
        coins: Vec<pb::Coin>,
        result: String,
        panic: String,
    }

    /// Generated and checked by the pinned celestia-app v10.5.0 Go oracle.
    #[test]
    fn new_coins_matches_go_vectors() {
        let vectors: Vec<NewCoinsVector> = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../conformance/fixtures/new-coins.json"
        )))
        .expect("valid Go-generated NewCoins vectors");
        for vector in vectors {
            match new_coins_go(&vector.coins) {
                Ok(coins) => {
                    assert!(vector.panic.is_empty(), "expected panic: {}", vector.panic);
                    assert_eq!(coins.to_string(), vector.result);
                }
                Err(error) => {
                    assert!(vector.result.is_empty());
                    assert_eq!(error.code, 111_222);
                    assert_eq!(error.log, vector.panic);
                }
            }
        }
    }

    /// Found by the execution differential (`fuzz-diff exec`): Go validates
    /// the decoded coins as they are, and a nil amount panics once reached.
    // The legacy duplicate diagnostic applies only inside the v0.46 scope.
    #[test]
    fn nonadjacent_duplicates_follow_the_executing_sdk() -> Result<()> {
        let coin = |denom: &str, amount: &str| pb::Coin {
            denom: denom.into(),
            amount: amount.into(),
        };
        // A nil last amount would panic if reached. The earlier occurrence
        // changes v0.46's error text, while later SDKs compare neighbors.
        let list = [coin("atom", "1"), coin("utia", "2"), coin("atom", "")];
        let check = |expected: &str| -> Result<()> {
            assert_eq!(raw_coins_validate(&list)?, Err(expected.into()));
            assert!(!raw_coins_is_valid(&list)?);
            Ok(())
        };
        check("denomination atom is not sorted")?;
        {
            let _legacy = crate::version::SdkV046Scope::enter(2);
            check("duplicate denomination atom")?;
        }
        check("denomination atom is not sorted")
    }

    // An earlier invalid denomination prevents a nil-amount panic.
    #[test]
    fn raw_coins_like_go() {
        let c = |d: &str, a: &str| pb::Coin {
            denom: gostr::from_go_bytes(d.as_bytes()).into_owned(),
            amount: a.into(),
        };
        assert!(raw_coins_is_valid(&[]).unwrap_or(false));
        assert!(raw_coins_is_valid(&[c("atom", "1"), c("utia", "2")]).unwrap_or(false));
        // unsorted, zero, invalid denom: invalid (no panic)
        assert!(!raw_coins_is_valid(&[c("utia", "2"), c("atom", "1")]).unwrap_or(true));
        assert!(!raw_coins_is_valid(&[c("utia", "0")]).unwrap_or(true));
        assert!(!raw_coins_is_valid(&[c("u", "")]).unwrap_or(true));
        // nil amount reached: panic (ErrPanic)
        assert_eq!(
            raw_coins_is_valid(&[c("utia", "")]).map_err(|e| e.code),
            Err(111_222)
        );
        let bad = pb::Coin {
            denom: gostr::from_go_bytes(b"x\xff").into_owned(),
            amount: "007".into(),
        };
        assert_eq!(
            gostr::to_go_bytes(&raw_coins_string(&[c("utia", ""), bad])).as_ref(),
            b"<nil>utia,7x\xff"
        );
    }

    // Adding lists merges matching denominations and preserves SDK order.
    #[test]
    fn display_and_add() {
        let a = Coins(vec![Coin::new("atom", 1), Coin::new("utia", 5)]);
        let b = Coins(vec![Coin::new("utia", 2), Coin::new("zzz", 3)]);
        assert_eq!(a.add(&b).unwrap().to_string(), "1atom,7utia,3zzz");
        assert!(a.is_valid());
        assert!(!Coins(vec![Coin::new("utia", 1), Coin::new("atom", 1)]).is_valid());
        assert_eq!(Coins::new().to_string(), "");
    }

    // An IBC path is valid while short and digit-led denominations fail.
    #[test]
    fn denoms() {
        assert!(is_valid_denom("utia"));
        assert!(is_valid_denom(
            "ibc/27394FB092D2ECCD56123C74F36E4C1F926001CEADA9CA97EA622B25F41E5EB2"
        ));
        assert!(!is_valid_denom("u"));
        assert!(!is_valid_denom("1abc"));
    }
    // A duplicate on either side of the midpoint exposes which match Go returns.
    #[test]
    fn amount_of_selects_the_sdk_midpoint() {
        let middle = Coin::new("utia", 2);
        let raw = Coins(vec![
            Coin::new("utia", 1),
            middle.clone(),
            Coin::new("utia", 1),
        ]);
        assert_eq!(raw.amount_of("utia"), middle.amount);
        assert!(raw.amount_of("uatom").is_zero());
    }
    // Coins.Add groups repeated denominations and checks the left ordering first.
    #[test]
    fn add_groups_repeated_denominations_like_the_sdk() -> Result<()> {
        let left = Coins(vec![
            Coin::new("uatom", 1),
            Coin::new("uatom", 2),
            Coin::new("utia", 4),
        ]);
        let right = Coins(vec![Coin::new("uatom", 3), Coin::new("utia", 5)]);
        let total = left.add(&right)?;
        assert_eq!(
            total,
            Coins(vec![Coin::new("uatom", 6), Coin::new("utia", 9)])
        );
        let descending = Coins(vec![Coin::new("utia", 2), Coin::new("uatom", 1)]);
        let err = descending.add(&descending).unwrap_err();
        assert_eq!(err.log, "Coins (self) must be sorted");
        let err = left.add(&descending).unwrap_err();
        assert_eq!(err.log, "Wrong argument: coins must be sorted");
        Ok(())
    }
}
