//! Small-capital options suitability gate (tantra-risk gap 0016, plan 0004 Phase A).
//! Pure, zero-I/O, zero-clock, fail-closed.

use rust_decimal::Decimal;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tantra_core::options_suitability::{fee_drag_bps, pct_of};
use tantra_core::{
    Money, OptionsCapitalCheck, OptionsCapitalCheckParts, SuitabilityReason, SuitabilityReasonCode,
    SuitabilityVerdict,
};

use crate::error::RiskError;

/// Risk shape of the options candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OptionsRiskProfile {
    /// Long call/put: debit paid is the required capital; max loss = premium + fees.
    LongPremium,
    /// Defined-risk spread (vertical, iron condor...): margin-backed, bounded max loss.
    DefinedRiskSpread,
    /// Naked short / undefined downside.
    UndefinedRiskShort,
}

/// Input to the options suitability gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OptionsSuitabilityInput {
    /// Capital available to the candidate.
    pub available_capital: Money,
    /// Risk shape of the candidate.
    pub profile: OptionsRiskProfile,
    /// Lot cost (long) or SPAN+exposure margin (spread/short), supplied by the caller.
    pub required_premium_or_margin: Money,
    /// Absolute net premium paid or received; fee-drag-of-premium denominator.
    pub premium_notional: Money,
    /// Round-trip statutory + brokerage charges, supplied by the caller.
    pub round_trip_fees: Money,
    /// Bounded max loss (non-negative magnitude); `None` when unknown/undefined.
    pub max_loss: Option<Money>,
    /// Underlying move (%) needed to break even; `None` = unavailable.
    pub breakeven_move_pct: Option<Decimal>,
    /// IV-implied 1-sigma expected move to expiry (%); `None` = unavailable.
    pub iv_expected_move_1sigma_pct: Option<Decimal>,
    /// Theta per day (any sign), carried into the check.
    pub theta_per_day: Money,
}

/// Tunable limits for the options suitability gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OptionsSuitabilityLimits {
    /// Maximum round-trip fees as basis points of available capital.
    pub max_fee_drag_bps_of_capital: Decimal,
    /// Maximum round-trip fees as basis points of premium notional.
    pub max_fee_drag_bps_of_premium: Decimal,
    /// Maximum single-trade loss as percent of capital.
    pub max_single_trade_loss_pct: Decimal,
    /// Whether naked shorts are allowed (with a warning).
    pub allow_undefined_risk_shorts: bool,
    /// Breakeven / 1-sigma ratio above which a warning is raised.
    pub breakeven_to_1sigma_warn_ratio: Decimal,
    /// Breakeven / 1-sigma ratio above which the candidate is refused.
    pub breakeven_to_1sigma_refuse_ratio: Decimal,
}

impl Default for OptionsSuitabilityLimits {
    fn default() -> Self {
        Self {
            max_fee_drag_bps_of_capital: Decimal::new(150, 0),
            max_fee_drag_bps_of_premium: Decimal::new(500, 0),
            max_single_trade_loss_pct: Decimal::new(25, 0),
            allow_undefined_risk_shorts: false,
            breakeven_to_1sigma_warn_ratio: Decimal::new(125, 2),
            breakeven_to_1sigma_refuse_ratio: Decimal::new(2, 0),
        }
    }
}

impl OptionsSuitabilityLimits {
    /// Validates: all non-negative; `warn_ratio > 0`; `warn_ratio <= refuse_ratio`.
    pub fn validate(&self) -> Result<(), RiskError> {
        let zero = Decimal::ZERO;
        if self.max_fee_drag_bps_of_capital < zero
            || self.max_fee_drag_bps_of_premium < zero
            || self.max_single_trade_loss_pct < zero
            || self.breakeven_to_1sigma_warn_ratio < zero
            || self.breakeven_to_1sigma_refuse_ratio < zero
        {
            return Err(RiskError::InvalidConfiguration(
                "options suitability limits must be non-negative".to_string(),
            ));
        }
        if self.breakeven_to_1sigma_warn_ratio <= zero {
            return Err(RiskError::InvalidConfiguration(
                "breakeven_to_1sigma_warn_ratio must be positive".to_string(),
            ));
        }
        if self.breakeven_to_1sigma_warn_ratio > self.breakeven_to_1sigma_refuse_ratio {
            return Err(RiskError::InvalidConfiguration(
                "breakeven_to_1sigma_warn_ratio must be <= refuse ratio".to_string(),
            ));
        }
        Ok(())
    }
}

/// Typed failure of the pure gate (malformed input, not a suitability judgement).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OptionsSuitabilityError {
    /// The input was malformed (currency mismatch, negative amount, overflow).
    #[error("invalid options suitability input: {0}")]
    InvalidInput(String),
    /// The limits were invalid.
    #[error("invalid options suitability limits: {0}")]
    InvalidLimits(String),
}

fn reason(code: SuitabilityReasonCode, detail: String) -> SuitabilityReason {
    SuitabilityReason { code, detail }
}

fn bad(msg: &str) -> OptionsSuitabilityError {
    OptionsSuitabilityError::InvalidInput(msg.to_string())
}

/// Evaluates an options candidate against small-capital suitability limits.
///
/// Collects every refusal reason and warning; any refusal yields a `Refused`
/// verdict, otherwise any warning yields `Conditional`, else `Suitable`.
pub fn evaluate_options_suitability(
    input: &OptionsSuitabilityInput,
    limits: &OptionsSuitabilityLimits,
) -> Result<OptionsCapitalCheck, OptionsSuitabilityError> {
    use SuitabilityReasonCode as C;

    limits
        .validate()
        .map_err(|e| OptionsSuitabilityError::InvalidLimits(e.to_string()))?;

    let ccy = input.available_capital.currency();
    let mut monies: Vec<(&str, Money)> = vec![
        (
            "required_premium_or_margin",
            input.required_premium_or_margin,
        ),
        ("premium_notional", input.premium_notional),
        ("round_trip_fees", input.round_trip_fees),
        ("theta_per_day", input.theta_per_day),
    ];
    if let Some(m) = input.max_loss {
        monies.push(("max_loss", m));
    }
    for (name, m) in &monies {
        if m.currency() != ccy {
            return Err(OptionsSuitabilityError::InvalidInput(format!(
                "currency mismatch on {name}"
            )));
        }
    }
    let zero = Decimal::ZERO;
    let capital = input.available_capital.amount();
    let required = input.required_premium_or_margin.amount();
    let premium = input.premium_notional.amount();
    let fees = input.round_trip_fees.amount();
    if capital < zero
        || required < zero
        || premium < zero
        || fees < zero
        || input.max_loss.is_some_and(|m| m.amount() < zero)
        || input.breakeven_move_pct.is_some_and(|v| v < zero)
        || input.iv_expected_move_1sigma_pct.is_some_and(|v| v < zero)
    {
        return Err(bad("negative amount or percentage"));
    }

    let mut refusals: Vec<SuitabilityReason> = Vec::new();
    let mut warnings: Vec<SuitabilityReason> = Vec::new();

    // 2. Capital.
    if capital <= zero {
        refusals.push(reason(
            C::InsufficientCapital,
            format!("available capital {capital} is not positive"),
        ));
    } else if required > capital {
        let code = if input.profile == OptionsRiskProfile::LongPremium {
            C::LotCostExceedsCapital
        } else {
            C::MarginExceedsCapital
        };
        refusals.push(reason(
            code,
            format!("required {required} exceeds available capital {capital}"),
        ));
    }

    // 3. Undefined risk / unknown max loss.
    match input.profile {
        OptionsRiskProfile::UndefinedRiskShort => {
            if limits.allow_undefined_risk_shorts {
                warnings.push(reason(
                    C::UndefinedRisk,
                    "undefined-risk short position; loss is unbounded".to_string(),
                ));
            } else {
                refusals.push(reason(
                    C::UndefinedRisk,
                    "undefined-risk short positions are not allowed".to_string(),
                ));
            }
        }
        OptionsRiskProfile::LongPremium | OptionsRiskProfile::DefinedRiskSpread => {
            if input.max_loss.is_none() {
                refusals.push(reason(
                    C::ReferenceDataUnavailable,
                    "max loss unknown".to_string(),
                ));
            }
        }
    }

    // 4. Effective max loss.
    let max_loss = input.max_loss.unwrap_or(input.required_premium_or_margin);
    let max_loss_amt = max_loss.amount();
    let max_loss_pct = if capital > zero {
        pct_of(max_loss, input.available_capital)
            .map_err(|e| OptionsSuitabilityError::InvalidInput(e.to_string()))?
    } else {
        zero
    };
    if capital > zero && max_loss_pct > limits.max_single_trade_loss_pct {
        refusals.push(reason(
            C::MaxLossExceedsBudget,
            format!(
                "max loss {max_loss_amt} is {max_loss_pct}% of capital, above {}%",
                limits.max_single_trade_loss_pct
            ),
        ));
    }

    // 5. Fee drag.
    let mut drag_prem = zero;
    if premium > zero {
        drag_prem = fee_drag_bps(input.round_trip_fees, input.premium_notional)
            .map_err(|e| OptionsSuitabilityError::InvalidInput(e.to_string()))?;
        if drag_prem > limits.max_fee_drag_bps_of_premium {
            refusals.push(reason(
                C::FeeDragExcessive,
                format!(
                    "fees {fees} are {drag_prem} bps of premium, above {} bps",
                    limits.max_fee_drag_bps_of_premium
                ),
            ));
        }
    } else if fees > zero {
        refusals.push(reason(
            C::FeeDragExcessive,
            format!("fees {fees} on zero premium"),
        ));
    }
    if capital > zero {
        let drag_cap = fee_drag_bps(input.round_trip_fees, input.available_capital)
            .map_err(|e| OptionsSuitabilityError::InvalidInput(e.to_string()))?;
        if drag_cap > limits.max_fee_drag_bps_of_capital {
            refusals.push(reason(
                C::FeeDragExcessive,
                format!(
                    "fees {fees} are {drag_cap} bps of capital, above {} bps",
                    limits.max_fee_drag_bps_of_capital
                ),
            ));
        }
    }

    // 6. Breakeven vs IV expected move.
    match (input.breakeven_move_pct, input.iv_expected_move_1sigma_pct) {
        (Some(be), Some(iv)) => {
            if iv == zero {
                if be > zero {
                    refusals.push(reason(
                        C::BreakevenBeyondExpectedMove,
                        format!("breakeven move {be}% with zero expected move"),
                    ));
                }
            } else {
                let ratio = be
                    .checked_div(iv)
                    .ok_or_else(|| bad("breakeven ratio overflow"))?;
                if ratio > limits.breakeven_to_1sigma_refuse_ratio {
                    refusals.push(reason(
                        C::BreakevenBeyondExpectedMove,
                        format!(
                            "breakeven {be}% is {ratio}x the 1-sigma move {iv}%, above {}x",
                            limits.breakeven_to_1sigma_refuse_ratio
                        ),
                    ));
                } else if ratio > limits.breakeven_to_1sigma_warn_ratio {
                    warnings.push(reason(
                        C::BreakevenBeyondExpectedMove,
                        format!(
                            "breakeven {be}% is {ratio}x the 1-sigma move {iv}%, above {}x",
                            limits.breakeven_to_1sigma_warn_ratio
                        ),
                    ));
                }
            }
        }
        (be, iv) => {
            let missing = match (be.is_none(), iv.is_none()) {
                (true, true) => "breakeven_move_pct and iv_expected_move_1sigma_pct",
                (true, false) => "breakeven_move_pct",
                _ => "iv_expected_move_1sigma_pct",
            };
            refusals.push(reason(
                C::ReferenceDataUnavailable,
                format!("{missing} unavailable"),
            ));
        }
    }

    // 7. Verdict.
    let verdict = if !refusals.is_empty() {
        SuitabilityVerdict::Refused { reasons: refusals }
    } else if !warnings.is_empty() {
        SuitabilityVerdict::Conditional { warnings }
    } else {
        SuitabilityVerdict::Suitable
    };

    // 8. Build the check.
    OptionsCapitalCheck::try_new(OptionsCapitalCheckParts {
        available_capital: input.available_capital,
        required_premium_or_margin: input.required_premium_or_margin,
        round_trip_fees: input.round_trip_fees,
        fee_drag_bps: drag_prem,
        max_loss,
        max_loss_pct_of_capital: max_loss_pct,
        breakeven_move_pct: input.breakeven_move_pct.unwrap_or(zero),
        iv_expected_move_1sigma_pct: input.iv_expected_move_1sigma_pct.unwrap_or(zero),
        theta_per_day: input.theta_per_day,
        verdict,
        // Optional display fields added by tantra-core gap 0013; the gate has no
        // lot or margin-component inputs, so they stay unset.
        lot_size: None,
        lot_cost: None,
        span_margin: None,
        exposure_margin: None,
        spread_hedge_benefit: None,
    })
    .map_err(|e| OptionsSuitabilityError::InvalidInput(e.to_string()))
}
