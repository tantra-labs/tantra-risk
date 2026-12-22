//! Gap 0011 phase A: read accessors, configuration setters and audited
//! reduce-only / scrip resume.

use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::{Exchange, InstrumentId, Price, PriceBand, Quantity};
use tantra_risk::{
    GlobalState, HaltCause, OperatorId, OtrConfig, RiskEngine, RiskLimits, StateScope,
};

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inst() -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, "INFY").unwrap()
}

fn engine() -> RiskEngine {
    RiskEngine::new(RiskLimits::default(), OtrConfig::default())
}

#[test]
fn accessors_reflect_setup() {
    let mut e = engine();
    assert_eq!(e.global_halt_cause(), None);
    assert_eq!(e.daily_loss_for_algo("a"), Decimal::ZERO);
    assert_eq!(e.algo_halt_cause("a"), None);
    assert!(e.market_circuit().is_none());
    assert!(!e.reduce_only_before_halt());
    assert_eq!(e.tracked_algo_count(), 0);
    assert_eq!(e.tracked_scrip_count(), 0);
    assert_eq!(e.price_band_count(), 0);
    let p = |s: &str| Price::from_rupees(s).unwrap();
    let band = PriceBand::try_new(p("90.00"), p("110.00"), p("100.00")).unwrap();
    e.set_price_band(inst(), band);
    assert_eq!(e.price_band(&inst()), Some(band));
    assert_eq!(e.price_band_count(), 1);
    e.halt_global_for_breach("x", now());
    assert_eq!(e.global_halt_cause(), Some(HaltCause::LimitBreach));
    let _ = (e.session_day(), e.algo_registry());
}

#[test]
fn config_setters_round_trip() {
    let mut e = engine();
    let mut limits = RiskLimits::default();
    limits.freeze_limits.clear();
    e.set_limits(limits);
    e.set_freeze_limit(inst(), Quantity::from_u64(500));
    assert_eq!(
        e.limits().freeze_limits.get(&inst()),
        Some(&Quantity::from_u64(500))
    );
    let cfg = OtrConfig {
        max_otr: Decimal::from(7),
        ..OtrConfig::default()
    };
    e.set_otr_config(cfg);
    assert_eq!(e.otr_config().max_otr, Decimal::from(7));
}

#[test]
fn service_operator_id() {
    assert_eq!(OperatorId::service("x").as_str(), "service:x");
}

#[test]
fn reduce_only_by_under_operator_halt() {
    let mut e = engine();
    e.halt_global("ops", now());
    let op = OperatorId::service("t");
    let c = e.set_reduce_only_by(&op, now());
    assert_eq!(c.scope, StateScope::Global);
    assert_eq!(c.to, "reduce_only");
    assert_eq!(c.reason, "set_reduce_only");
    assert!(matches!(e.global_state(), GlobalState::ReduceOnly));
}

#[test]
fn reduce_only_by_under_limit_halt_keeps_halt_then_lifts_to_reduce_only() {
    let mut e = engine();
    e.halt_global_for_breach("loss", now());
    let op = OperatorId::service("t");
    let c = e.set_reduce_only_by(&op, now());
    assert!(c.to.ends_with("(reduce_only when the limit halt lifts)"));
    assert!(matches!(e.global_state(), GlobalState::Halted { .. }));
    assert!(e.reduce_only_before_halt());
    let changes = e.resume_limit_halts_by(&op, now());
    assert_eq!(changes.len(), 1);
    assert!(matches!(e.global_state(), GlobalState::ReduceOnly));
}

#[test]
fn resume_scrip_by_records_scrip_scope() {
    let mut e = engine();
    let c = e.resume_scrip_by(&OperatorId::service("t"), &inst(), now());
    assert_eq!(c.scope, StateScope::Scrip(inst().to_string()));
    assert_eq!(c.from, "active");
    assert_eq!(c.to, "active");
    assert_eq!(c.reason, "resume_scrip");
}
