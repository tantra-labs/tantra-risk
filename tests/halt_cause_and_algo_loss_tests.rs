use tantra_core::AlgoId;
mod support;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::*;
use tantra_risk::*;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 4, 5, 0, 0).unwrap()
}

fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
}

fn req(algo: &str) -> OrderRequest {
    OrderRequest::with_id(
        uuid::Uuid::from_u128(1),
        InstrumentId::try_new(Exchange::Nse, "INFY").unwrap(),
        OrderSide::Buy,
        OrderType::Market,
        Quantity::from_u64(10),
        algo,
    )
}

fn engine(per_algo: Option<i64>, global: Option<i64>) -> RiskEngine {
    let limits = RiskLimits {
        max_daily_loss_per_algo: per_algo.map(Decimal::from),
        max_daily_loss: global.map(Decimal::from),
        ..RiskLimits::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, "a1");
    support::register(&mut e, "a2");
    e
}

#[test]
fn per_algo_loss_halts_only_that_algo() {
    let mut e = engine(Some(100), None);
    e.record_pnl("a1", Decimal::from(-150), now());
    assert!(matches!(
        e.check_order(&req("a1"), now()),
        Err(RiskRefusal::DailyLossExceeded { .. })
    ));
    assert!(e.algo_state("a1").unwrap().is_halted());
    assert_eq!(e.algo_halt_cause("a1"), Some(HaltCause::DailyLoss));
    assert!(e.check_order(&req("a2"), now()).is_ok());
    assert!(e.global_state().is_active());
}

#[test]
fn global_breach_is_limit_halt_resumed_by_rollover_operator_survives() {
    let mut e = engine(None, Some(100));
    e.roll_session(day(4));
    e.record_realized_loss(Decimal::from(200));
    assert!(e.check_order(&req("a1"), now()).is_err());
    assert_eq!(e.global_halt_cause(), Some(HaltCause::DailyLoss));
    assert!(e.roll_session(day(5)));
    assert!(e.global_state().is_active());
    assert_eq!(e.global_halt_cause(), None);

    e.halt_global("operator", now());
    assert_eq!(e.global_halt_cause(), Some(HaltCause::Operator));
    assert!(e.roll_session(day(6)));
    assert!(e.global_state().is_halted());
}

#[test]
fn resume_limit_halts_keeps_operator_algo_halts() {
    let mut e = engine(None, None);
    e.halt_algo(&AlgoId::new("a1"), "manual", now());
    e.halt_algo_for_breach(&AlgoId::new("a2"), "breach", now());
    let _ = e.resume_limit_halts_by(&support::op(), now());
    assert!(e.algo_state("a1").unwrap().is_halted());
    assert!(!e.algo_state("a2").unwrap().is_halted());
    assert!(e.algo_halt_cause("a2").is_none());
}

#[test]
fn old_snapshot_json_restores() {
    let mut e = engine(None, None);
    e.record_pnl("a1", Decimal::from(-5), now() - chrono::Duration::days(1));
    e.roll_session(day(4));
    e.record_pnl("a1", Decimal::from(-5), now());
    let snap = e.snapshot(now());
    let mut v = serde_json::to_value(&snap).unwrap();
    let o = v.as_object_mut().unwrap();
    o.remove("daily_loss_by_algo");
    o.remove("session_day");
    let old: RiskSnapshot = serde_json::from_value(v).unwrap();
    let mut fresh = engine(None, None);
    fresh.restore_restrictive(&old, RestoreScope::Full).unwrap();
    assert_eq!(fresh.daily_loss(), Decimal::from(5));

    let mut fresh2 = engine(None, None);
    fresh2
        .restore_restrictive(&snap, RestoreScope::Full)
        .unwrap();
    assert_eq!(fresh2.daily_loss_for_algo("a1"), Decimal::from(5));
    assert_eq!(fresh2.session_day(), Some(day(4)));
}

#[test]
fn zero_per_algo_limit_invalid() {
    let l = RiskLimits {
        max_daily_loss_per_algo: Some(Decimal::ZERO),
        ..RiskLimits::default()
    };
    assert!(!l.is_valid());
}
