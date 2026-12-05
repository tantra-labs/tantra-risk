//! Gap 0011 additive: operator audit, observer, RiskGate/RiskControl split, tracker cap on records.

use chrono::{DateTime, TimeZone, Utc};
use std::sync::{Arc, Mutex};
use tantra_core::*;
use tantra_risk::*;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2025, 8, 1, 10, 0, 0).unwrap()
}

fn op() -> OperatorId {
    OperatorId::new("alice").unwrap()
}

#[derive(Debug, Default)]
struct Rec(Mutex<Vec<StateChange>>);

impl RiskObserver for Rec {
    fn on_state_change(&self, c: &StateChange) {
        self.0.lock().unwrap().push(c.clone());
    }
}

#[test]
fn operator_id_rejects_empty() {
    assert!(OperatorId::new("").is_err());
    assert!(OperatorId::new("  ").is_err());
    assert_eq!(op().as_str(), "alice");
}

#[test]
fn resume_global_by_records_and_resumes() {
    let mut e = RiskEngine::unconfigured();
    assert!(e.global_state().is_halted());
    let c = e.resume_global_by(&op(), t0());
    assert!(e.global_state().is_active());
    assert_eq!(c.operator, Some(op()));
    assert_eq!(c.at, t0());
    assert_eq!(c.scope, StateScope::Global);
    assert!(c.from.starts_with("halted"));
    assert_eq!(c.to, "active");
}

#[test]
fn observer_receives_state_changes() {
    let rec = Arc::new(Rec::default());
    let mut e = RiskEngine::unconfigured().with_observer(rec.clone());
    e.resume_global_by(&op(), t0());
    e.register_algo_by(&op(), "A1", t0());
    let got = rec.0.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[1].scope, StateScope::Registry("A1".into()));
    assert_eq!(got[1].from, "not_registered");
    assert_eq!(got[1].to, "active");
}

#[test]
fn limit_halts_by_only_clears_breach_halts() {
    let mut e = RiskEngine::default();
    e.halt_algo_for_breach("A1", "otr", t0());
    e.halt_algo("A2", "manual", t0());
    let cs = e.resume_limit_halts_by(&op(), t0());
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].scope, StateScope::Algo("A1".into()));
    assert!(e.algo_state("A2").is_some_and(|s| *s != AlgoState::Active));
}

#[allow(clippy::result_large_err)]
fn gate_check(g: &mut dyn RiskGate) -> Result<(), RiskRefusal> {
    let inst = InstrumentId::try_new(Exchange::Nse, "INFY").unwrap();
    g.check_order_fast(
        "A1",
        &inst,
        OrderSide::Buy,
        Quantity::from_u64(1),
        None,
        t0(),
    )
}

#[test]
fn dyn_risk_gate_checks_orders() {
    let mut e = RiskEngine::default();
    assert!(gate_check(&mut e).is_err());
    let _ = e.refusal_counts();
    assert_eq!(e.order_history_len(), 0);
    let _ = (e.limits(), e.daily_loss());
}

#[test]
fn dyn_risk_control_resumes() {
    let mut e = RiskEngine::unconfigured();
    let c: &mut dyn RiskControl = &mut e;
    c.resume_global_by(&op(), t0());
    assert!(e.global_state().is_active());
}

#[test]
fn shared_with_uses_by_methods() {
    let s = SharedRiskEngine::new(RiskEngine::unconfigured());
    let c = s.with(|e| e.resume_global_by(&op(), t0()));
    assert_eq!(c.to, "active");
    assert!(s.read(|e| e.global_state().is_active()));
}

#[test]
fn state_change_golden_json() {
    let c = StateChange {
        at: t0(),
        operator: Some(op()),
        scope: StateScope::Algo("A1".into()),
        from: "halted".into(),
        to: "active".into(),
        reason: "resume_algo".into(),
    };
    let expected = r#"{
  "at": "2025-08-01T10:00:00Z",
  "operator": "alice",
  "scope": {
    "algo": "A1"
  },
  "from": "halted",
  "to": "active",
  "reason": "resume_algo"
}"#;
    assert_eq!(serde_json::to_string_pretty(&c).unwrap(), expected);
}

#[test]
fn record_cancellation_at_cap_does_not_grow() {
    let limits = RiskLimits {
        max_tracked_algos: Some(1),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    e.record_cancellation("A1", t0());
    e.record_cancellation("A2", t0());
    assert_eq!(e.algo_trackers.len(), 1);
    assert!(e.algo_trackers.contains_key("A1"));
}
