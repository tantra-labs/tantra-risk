//! Gap 0021: position concentration takes a 0..1 fraction; the legacy percent form
//! behaves identically and conflicting or out-of-range values fail validation.

use chrono::Utc;
use rust_decimal::Decimal;
use tantra_core::{Exchange, InstrumentId};
use tantra_risk::{OtrConfig, RiskEngine, RiskLimits, RiskRefusal};

fn inst() -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, "INFY").unwrap()
}

#[allow(clippy::result_large_err)]
fn run(limits: RiskLimits, value: i64) -> Result<(), RiskRefusal> {
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    e.check_position_concentration(
        &inst(),
        Decimal::from(value),
        Decimal::from(1000),
        Utc::now(),
    )
}

fn fraction() -> RiskLimits {
    RiskLimits {
        max_position_concentration: Some(Decimal::new(10, 2)),
        ..Default::default()
    }
}

fn legacy() -> RiskLimits {
    RiskLimits {
        max_position_concentration_pct: Some(Decimal::from(10)),
        ..Default::default()
    }
}

#[test]
fn fraction_and_legacy_pct_behave_identically() {
    for limits in [fraction(), legacy()] {
        assert!(run(limits.clone(), 100).is_ok());
        assert!(matches!(
            run(limits, 101),
            Err(RiskRefusal::PositionConcentrationExceeded { max_pct, .. })
                if max_pct == Decimal::from(10)
        ));
    }
}

#[test]
fn out_of_range_fraction_is_invalid() {
    let bad = RiskLimits {
        max_position_concentration: Some(Decimal::from(10)),
        ..Default::default()
    };
    assert!(!bad.is_valid());
    assert!(fraction().is_valid());
    assert!(legacy().is_valid());
}

#[test]
fn conflicting_fraction_and_pct_are_invalid() {
    let conflict = RiskLimits {
        max_position_concentration: Some(Decimal::new(10, 2)),
        max_position_concentration_pct: Some(Decimal::from(20)),
        ..Default::default()
    };
    assert!(!conflict.is_valid());
    let agree = RiskLimits {
        max_position_concentration: Some(Decimal::new(10, 2)),
        max_position_concentration_pct: Some(Decimal::from(10)),
        ..Default::default()
    };
    assert!(agree.is_valid());
}
