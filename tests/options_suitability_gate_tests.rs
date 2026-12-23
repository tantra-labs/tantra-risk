//! Tests for the small-capital options suitability gate (gap 0016).

mod support;

use chrono::{DateTime, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use tantra_core::{Currency, Money, SuitabilityReasonCode, SuitabilityVerdict};
use tantra_risk::{
    OptionsRiskProfile, OptionsSuitabilityError, OptionsSuitabilityInput, OptionsSuitabilityLimits,
    RiskEngine, RiskRefusal, evaluate_options_suitability,
};

fn inr(v: i64) -> Money {
    Money::inr(Decimal::from(v))
}

fn uc2() -> OptionsSuitabilityInput {
    OptionsSuitabilityInput {
        available_capital: inr(10_000),
        profile: OptionsRiskProfile::DefinedRiskSpread,
        required_premium_or_margin: inr(6_000),
        premium_notional: inr(2_000),
        round_trip_fees: inr(80),
        max_loss: Some(inr(2_080)),
        breakeven_move_pct: Some(Decimal::ONE),
        iv_expected_move_1sigma_pct: Some(Decimal::ONE),
        theta_per_day: inr(-10),
    }
}

fn codes(v: &SuitabilityVerdict) -> Vec<SuitabilityReasonCode> {
    match v {
        SuitabilityVerdict::Suitable => vec![],
        SuitabilityVerdict::Conditional { warnings } => warnings.iter().map(|r| r.code).collect(),
        SuitabilityVerdict::Refused { reasons } => reasons.iter().map(|r| r.code).collect(),
    }
}

fn eval(i: &OptionsSuitabilityInput) -> SuitabilityVerdict {
    evaluate_options_suitability(i, &OptionsSuitabilityLimits::default())
        .unwrap()
        .verdict()
        .clone()
}

fn ts() -> DateTime<Utc> {
    "2026-11-28T00:00:00Z".parse::<DateTime<Utc>>().unwrap()
}

#[test]
fn uc2_is_suitable() {
    assert!(eval(&uc2()).is_suitable());
}

#[test]
fn lot_cost_and_margin_exceed_capital() {
    let mut i = uc2();
    i.profile = OptionsRiskProfile::LongPremium;
    i.required_premium_or_margin = inr(12_000);
    let v = eval(&i);
    assert!(v.is_refused());
    assert!(codes(&v).contains(&SuitabilityReasonCode::LotCostExceedsCapital));
    i.profile = OptionsRiskProfile::DefinedRiskSpread;
    assert!(codes(&eval(&i)).contains(&SuitabilityReasonCode::MarginExceedsCapital));
}

#[test]
fn high_fee_drag_refused() {
    let mut i = uc2();
    i.profile = OptionsRiskProfile::LongPremium;
    i.required_premium_or_margin = inr(500);
    i.premium_notional = inr(500);
    i.round_trip_fees = inr(60);
    i.max_loss = Some(inr(560));
    let v = eval(&i);
    assert!(v.is_refused());
    assert!(codes(&v).contains(&SuitabilityReasonCode::FeeDragExcessive));
}

#[test]
fn naked_short_policy() {
    let mut i = uc2();
    i.profile = OptionsRiskProfile::UndefinedRiskShort;
    let v = eval(&i);
    assert!(v.is_refused());
    assert!(codes(&v).contains(&SuitabilityReasonCode::UndefinedRisk));
    let limits = OptionsSuitabilityLimits {
        allow_undefined_risk_shorts: true,
        ..Default::default()
    };
    let v = evaluate_options_suitability(&i, &limits)
        .unwrap()
        .verdict()
        .clone();
    assert!(!v.is_refused());
    assert!(matches!(v, SuitabilityVerdict::Conditional { .. }));
    assert!(codes(&v).contains(&SuitabilityReasonCode::UndefinedRisk));
}

#[test]
fn breakeven_ratio_thresholds() {
    let mut i = uc2();
    i.breakeven_move_pct = Some(Decimal::new(15, 1));
    let v = eval(&i);
    assert!(matches!(v, SuitabilityVerdict::Conditional { .. }));
    assert!(codes(&v).contains(&SuitabilityReasonCode::BreakevenBeyondExpectedMove));
    i.breakeven_move_pct = Some(Decimal::new(25, 1));
    let v = eval(&i);
    assert!(v.is_refused());
    assert!(codes(&v).contains(&SuitabilityReasonCode::BreakevenBeyondExpectedMove));
}

#[test]
fn missing_reference_data_refused() {
    let mut i = uc2();
    i.iv_expected_move_1sigma_pct = None;
    assert!(codes(&eval(&i)).contains(&SuitabilityReasonCode::ReferenceDataUnavailable));
    let mut i = uc2();
    i.profile = OptionsRiskProfile::LongPremium;
    i.required_premium_or_margin = inr(2_000);
    i.max_loss = None;
    let v = eval(&i);
    assert!(v.is_refused());
    assert!(codes(&v).contains(&SuitabilityReasonCode::ReferenceDataUnavailable));
}

#[test]
fn max_loss_budget() {
    let mut i = uc2();
    i.max_loss = Some(inr(3_000));
    assert!(codes(&eval(&i)).contains(&SuitabilityReasonCode::MaxLossExceedsBudget));
}

#[test]
fn zero_capital_refused() {
    let mut i = uc2();
    i.available_capital = inr(0);
    i.required_premium_or_margin = inr(0);
    let v = eval(&i);
    assert!(v.is_refused());
    assert!(codes(&v).contains(&SuitabilityReasonCode::InsufficientCapital));
}

#[test]
fn malformed_input_and_limits_are_errors() {
    let mut i = uc2();
    i.round_trip_fees = Money::new(Decimal::from(80), Currency::Usd);
    assert!(matches!(
        evaluate_options_suitability(&i, &OptionsSuitabilityLimits::default()),
        Err(OptionsSuitabilityError::InvalidInput(_))
    ));
    let limits = OptionsSuitabilityLimits {
        breakeven_to_1sigma_warn_ratio: Decimal::from(3),
        ..Default::default()
    };
    assert!(matches!(
        evaluate_options_suitability(&uc2(), &limits),
        Err(OptionsSuitabilityError::InvalidLimits(_))
    ));
}

#[test]
fn engine_wrapper() {
    let limits = OptionsSuitabilityLimits::default();
    let mut engine = RiskEngine::default();
    assert!(
        engine
            .check_options_suitability(&uc2(), &limits, chrono::Utc::now())
            .is_ok()
    );
    assert_eq!(engine.total_refusals(), 0);

    let mut bad = uc2();
    bad.profile = OptionsRiskProfile::LongPremium;
    bad.required_premium_or_margin = inr(500);
    bad.premium_notional = inr(500);
    bad.round_trip_fees = inr(60);
    bad.max_loss = Some(inr(560));
    let r = engine
        .check_options_suitability(&bad, &limits, chrono::Utc::now())
        .unwrap_err();
    assert!(matches!(r, RiskRefusal::OptionsSuitabilityRefused { .. }));
    assert_eq!(engine.total_refusals(), 1);

    let mut e2 = RiskEngine::default();
    e2.halt_global("x", ts());
    assert!(matches!(
        e2.check_options_suitability(&uc2(), &limits, chrono::Utc::now()),
        Err(RiskRefusal::GlobalHalted { .. })
    ));
    let mut e3 = RiskEngine::default();
    let _ = e3.set_reduce_only_by(&support::op(), Utc::now());
    assert!(matches!(
        e3.check_options_suitability(&uc2(), &limits, chrono::Utc::now()),
        Err(RiskRefusal::ReduceOnlyViolation { .. })
    ));
}

#[test]
fn refusal_serde_roundtrip() {
    let mut i = uc2();
    i.iv_expected_move_1sigma_pct = None;
    let v = eval(&i);
    let SuitabilityVerdict::Refused { reasons } = v else {
        panic!("expected refused");
    };
    let r = RiskRefusal::OptionsSuitabilityRefused { reasons };
    let json = serde_json::to_string(&r).unwrap();
    let back: RiskRefusal = serde_json::from_str(&json).unwrap();
    assert_eq!(r, back);
    assert_eq!(r.rule(), "options_suitability_refused");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn prop_never_panics_and_capital_respected(
        capital in 0i64..100_000, required in 0i64..200_000, premium in 0i64..50_000,
        fees in 0i64..5_000, max_loss in 0i64..100_000, be in 0i64..20, iv in 0i64..20,
    ) {
        let mut i = uc2();
        i.available_capital = inr(capital);
        i.required_premium_or_margin = inr(required);
        i.premium_notional = inr(premium);
        i.round_trip_fees = inr(fees);
        i.max_loss = Some(inr(max_loss));
        i.breakeven_move_pct = Some(Decimal::from(be));
        i.iv_expected_move_1sigma_pct = Some(Decimal::from(iv));
        if let Ok(check) = evaluate_options_suitability(&i, &OptionsSuitabilityLimits::default()) {
            prop_assert!(check.verdict().validate().is_ok());
            if required > capital {
                prop_assert!(check.verdict().is_refused());
            }
        }
    }

    #[test]
    fn prop_fees_monotone(f1 in 0i64..2_000, extra in 0i64..2_000) {
        let mut i = uc2();
        i.round_trip_fees = inr(f1);
        let before = evaluate_options_suitability(&i, &OptionsSuitabilityLimits::default());
        i.round_trip_fees = inr(f1 + extra);
        let after = evaluate_options_suitability(&i, &OptionsSuitabilityLimits::default());
        if let (Ok(b), Ok(a)) = (before, after) {
            if b.verdict().is_refused() {
                prop_assert!(a.verdict().is_refused());
            }
        }
    }
}
