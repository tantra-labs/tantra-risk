//! Self-rolling day: the gate rolls itself from the `now` of its entry points,
//! and a new day never relaxes anything an operator set.

mod support;

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tantra_core::*;
use tantra_risk::*;

/// 2026-12-04 10:30 IST.
fn today() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 4, 5, 0, 0).unwrap()
}

fn tomorrow() -> DateTime<Utc> {
    today() + Duration::days(1)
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

fn engine() -> RiskEngine {
    let limits = RiskLimits {
        max_daily_loss: Some(Decimal::from(100)),
        ..RiskLimits::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, "a1");
    e
}

#[derive(Debug, Default)]
struct Rec(Mutex<Vec<StateChange>>);

impl RiskObserver for Rec {
    fn on_state_change(&self, c: &StateChange) {
        self.0.lock().unwrap().push(c.clone());
    }
}

#[test]
fn loss_at_limit_halts_and_next_day_check_passes_without_explicit_roll() {
    let mut e = engine();
    assert!(e.check_order(&req("a1"), today()).is_ok());
    e.record_realized_loss(Decimal::from(100));
    assert!(matches!(
        e.check_order(&req("a1"), today()),
        Err(RiskRefusal::DailyLossExceeded { .. })
    ));
    assert!(e.global_state().is_halted());
    assert!(e.check_order(&req("a1"), tomorrow()).is_ok());
    assert_eq!(e.daily_loss(), Decimal::ZERO);
    assert_eq!(e.session_day(), Some(day(5)));
}

#[test]
fn ist_midnight_boundary() {
    let before = Utc.with_ymd_and_hms(2026, 12, 4, 18, 29, 59).unwrap();
    let at = Utc.with_ymd_and_hms(2026, 12, 4, 18, 30, 0).unwrap();
    let mut e = engine();
    assert!(!e.roll_to(before));
    assert!(!e.roll_to(before));
    assert_eq!(e.session_day(), Some(day(4)));
    assert!(e.roll_to(at));
    assert_eq!(e.session_day(), Some(day(5)));
    assert!(!e.roll_to(at));
}

#[test]
fn earlier_now_never_rolls_back_or_clears() {
    let mut e = engine();
    e.roll_to(today());
    assert!(e.roll_to(tomorrow()));
    e.record_realized_loss(Decimal::from(7));
    assert!(!e.roll_to(today()));
    assert_eq!(e.session_day(), Some(day(5)));
    assert_eq!(e.daily_loss(), Decimal::from(7));
    e.record_pnl("a1", Decimal::from(-3), today());
    assert_eq!(e.daily_loss(), Decimal::from(10));
}

#[test]
fn roll_session_to_an_earlier_day_changes_nothing() {
    let mut e = engine();
    e.record_pnl("a1", Decimal::from(-100), today());
    assert!(e.check_order(&req("a1"), today()).is_err());
    assert!(!e.roll_session(day(3)));
    assert_eq!(e.daily_loss(), Decimal::from(100));
    assert!(e.global_state().is_halted());
}

#[test]
fn first_call_on_fresh_engine_clears_nothing() {
    let mut e = engine();
    e.record_realized_loss(Decimal::from(50));
    e.record_cancellation("a1", today());
    assert!(!e.roll_to(tomorrow()));
    assert_eq!(e.daily_loss(), Decimal::from(50));
    assert_eq!(e.session_day(), Some(day(5)));
}

#[test]
fn record_cancellation_dated_tomorrow_does_not_roll() {
    let mut e = engine();
    e.roll_to(today());
    e.record_realized_loss(Decimal::from(50));
    e.record_cancellation("a1", tomorrow());
    e.record_cancellation_for_scrip(
        "a1",
        &InstrumentId::try_new(Exchange::Nse, "INFY").unwrap(),
        tomorrow(),
    );
    assert_eq!(e.daily_loss(), Decimal::from(50));
    assert_eq!(e.session_day(), Some(day(4)));
}

#[test]
fn a_fill_dated_tomorrow_does_not_clear_todays_loss() {
    let mut e = engine();
    e.record_pnl("a1", Decimal::from(-50), today());
    let fill = FillReport {
        fill_id: "f1".into(),
        order_id: "b1".into(),
        client_order_id: ClientOrderId::from(uuid::Uuid::from_u128(1)),
        instrument: InstrumentId::try_new(Exchange::Nse, "INFY").unwrap(),
        side: OrderSide::Buy,
        price: Price::try_new(Decimal::from(100)).unwrap(),
        quantity: Quantity::from_u64(1),
        algo_id: AlgoId::from("a1"),
        timestamp: tomorrow(),
        correlation_id: None,
        client_id: None,
        account_id: None,
        fee: Money::inr(Decimal::ZERO),
        fee_breakdown: None,
        trace_context: None,
        product: Product::Delivery,
    };
    e.record_fill(&fill);
    assert_eq!(e.daily_loss(), Decimal::from(50));
    assert_eq!(e.session_day(), Some(day(4)));
}

#[test]
fn record_pnl_on_new_day_rolls_first() {
    let mut e = engine();
    e.roll_to(today());
    e.record_pnl("a1", Decimal::from(-40), today());
    e.record_pnl("a1", Decimal::from(-5), tomorrow());
    assert_eq!(e.daily_loss(), Decimal::from(5));
    assert_eq!(e.daily_loss_for_algo("a1"), Decimal::from(5));
}

#[test]
fn operator_global_halt_survives_day_change() {
    let mut e = engine();
    e.roll_to(today());
    e.halt_global("operator", today());
    assert!(e.roll_to(tomorrow()));
    assert!(e.global_state().is_halted());
    assert_eq!(e.global_halt_cause(), Some(HaltCause::Operator));
}

#[test]
fn operator_algo_halt_survives_day_change() {
    let mut e = engine();
    e.roll_to(today());
    e.halt_algo(&AlgoId::new("a1"), "operator", today());
    e.roll_to(tomorrow());
    assert!(e.algo_state("a1").unwrap().is_halted());
    assert_eq!(e.algo_halt_cause("a1"), Some(HaltCause::Operator));
}

#[test]
fn reduce_only_set_before_limit_halt_survives_day_change() {
    let mut e = engine();
    e.roll_to(today());
    let _ = e.set_reduce_only_by(&support::op(), today());
    e.halt_global_for_breach("loss", today());
    assert!(e.reduce_only_before_halt());
    assert!(e.global_state().is_halted());
    e.roll_to(tomorrow());
    assert_eq!(*e.global_state(), GlobalState::ReduceOnly);
    assert_eq!(e.global_halt_cause(), None);
    assert!(!e.reduce_only_before_halt());
}

#[test]
fn reduce_only_set_after_limit_halt_survives_day_change() {
    let mut e = engine();
    e.roll_to(today());
    e.halt_global_for_breach("loss", today());
    assert!(!e.reduce_only_before_halt());
    let _ = e.set_reduce_only_by(&support::op(), today());
    e.roll_to(tomorrow());
    assert_eq!(*e.global_state(), GlobalState::ReduceOnly);
}

#[test]
fn resume_limit_halts_returns_to_reduce_only_and_operator_resume_goes_active() {
    let mut e = engine();
    let _ = e.set_reduce_only_by(&support::op(), today());
    e.halt_global_for_breach("loss", today());
    let _ = e.resume_limit_halts_by(&support::op(), today());
    assert_eq!(*e.global_state(), GlobalState::ReduceOnly);

    e.halt_global_for_breach("loss", today());
    let op = OperatorId::new("alice").unwrap();
    let changes = e.resume_limit_halts_by(&op, today());
    assert_eq!(changes[0].to, "reduce_only");
    assert_eq!(*e.global_state(), GlobalState::ReduceOnly);

    e.halt_global_for_breach("loss", today());
    assert!(matches!(
        e.resume_global_by(&support::op(), today()),
        Err(ResumeError::LimitBreachRequiresPrivilegedResume { .. })
    ));
    assert!(e.global_state().is_halted());
    e.halt_global("operator", today());
    e.resume_global_by(&support::op(), today()).unwrap();
    assert!(e.global_state().is_active());
    assert!(!e.reduce_only_before_halt());
}

#[test]
fn operator_halt_clears_reduce_only_flag() {
    let mut e = engine();
    let _ = e.set_reduce_only_by(&support::op(), today());
    e.halt_global_for_breach("loss", today());
    e.halt_global("operator", today());
    assert!(!e.reduce_only_before_halt());
    e.roll_to(today());
    e.roll_to(tomorrow());
    assert!(e.global_state().is_halted());
}

#[test]
fn breach_does_not_downgrade_operator_halts() {
    let mut e = engine();
    e.halt_global("operator", today());
    e.halt_global_for_breach("loss", today());
    assert_eq!(e.global_halt_cause(), Some(HaltCause::Operator));
    match e.global_state() {
        GlobalState::Halted { reason, .. } => assert_eq!(reason, "operator"),
        other => panic!("unexpected {other:?}"),
    }
    e.halt_algo(&AlgoId::new("a1"), "operator", today());
    e.halt_algo_for_breach(&AlgoId::new("a1"), "otr", today());
    assert_eq!(e.algo_halt_cause("a1"), Some(HaltCause::Operator));
}

#[test]
fn observer_sees_day_rollover_with_system_operator() {
    let rec = Arc::new(Rec::default());
    let mut e = engine().with_observer(rec.clone());
    e.roll_to(today());
    let _ = e.set_reduce_only_by(&support::op(), today());
    e.halt_global_for_breach("loss", today());
    e.halt_algo_for_breach(&AlgoId::new("a1"), "otr", today());
    let before = rec.0.lock().unwrap().len();
    e.roll_to(tomorrow());
    let got = rec.0.lock().unwrap();
    let new: Vec<_> = got[before..].iter().collect();
    assert_eq!(new.len(), 2);
    for c in &new {
        assert_eq!(c.operator.as_ref().unwrap().as_str(), "system:day_rollover");
        assert_eq!(c.at, tomorrow());
    }
    assert_eq!(new[0].scope, StateScope::Global);
    assert_eq!(new[0].to, "reduce_only");
    assert_eq!(new[1].scope, StateScope::Algo("a1".into()));
}

#[test]
fn check_order_fast_and_check_decision_roll() {
    let inst = InstrumentId::try_new(Exchange::Nse, "INFY").unwrap();
    let mut e = engine();
    e.roll_to(today());
    e.record_realized_loss(Decimal::from(30));
    e.check_order_fast(
        "a1",
        &inst,
        OrderSide::Buy,
        Quantity::from_u64(1),
        None,
        tomorrow(),
    )
    .unwrap();
    assert_eq!(e.daily_loss(), Decimal::ZERO);
    assert_eq!(e.session_day(), Some(day(5)));

    let mut e = engine();
    e.roll_to(today());
    e.record_realized_loss(Decimal::from(30));
    let d = Decision::PlaceOrder {
        instrument: InstrumentId::try_new(Exchange::Nse, "INFY").unwrap(),
        side: OrderSide::Buy,
        qty: Quantity::from_u64(1),
        price_limit: None,
        algo_id: AlgoId::new("a1"),
        rationale: None,
    };
    let _ = e.check_decision(&d, tomorrow());
    assert_eq!(e.daily_loss(), Decimal::ZERO);
    assert_eq!(e.session_day(), Some(day(5)));
}

#[test]
fn shared_wrappers_roll_and_restore() {
    let s = SharedRiskEngine::new(engine());
    assert!(!s.roll_to(today()));
    assert!(s.roll_to(tomorrow()));
    let mut m = BTreeMap::new();
    m.insert("a1".to_string(), Decimal::from(9));
    s.restore_daily_loss(&m, tomorrow());
    assert_eq!(s.read(|e| e.daily_loss()), Decimal::from(9));
}

// ---- snapshot ----

#[test]
fn snapshot_round_trip_keeps_causes_and_flag() {
    let mut e = engine();
    let _ = e.set_reduce_only_by(&support::op(), today());
    e.halt_global_for_breach("loss", today());
    e.halt_algo_for_breach(&AlgoId::new("a1"), "otr", today());
    e.halt_algo(&AlgoId::new("a2"), "op", today());
    let snap = e.snapshot(today());
    assert_eq!(snap.global_halt_cause, Some(HaltCause::LimitBreach));
    assert_eq!(
        snap.algo_halt_causes.get("a1").copied(),
        Some(HaltCause::LimitBreach)
    );
    assert_eq!(
        snap.algo_halt_causes.get("a2").copied(),
        Some(HaltCause::Operator)
    );
    assert!(snap.reduce_only_before_halt);
    let back: RiskSnapshot = serde_json::from_str(&serde_json::to_string(&snap).unwrap()).unwrap();
    assert_eq!(snap, back);
    let mut fresh = engine();
    fresh
        .restore_restrictive(&back, RestoreScope::Full)
        .unwrap();
    assert_eq!(fresh.global_halt_cause(), Some(HaltCause::LimitBreach));
    assert!(fresh.reduce_only_before_halt());
    assert_eq!(fresh.algo_halt_cause("a1"), Some(HaltCause::LimitBreach));
}

#[test]
fn old_snapshot_without_cause_fields_counts_halt_as_operator() {
    let mut e = engine();
    e.halt_global("kill", today());
    e.halt_algo(&AlgoId::new("a1"), "x", today());
    let mut v = serde_json::to_value(e.snapshot(today())).unwrap();
    let o = v.as_object_mut().unwrap();
    o.remove("global_halt_cause");
    o.remove("algo_halt_causes");
    o.remove("reduce_only_before_halt");
    let old: RiskSnapshot = serde_json::from_value(v).unwrap();
    assert_eq!(old.global_halt_cause, None);
    let mut fresh = engine();
    fresh.restore_restrictive(&old, RestoreScope::Full).unwrap();
    assert!(fresh.global_state().is_halted());
    assert_eq!(fresh.global_halt_cause(), Some(HaltCause::Operator));
    assert_eq!(fresh.algo_halt_cause("a1"), Some(HaltCause::Operator));
    fresh.roll_to(today());
    fresh.roll_to(tomorrow());
    assert!(fresh.global_state().is_halted());
}

#[test]
fn scope_at_cases() {
    let mut e = engine();
    e.roll_to(today());
    let snap = e.snapshot(today());
    assert_eq!(snap.scope_at(today()), RestoreScope::Full);
    assert_eq!(
        snap.scope_at(today() - Duration::days(1)),
        RestoreScope::Full
    );
    assert_eq!(snap.scope_at(tomorrow()), RestoreScope::HaltsOnly);

    let mut none = engine().snapshot(today());
    assert_eq!(none.session_day, None);
    assert_eq!(none.scope_at(today()), RestoreScope::Full);
    assert_eq!(none.scope_at(tomorrow()), RestoreScope::HaltsOnly);
    none.session_day = Some(day(3));
    assert_eq!(none.scope_at(today()), RestoreScope::HaltsOnly);
}

#[test]
fn halts_only_drops_limit_halts_keeps_operator_halts() {
    let mut e = engine();
    e.halt_global_for_breach("loss", today());
    e.halt_algo_for_breach(&AlgoId::new("a1"), "otr", today());
    e.halt_algo(&AlgoId::new("a2"), "op", today());
    let snap = e.snapshot(today());
    let mut fresh = engine();
    fresh
        .restore_restrictive(&snap, RestoreScope::HaltsOnly)
        .unwrap();
    assert!(fresh.global_state().is_active());
    assert!(!fresh.algo_state("a1").is_some_and(AlgoState::is_halted));
    assert!(fresh.algo_state("a2").unwrap().is_halted());

    let mut ro = engine();
    let _ = ro.set_reduce_only_by(&support::op(), today());
    ro.halt_global_for_breach("loss", today());
    let snap = ro.snapshot(today());
    let mut fresh = engine();
    fresh
        .restore_restrictive(&snap, RestoreScope::HaltsOnly)
        .unwrap();
    assert_eq!(*fresh.global_state(), GlobalState::ReduceOnly);

    let mut op = engine();
    op.halt_global("kill", today());
    let mut fresh = engine();
    fresh
        .restore_restrictive(&op.snapshot(today()), RestoreScope::HaltsOnly)
        .unwrap();
    assert!(fresh.global_state().is_halted());
}

#[test]
fn restore_merge_is_never_relaxing_and_idempotent() {
    let mut breach = engine();
    breach.halt_global_for_breach("loss", today());
    let breach_snap = breach.snapshot(today());
    let mut op = engine();
    op.halt_global("kill", today());
    let op_snap = op.snapshot(today());

    // Operator engine, breach snapshot: stays operator with its reason.
    let mut cur = engine();
    cur.halt_global("kill", today());
    cur.restore_restrictive(&breach_snap, RestoreScope::Full)
        .unwrap();
    assert_eq!(cur.global_halt_cause(), Some(HaltCause::Operator));
    assert!(matches!(cur.global_state(), GlobalState::Halted { reason, .. } if reason == "kill"));

    // Breach engine, operator snapshot: becomes operator, snapshot reason.
    let mut cur = engine();
    cur.halt_global_for_breach("loss", today());
    cur.restore_restrictive(&op_snap, RestoreScope::Full)
        .unwrap();
    assert_eq!(cur.global_halt_cause(), Some(HaltCause::Operator));
    assert!(matches!(cur.global_state(), GlobalState::Halted { reason, .. } if reason == "kill"));
    let once = cur.snapshot(today());
    cur.restore_restrictive(&op_snap, RestoreScope::Full)
        .unwrap();
    assert_eq!(once, cur.snapshot(today()));

    // Reduce-only engine, breach snapshot: flag set, idempotent.
    let mut cur = engine();
    let _ = cur.set_reduce_only_by(&support::op(), today());
    cur.restore_restrictive(&breach_snap, RestoreScope::Full)
        .unwrap();
    assert!(cur.reduce_only_before_halt());
    assert_eq!(cur.global_halt_cause(), Some(HaltCause::LimitBreach));
    let once = cur.snapshot(today());
    cur.restore_restrictive(&breach_snap, RestoreScope::Full)
        .unwrap();
    assert_eq!(once, cur.snapshot(today()));

    // Algo: operator halt is not replaced by a breach halt.
    let mut a = engine();
    a.halt_algo_for_breach(&AlgoId::new("a1"), "otr", today());
    let a_snap = a.snapshot(today());
    let mut cur = engine();
    cur.halt_algo(&AlgoId::new("a1"), "op", today());
    cur.restore_restrictive(&a_snap, RestoreScope::Full)
        .unwrap();
    assert_eq!(cur.algo_halt_cause("a1"), Some(HaltCause::Operator));
}

#[test]
fn full_restore_takes_session_day_from_snapshot_or_taken_at() {
    let mut e = engine();
    e.roll_to(today());
    let mut fresh = engine();
    fresh
        .restore_restrictive(&e.snapshot(today()), RestoreScope::Full)
        .unwrap();
    assert_eq!(fresh.session_day(), Some(day(4)));

    let snap = engine().snapshot(tomorrow());
    assert_eq!(snap.session_day, None);
    let mut fresh = engine();
    fresh
        .restore_restrictive(&snap, RestoreScope::Full)
        .unwrap();
    assert_eq!(fresh.session_day(), Some(day(5)));
}

#[test]
fn restore_daily_loss_raises_only_and_is_idempotent() {
    let mut e = engine();
    e.roll_to(today());
    e.record_pnl("a1", Decimal::from(-10), today());
    let mut m = BTreeMap::new();
    m.insert("a1".to_string(), Decimal::from(4));
    m.insert("a2".to_string(), Decimal::from(20));
    m.insert("a3".to_string(), Decimal::from(30));
    m.insert("a4".to_string(), Decimal::ZERO);
    m.insert("a5".to_string(), Decimal::from(-8));
    e.restore_daily_loss(&m, today());
    assert_eq!(e.daily_loss_for_algo("a1"), Decimal::from(10));
    assert_eq!(e.daily_loss_for_algo("a2"), Decimal::from(20));
    let kept = e.snapshot(today()).daily_loss_by_algo;
    assert!(!kept.contains_key("a4"));
    assert!(!kept.contains_key("a5"));
    assert_eq!(e.daily_loss(), Decimal::from(60));
    let (t, by) = (e.daily_loss(), e.snapshot(today()).daily_loss_by_algo);
    e.restore_daily_loss(&m, today());
    assert_eq!(
        (e.daily_loss(), e.snapshot(today()).daily_loss_by_algo),
        (t, by)
    );

    // Total never lowers.
    e.record_realized_loss(Decimal::from(5));
    e.restore_daily_loss(&BTreeMap::new(), today());
    assert_eq!(e.daily_loss(), Decimal::from(65));
}

#[test]
fn overflow_saturates_instead_of_panicking() {
    let mut e = engine();
    e.record_realized_loss(Decimal::MAX);
    e.record_realized_loss(Decimal::MAX);
    assert_eq!(e.daily_loss(), Decimal::MAX);
    e.record_pnl("a1", Decimal::MIN, today());
    e.record_pnl("a1", Decimal::MIN, today());
    assert_eq!(e.pnl_for_algo("a1"), Decimal::MIN);
    let mut m = BTreeMap::new();
    m.insert("a1".to_string(), Decimal::MAX);
    m.insert("a2".to_string(), Decimal::MAX);
    e.restore_daily_loss(&m, today());
    assert_eq!(e.daily_loss(), Decimal::MAX);
}
