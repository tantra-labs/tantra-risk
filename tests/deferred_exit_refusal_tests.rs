//! `check_order_deferring_exit`: a refusal a closing order can lift is not recorded until the
//! caller decides; every other refusal is final and recorded once.

mod support;

use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use std::sync::{Arc, Mutex};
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

#[derive(Debug, Default)]
struct Rec(Mutex<Vec<RefusalRecord>>);

impl RiskObserver for Rec {
    fn on_refusal(&self, r: &RefusalRecord) {
        self.0.lock().unwrap().push(r.clone());
    }
}

/// An engine whose global daily-loss limit is hit, with an observer.
fn tripped() -> (RiskEngine, Arc<Rec>) {
    let rec = Arc::new(Rec::default());
    let limits = RiskLimits {
        max_daily_loss: Some(Decimal::from(100)),
        ..RiskLimits::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default()).with_observer(rec.clone());
    support::register(&mut e, "a1");
    e.record_pnl("a1", Decimal::from(-100), now());
    (e, rec)
}

fn liftable(e: &mut RiskEngine) -> DeferredRefusal {
    match e.check_order_deferring_exit(&req("a1"), now()) {
        Err(GateRefusal::LiftableByExit(d)) => d,
        other => panic!("expected a liftable refusal, got {other:?}"),
    }
}

#[test]
fn a_liftable_refusal_records_nothing_and_a_closing_pass_stays_clean() {
    let (mut e, rec) = tripped();
    let d = liftable(&mut e);
    assert!(matches!(d.refusal(), RiskRefusal::DailyLossExceeded { .. }));
    assert_eq!(e.total_refusals(), 0);
    assert!(rec.0.lock().unwrap().is_empty());
    // Second call: the halt is now in place, still liftable.
    let d2 = liftable(&mut e);
    assert!(matches!(d2.refusal(), RiskRefusal::GlobalHalted { .. }));
    assert!(e.check_order_reducing(&req("a1"), now()).is_ok());
    assert_eq!(e.total_refusals(), 0);
    assert!(e.refusal_counts().is_empty());
    assert!(rec.0.lock().unwrap().is_empty());
}

#[test]
fn recording_a_deferred_refusal_matches_check_order() {
    let (mut e, rec) = tripped();
    let (mut twin, twin_rec) = tripped();
    let d = liftable(&mut e);
    let recorded = e.record_deferred_refusal(d);
    let direct = twin.check_order(&req("a1"), now()).unwrap_err();
    assert_eq!(recorded, direct);
    assert_eq!(e.total_refusals(), 1);
    assert_eq!(e.refusal_counts(), twin.refusal_counts());
    let (a, b) = (rec.0.lock().unwrap(), twin_rec.0.lock().unwrap());
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].rule, b[0].rule);
    assert_eq!(a[0].algo_id, b[0].algo_id);
    assert_eq!(a[0].instrument, b[0].instrument);
    assert_eq!(a[0].now, b[0].now);
}

#[test]
fn an_operator_halt_is_final_and_recorded_once() {
    let (mut e, rec) = tripped();
    e.halt_global("desk", now());
    let r = e.check_order_deferring_exit(&req("a1"), now());
    assert!(matches!(
        r,
        Err(GateRefusal::Final(RiskRefusal::GlobalHalted { .. }))
    ));
    assert_eq!(e.total_refusals(), 1);
    assert_eq!(rec.0.lock().unwrap().len(), 1);
}

#[test]
fn a_non_halt_refusal_is_final_and_recorded_once() {
    let rec = Arc::new(Rec::default());
    let mut e = RiskEngine::default().with_observer(rec.clone());
    let r = e.check_order_deferring_exit(&req(" "), now());
    assert!(matches!(
        r,
        Err(GateRefusal::Final(RiskRefusal::InvalidOrder { .. }))
    ));
    assert_eq!(e.total_refusals(), 1);
    assert_eq!(rec.0.lock().unwrap().len(), 1);
}

#[test]
fn an_approved_order_leaves_the_same_state_as_check_order() {
    let mut e = RiskEngine::default();
    let mut twin = RiskEngine::default();
    support::register(&mut e, "a1");
    support::register(&mut twin, "a1");
    assert!(e.check_order_deferring_exit(&req("a1"), now()).is_ok());
    assert!(twin.check_order(&req("a1"), now()).is_ok());
    assert_eq!(
        serde_json::to_string(&e.snapshot(now())).unwrap(),
        serde_json::to_string(&twin.snapshot(now())).unwrap()
    );
}

#[test]
fn a_plain_check_after_a_deferring_one_still_records() {
    let (mut e, rec) = tripped();
    let _ = liftable(&mut e);
    assert!(e.check_order(&req("a1"), now()).is_err());
    assert_eq!(e.total_refusals(), 1);
    assert_eq!(rec.0.lock().unwrap().len(), 1);
}
