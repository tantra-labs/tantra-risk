//! After the daily-loss limit trips, an order the caller attests only reduces a held position
//! still passes. No other halt lets it through.
use tantra_core::AlgoId;

mod support;

use chrono::{DateTime, Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::*;
use tantra_risk::*;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 4, 5, 0, 0).unwrap()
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
fn a_closing_order_passes_the_global_loss_halt_and_an_opening_one_does_not() {
    let mut e = engine(None, Some(100));
    e.record_pnl("a1", Decimal::from(-100), now());
    assert!(e.check_order(&req("a1"), now()).is_err());
    assert!(e.global_state().is_halted());
    let halted = e.global_state().clone();
    for _ in 0..3 {
        assert!(e.check_order_reducing(&req("a1"), now()).is_ok());
    }
    assert_eq!(
        *e.global_state(),
        halted,
        "a closing order must not halt again"
    );
    assert!(matches!(
        e.check_order(&req("a2"), now()),
        Err(RiskRefusal::GlobalHalted { .. })
    ));
}

#[test]
fn a_closing_order_that_finds_the_breach_first_trips_the_halt_and_passes() {
    let mut e = engine(Some(50), Some(100));
    e.record_pnl("a1", Decimal::from(-100), now());
    assert!(e.check_order_reducing(&req("a1"), now()).is_ok());
    assert_eq!(e.global_halt_cause(), Some(HaltCause::DailyLoss));
    assert_eq!(e.algo_halt_cause("a1"), Some(HaltCause::DailyLoss));
    assert!(e.check_order(&req("a1"), now()).is_err());
}

#[test]
fn a_closing_order_passes_the_per_algo_loss_halt() {
    let mut e = engine(Some(100), None);
    e.record_pnl("a1", Decimal::from(-100), now());
    assert!(e.check_order(&req("a1"), now()).is_err());
    assert!(e.check_order_reducing(&req("a1"), now()).is_ok());
    assert!(e.algo_state("a1").unwrap().is_halted());
}

#[test]
fn operator_halts_refuse_closing_orders_even_after_a_loss() {
    let mut e = engine(Some(50), Some(100));
    e.record_pnl("a1", Decimal::from(-100), now());
    assert!(e.check_order(&req("a1"), now()).is_err());
    e.halt_algo(&AlgoId::new("a1"), "operator", now());
    assert!(matches!(
        e.check_order_reducing(&req("a1"), now()),
        Err(RiskRefusal::AlgoHalted { .. })
    ));
    e.halt_global("operator", now());
    assert!(matches!(
        e.check_order_reducing(&req("a1"), now()),
        Err(RiskRefusal::GlobalHalted { .. })
    ));
}

#[test]
fn an_order_to_trade_halt_refuses_closing_orders() {
    let mut e = engine(Some(100), None);
    e.halt_algo_for_breach(&AlgoId::new("a1"), "OTR breach", now());
    assert!(matches!(
        e.check_order_reducing(&req("a1"), now()),
        Err(RiskRefusal::AlgoHalted { .. })
    ));
}

#[test]
fn an_order_to_trade_halt_still_refuses_closing_orders_once_the_loss_is_over_the_limit() {
    let mut e = engine(Some(100), Some(1_000));
    e.halt_algo_for_breach(&AlgoId::new("a1"), "OTR breach", now());
    e.record_pnl("a1", Decimal::from(-150), now());
    let later = now() + Duration::hours(1);
    assert!(matches!(
        e.check_order_reducing(&req("a1"), later),
        Err(RiskRefusal::AlgoHalted { .. })
    ));
    assert_eq!(e.algo_halt_cause("a1"), Some(HaltCause::LimitBreach));
}

#[test]
fn a_restore_never_turns_a_stricter_halt_into_a_loss_halt() {
    let mut loss = engine(Some(50), Some(100));
    loss.record_pnl("a1", Decimal::from(-100), now());
    let _ = loss.check_order_reducing(&req("a1"), now());
    let snap = loss.snapshot(now());
    assert_eq!(snap.algo_halt_causes["a1"], HaltCause::DailyLoss);

    let mut e = engine(Some(50), Some(100));
    e.halt_algo_for_breach(&AlgoId::new("a1"), "OTR breach", now());
    e.restore_restrictive(&snap, RestoreScope::Full).unwrap();
    assert_eq!(e.algo_halt_cause("a1"), Some(HaltCause::LimitBreach));
    assert_eq!(e.global_halt_cause(), Some(HaltCause::DailyLoss));
}

#[test]
fn the_fast_path_stays_refused_over_the_loss_limit() {
    let inst = InstrumentId::try_new(Exchange::Nse, "INFY").unwrap();
    let mut e = engine(None, Some(100));
    e.record_pnl("a1", Decimal::from(-100), now());
    for _ in 0..2 {
        assert!(
            e.check_order_fast(
                "a1",
                &inst,
                OrderSide::Sell,
                Quantity::from_u64(1),
                None,
                now()
            )
            .is_err()
        );
    }
}

#[test]
fn the_cooldown_does_not_lift_a_loss_halt() {
    let limits = RiskLimits {
        max_daily_loss_per_algo: Some(Decimal::from(100)),
        ..RiskLimits::default()
    };
    let otr = OtrConfig {
        halt_cooldown_ms: 1_000,
        ..OtrConfig::default()
    };
    let mut e = RiskEngine::new(limits, otr);
    support::register(&mut e, "a1");
    e.record_pnl("a1", Decimal::from(-100), now());
    assert!(e.check_order(&req("a1"), now()).is_err());
    assert!(matches!(
        e.check_order(&req("a1"), now() + Duration::seconds(60)),
        Err(RiskRefusal::AlgoHalted { .. })
    ));
}

#[test]
fn other_rules_still_apply_to_closing_orders() {
    let mut e = engine(None, Some(100));
    e.record_pnl("a1", Decimal::from(-100), now());
    assert!(e.check_order(&req("a1"), now()).is_err());
    assert!(matches!(
        e.check_order_reducing(&req("unknown"), now()),
        Err(RiskRefusal::AlgoNotRegistered { .. })
    ));
    e.trigger_market_circuit("NIFTY 50", 20, None, now());
    assert!(matches!(
        e.check_order_reducing(&req("a1"), now()),
        Err(RiskRefusal::MarketCircuitHalt { .. })
    ));
}

#[test]
fn a_restored_loss_halt_still_lets_positions_close() {
    let mut e = engine(Some(50), Some(100));
    e.record_pnl("a1", Decimal::from(-100), now());
    assert!(e.check_order(&req("a1"), now()).is_err());
    let snap = e.snapshot(now());
    let mut fresh = engine(Some(50), Some(100));
    fresh
        .restore_restrictive(&snap, snap.scope_at(now()))
        .unwrap();
    assert!(fresh.check_order(&req("a1"), now()).is_err());
    assert!(fresh.check_order_reducing(&req("a1"), now()).is_ok());
}

#[test]
fn the_cooldown_never_lifts_an_operator_halt() {
    let otr = OtrConfig {
        halt_cooldown_ms: 1_000,
        ..OtrConfig::default()
    };
    let mut e = RiskEngine::new(RiskLimits::default(), otr);
    support::register(&mut e, "a1");
    e.halt_algo(&AlgoId::new("a1"), "operator", now());
    assert!(matches!(
        e.check_order(&req("a1"), now() + Duration::seconds(60)),
        Err(RiskRefusal::AlgoHalted { .. })
    ));
    assert!(e.algo_state("a1").unwrap().is_halted());
}
