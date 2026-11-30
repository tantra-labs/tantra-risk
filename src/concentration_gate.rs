//! Portfolio single-scrip, underlying and sector accumulation gate (tantra-risk
//! gap 0017, plan 0004 Phase B). Pure, zero-I/O, fail-closed. Weights are
//! fractions of `total_equity` (0.25 = 25%), matching `sizing_gate`'s
//! `max_weight_pct` fraction convention.

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tantra_core::{InstrumentId, Money, Sector};

use crate::error::RiskError;
use crate::refusal::{ReferenceField, RiskRefusal};

/// One `(instrument, value)` entry of an [`InstrumentId`]-keyed map on the wire.
///
/// A struct key is not a JSON object key, so these maps cross JSON as
/// `[{"instrument": .., "value": ..}]` lists (tantra-ffi plan 0006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstrumentEntry<V> {
    /// Map key.
    pub instrument: InstrumentId,
    /// Map value.
    pub value: V,
}

/// `serde(with)` codec for `BTreeMap<InstrumentId, V>` as an entry list;
/// duplicate instruments are rejected.
mod instrument_entries {
    use std::collections::BTreeMap;

    use serde::de::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use tantra_core::InstrumentId;

    use super::InstrumentEntry;

    #[derive(Serialize)]
    struct EntryRef<'a, V> {
        instrument: &'a InstrumentId,
        value: &'a V,
    }

    pub(super) fn serialize<S: Serializer, V: Serialize>(
        map: &BTreeMap<InstrumentId, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            map.iter()
                .map(|(instrument, value)| EntryRef { instrument, value }),
        )
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<InstrumentId, V>, D::Error> {
        let entries = Vec::<InstrumentEntry<V>>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        for InstrumentEntry { instrument, value } in entries {
            if map.contains_key(&instrument) {
                return Err(D::Error::custom(format!(
                    "duplicate instrument entry: {instrument:?}"
                )));
            }
            map.insert(instrument, value);
        }
        Ok(map)
    }
}

/// Classification reference data for one instrument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstrumentClassification {
    /// Sector; required (fail-closed) when `max_sector_weight` is configured.
    pub sector: Option<Sector>,
    /// Underlying for derivatives (option/future to its cash/index underlying);
    /// `None` means the instrument is its own underlying.
    pub underlying: Option<InstrumentId>,
}

/// One proposed change in exposure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProposedExposure {
    /// Instrument being traded.
    pub instrument: InstrumentId,
    /// Signed change in market exposure (buy +, sell -; options: delta-adjusted notional).
    pub delta_value: Money,
}

/// Inputs to the concentration gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConcentrationInput {
    /// Held positions: signed current market value per instrument.
    #[serde(with = "instrument_entries")]
    #[schemars(with = "Vec<InstrumentEntry<Money>>")]
    pub holdings: BTreeMap<InstrumentId, Money>,
    /// Proposed exposure changes.
    pub proposed: Vec<ProposedExposure>,
    /// Classification reference data per instrument.
    #[serde(with = "instrument_entries")]
    #[schemars(with = "Vec<InstrumentEntry<InstrumentClassification>>")]
    pub classifications: BTreeMap<InstrumentId, InstrumentClassification>,
    /// Account equity (holdings + cash), the weight denominator; must be > 0.
    pub total_equity: Money,
}

/// Configured caps; `None` disables the corresponding check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConcentrationLimits {
    /// Maximum weight of any single instrument.
    pub max_single_instrument_weight: Option<Decimal>,
    /// Maximum weight of any sector.
    pub max_sector_weight: Option<Decimal>,
    /// Maximum aggregate weight of an underlying across cash and derivative legs.
    pub max_underlying_derivative_exposure: Option<Decimal>,
    /// Only set for plans declared diversified: minimum effective holdings N_eff = 1/HHI.
    pub min_effective_holdings_for_diversified_plan: Option<Decimal>,
}

impl ConcentrationLimits {
    /// Validates that weights are positive and the effective-holdings minimum is at least 1.
    pub fn validate(&self) -> Result<(), RiskError> {
        for (name, v) in [
            (
                "max_single_instrument_weight",
                self.max_single_instrument_weight,
            ),
            ("max_sector_weight", self.max_sector_weight),
            (
                "max_underlying_derivative_exposure",
                self.max_underlying_derivative_exposure,
            ),
        ] {
            if let Some(w) = v
                && w <= Decimal::ZERO
            {
                return Err(RiskError::InvalidConfiguration(format!(
                    "{name} must be > 0, got {w}"
                )));
            }
        }
        if let Some(m) = self.min_effective_holdings_for_diversified_plan
            && m < Decimal::ONE
        {
            return Err(RiskError::InvalidConfiguration(format!(
                "min_effective_holdings_for_diversified_plan must be >= 1, got {m}"
            )));
        }
        Ok(())
    }
}

/// Weight before and after the proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WeightChange {
    /// Weight (fraction of equity) before the proposal.
    pub pre_weight: Decimal,
    /// Weight (fraction of equity) after the proposal.
    pub post_weight: Decimal,
}

/// Pre/post weights of everything the proposal touches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConcentrationReport {
    /// Touched instruments (those in `proposed`).
    #[serde(with = "instrument_entries")]
    #[schemars(with = "Vec<InstrumentEntry<WeightChange>>")]
    pub instruments: BTreeMap<InstrumentId, WeightChange>,
    /// Touched underlyings.
    #[serde(with = "instrument_entries")]
    #[schemars(with = "Vec<InstrumentEntry<WeightChange>>")]
    pub underlyings: BTreeMap<InstrumentId, WeightChange>,
    /// Touched sectors (only populated when classification present).
    pub sectors: BTreeMap<Sector, WeightChange>,
    /// Effective holdings (1/HHI over instruments) before the proposal.
    pub pre_effective_holdings: Decimal,
    /// Effective holdings (1/HHI over instruments) after the proposal.
    pub post_effective_holdings: Decimal,
}

fn invalid(msg: impl Into<String>) -> RiskRefusal {
    RiskRefusal::InvalidOrder { error: msg.into() }
}

fn overflow() -> RiskRefusal {
    invalid("decimal overflow in concentration calculation")
}

/// Signed exposures keyed by instrument.
type Exposures = BTreeMap<InstrumentId, Decimal>;

fn group_exposure<K: Ord + Clone>(
    exposures: &Exposures,
    key_of: impl Fn(&InstrumentId) -> Option<K>,
) -> Result<BTreeMap<K, Decimal>, RiskRefusal> {
    let mut out: BTreeMap<K, Decimal> = BTreeMap::new();
    for (id, e) in exposures {
        if let Some(k) = key_of(id) {
            let slot = out.entry(k).or_insert(Decimal::ZERO);
            *slot = slot.checked_add(*e).ok_or_else(overflow)?;
        }
    }
    Ok(out)
}

fn weight(exposure: Decimal, equity: Decimal) -> Result<Decimal, RiskRefusal> {
    exposure.abs().checked_div(equity).ok_or_else(overflow)
}

fn effective_holdings(exposures: &Exposures) -> Result<Decimal, RiskRefusal> {
    let mut gross = Decimal::ZERO;
    for e in exposures.values() {
        gross = gross.checked_add(e.abs()).ok_or_else(overflow)?;
    }
    if gross.is_zero() {
        return Ok(Decimal::ZERO);
    }
    let mut hhi = Decimal::ZERO;
    for e in exposures.values() {
        let share = e.abs().checked_div(gross).ok_or_else(overflow)?;
        let sq = share.checked_mul(share).ok_or_else(overflow)?;
        hhi = hhi.checked_add(sq).ok_or_else(overflow)?;
    }
    Decimal::ONE
        .checked_div(hhi)
        .map(|n| n.round_dp(8))
        .ok_or_else(overflow)
}

fn gross(exposures: &Exposures) -> Decimal {
    exposures
        .values()
        .fold(Decimal::ZERO, |a, e| a.saturating_add(e.abs()))
}

/// Evaluates the concentration gate. Risk-reducing proposals (post weight not
/// above pre weight) are never refused for single/underlying/sector caps.
pub fn evaluate_concentration(
    input: &ConcentrationInput,
    limits: &ConcentrationLimits,
) -> Result<ConcentrationReport, RiskRefusal> {
    limits.validate().map_err(|e| invalid(e.to_string()))?;
    let currency = input.total_equity.currency();
    let all_money = input
        .holdings
        .values()
        .chain(input.proposed.iter().map(|p| &p.delta_value));
    for m in all_money {
        if m.currency() != currency {
            return Err(invalid(format!(
                "currency mismatch: expected {currency}, got {}",
                m.currency()
            )));
        }
    }
    let equity = input.total_equity.amount();
    if equity <= Decimal::ZERO {
        return Err(RiskRefusal::MissingReferenceData {
            instrument: None,
            field: ReferenceField::TotalEquity,
        });
    }

    let pre: Exposures = input
        .holdings
        .iter()
        .map(|(k, v)| (k.clone(), v.amount()))
        .collect();
    let mut post = pre.clone();
    for p in &input.proposed {
        let slot = post.entry(p.instrument.clone()).or_insert(Decimal::ZERO);
        *slot = slot
            .checked_add(p.delta_value.amount())
            .ok_or_else(overflow)?;
    }

    if limits.max_sector_weight.is_some() {
        for (id, e) in &post {
            let pre_e = pre.get(id).copied().unwrap_or(Decimal::ZERO);
            if e.is_zero() && pre_e.is_zero() {
                continue;
            }
            let has = input
                .classifications
                .get(id)
                .is_some_and(|c| c.sector.is_some());
            if !has {
                return Err(RiskRefusal::MissingReferenceData {
                    instrument: Some(id.clone()),
                    field: ReferenceField::SectorClassification,
                });
            }
        }
    }

    let underlying_of = |id: &InstrumentId| -> Option<InstrumentId> {
        Some(
            input
                .classifications
                .get(id)
                .and_then(|c| c.underlying.clone())
                .unwrap_or_else(|| id.clone()),
        )
    };
    let sector_of = |id: &InstrumentId| -> Option<Sector> {
        input.classifications.get(id).and_then(|c| c.sector.clone())
    };

    let pre_und = group_exposure(&pre, underlying_of)?;
    let post_und = group_exposure(&post, underlying_of)?;
    let pre_sec = group_exposure(&pre, sector_of)?;
    let post_sec = group_exposure(&post, sector_of)?;

    let touched: BTreeSet<&InstrumentId> = input.proposed.iter().map(|p| &p.instrument).collect();
    let zero = Decimal::ZERO;

    let mut instruments = BTreeMap::new();
    let mut underlyings = BTreeMap::new();
    let mut sectors = BTreeMap::new();
    for id in touched {
        instruments.insert(
            id.clone(),
            WeightChange {
                pre_weight: weight(pre.get(id).copied().unwrap_or(zero), equity)?,
                post_weight: weight(post.get(id).copied().unwrap_or(zero), equity)?,
            },
        );
        if let Some(u) = underlying_of(id) {
            underlyings.insert(
                u.clone(),
                WeightChange {
                    pre_weight: weight(pre_und.get(&u).copied().unwrap_or(zero), equity)?,
                    post_weight: weight(post_und.get(&u).copied().unwrap_or(zero), equity)?,
                },
            );
        }
        if let Some(s) = sector_of(id) {
            sectors.insert(
                s.clone(),
                WeightChange {
                    pre_weight: weight(pre_sec.get(&s).copied().unwrap_or(zero), equity)?,
                    post_weight: weight(post_sec.get(&s).copied().unwrap_or(zero), equity)?,
                },
            );
        }
    }

    let breach = |c: &WeightChange, cap: Option<Decimal>| -> Option<Decimal> {
        cap.filter(|cap| c.post_weight > *cap && c.post_weight > c.pre_weight)
    };
    for (id, c) in &instruments {
        if let Some(max_weight) = breach(c, limits.max_single_instrument_weight) {
            return Err(RiskRefusal::SingleScripConcentrationExceeded {
                instrument: id.clone(),
                pre_weight: c.pre_weight,
                post_weight: c.post_weight,
                max_weight,
            });
        }
    }
    for (id, c) in &underlyings {
        if let Some(max_weight) = breach(c, limits.max_underlying_derivative_exposure) {
            return Err(RiskRefusal::UnderlyingExposureExceeded {
                underlying: id.clone(),
                pre_weight: c.pre_weight,
                post_weight: c.post_weight,
                max_weight,
            });
        }
    }
    for (s, c) in &sectors {
        if let Some(max_weight) = breach(c, limits.max_sector_weight) {
            return Err(RiskRefusal::SectorConcentrationExceeded {
                sector: s.clone(),
                pre_weight: c.pre_weight,
                post_weight: c.post_weight,
                max_weight,
            });
        }
    }

    let pre_n = effective_holdings(&pre)?;
    let post_n = effective_holdings(&post)?;
    if let Some(min) = limits.min_effective_holdings_for_diversified_plan
        && post_n < min
        // An all-cash post-trade book (full exit) is risk-reducing, never refused.
        && !gross(&post).is_zero()
        && (gross(&pre).is_zero() || post_n < pre_n)
    {
        return Err(RiskRefusal::InsufficientDiversification {
            pre_effective_holdings: pre_n,
            post_effective_holdings: post_n,
            min_effective_holdings: min,
        });
    }

    Ok(ConcentrationReport {
        instruments,
        underlyings,
        sectors,
        pre_effective_holdings: pre_n,
        post_effective_holdings: post_n,
    })
}
