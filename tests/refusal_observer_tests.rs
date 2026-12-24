//! Gap 0011: `RiskObserver::on_refusal` wiring and golden JSON vectors.
use tantra_core::AlgoId;

mod support;

use chrono::{DateTime, TimeZone, Utc};
use std::sync::{Arc, Mutex};
use tantra_core::*;
use tantra_risk::*;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2025, 8, 1, 10, 0, 0).unwrap()
}

fn inst() -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, "INFY").unwrap()
}

#[derive(Debug, Default)]
struct Rec(Mutex<Vec<RefusalRecord>>);

impl RiskObserver for Rec {
    fn on_refusal(&self, r: &RefusalRecord) {
        self.0.lock().unwrap().push(r.clone());
    }
}

#[allow(clippy::result_large_err)]
fn fast(e: &mut RiskEngine, algo: &str, now: DateTime<Utc>) -> Result<(), RiskRefusal> {
    e.check_order_fast(
        algo,
        &inst(),
        OrderSide::Buy,
        Quantity::from_u64(1),
        None,
        now,
    )
}

#[test]
fn global_halt_refusal_is_observed() {
    let rec = Arc::new(Rec::default());
    let mut e = RiskEngine::default().with_observer(rec.clone());
    e.halt_global("x", t0());
    let later = t0() + chrono::Duration::seconds(5);
    assert!(fast(&mut e, "A1", later).is_err());
    let got = rec.0.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].rule, "global_halt");
    assert_eq!(got[0].algo_id.as_deref(), Some("A1"));
    assert_eq!(got[0].now, Some(later));
}

#[test]
fn unregistered_and_algo_halt_refusals_are_observed() {
    let rec = Arc::new(Rec::default());
    let mut e =
        RiskEngine::new(RiskLimits::default(), OtrConfig::default()).with_observer(rec.clone());
    assert!(fast(&mut e, "NOPE", t0()).is_err());
    support::register(&mut e, "A1");
    e.halt_algo(&AlgoId::new("A1"), "stop", t0());
    assert!(fast(&mut e, "A1", t0()).is_err());
    let got = rec.0.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].rule, "algo_not_registered");
    assert_eq!(got[0].algo_id.as_deref(), Some("NOPE"));
    assert_eq!(got[1].rule, "algo_halt");
    assert_eq!(got[1].algo_id.as_deref(), Some("A1"));
}

#[test]
fn quantity_refusal_carries_instrument() {
    let rec = Arc::new(Rec::default());
    let limits = RiskLimits {
        max_quantity_per_order: Some(Quantity::from_u64(5)),
        ..RiskLimits::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default()).with_observer(rec.clone());
    support::register(&mut e, "A1");
    let r = e.check_order_fast(
        "A1",
        &inst(),
        OrderSide::Buy,
        Quantity::from_u64(50),
        None,
        t0(),
    );
    assert!(r.is_err());
    let got = rec.0.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].rule, r.unwrap_err().rule());
    assert_eq!(got[0].algo_id.as_deref(), Some("A1"));
    assert_eq!(got[0].instrument, Some(inst().to_string()));
    assert_eq!(got[0].now, Some(t0()));
}

#[test]
fn gate_refusal_carries_now() {
    let rec = Arc::new(Rec::default());
    let limits = RiskLimits {
        max_mis_leverage: Some(rust_decimal::Decimal::from(2)),
        ..RiskLimits::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default()).with_observer(rec.clone());
    assert!(
        e.check_mis_leverage(
            rust_decimal::Decimal::from(500),
            rust_decimal::Decimal::from(100),
            t0()
        )
        .is_err()
    );
    let got = rec.0.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].rule, "mis_leverage_exceeded");
    assert_eq!(got[0].now, Some(t0()));
    assert_eq!(got[0].algo_id, None);
}

#[test]
fn no_observer_still_counts_refusals() {
    let mut e = RiskEngine::default();
    assert!(fast(&mut e, "A1", t0()).is_err());
    assert_eq!(e.total_refusals(), 1);
}

#[test]
fn refusal_record_golden_json() {
    let r = RefusalRecord {
        algo_id: Some("A1".into()),
        instrument: Some("NSE:INFY".into()),
        rule: "global_halt",
        now: Some(t0()),
    };
    assert_eq!(
        serde_json::to_value(&r).unwrap(),
        serde_json::json!({
            "algo_id": "A1",
            "instrument": "NSE:INFY",
            "rule": "global_halt",
            "now": "2025-08-01T10:00:00Z"
        })
    );
    let none = RefusalRecord {
        algo_id: None,
        instrument: None,
        rule: "mis_leverage_exceeded",
        now: None,
    };
    assert_eq!(
        serde_json::to_value(&none).unwrap(),
        serde_json::json!({
            "algo_id": null,
            "instrument": null,
            "rule": "mis_leverage_exceeded",
            "now": null
        })
    );
}

#[test]
fn state_change_golden_json_value() {
    let c = StateChange {
        at: t0(),
        operator: Some(OperatorId::new("alice").unwrap()),
        scope: StateScope::Global,
        from: "halted: x".into(),
        to: "active".into(),
        reason: "resume_global".into(),
    };
    assert_eq!(
        serde_json::to_value(&c).unwrap(),
        serde_json::json!({
            "at": "2025-08-01T10:00:00Z",
            "operator": "alice",
            "scope": "global",
            "from": "halted: x",
            "to": "active",
            "reason": "resume_global"
        })
    );
}
