use tantra_core::AlgoId;
mod support;

use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_risk::{
    AlgoRegistrationStatus, OtrConfig, RISK_SNAPSHOT_VERSION, RestoreScope, RiskEngine, RiskLimits,
    RiskSnapshot, SnapshotError,
};

fn ts(s: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap()
}
fn engine() -> RiskEngine {
    RiskEngine::new(RiskLimits::default(), OtrConfig::default())
}

#[test]
fn json_round_trip() {
    let mut e = engine();
    e.halt_global("kill", ts(1));
    e.halt_algo(&AlgoId::new("a1"), "otr", ts(2));
    support::register(&mut e, "a2");
    let _ = e.suspend_algo_by(&support::op(), "a2", "x", ts(1));
    support::seed(&mut e, ts(3), |s| {
        s.daily_loss = Decimal::new(12345, 2);
        s.order_history.push(ts(3));
    });
    let snap = e.snapshot(ts(10));
    let json = serde_json::to_string(&snap).unwrap();
    let back: RiskSnapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(snap, back);
}

#[test]
fn halted_global_survives_restore() {
    let mut e = engine();
    e.halt_global("kill", ts(1));
    let snap = e.snapshot(ts(2));
    let mut fresh = engine();
    fresh
        .restore_restrictive(&snap, RestoreScope::HaltsOnly)
        .unwrap();
    assert!(fresh.global_state().is_halted());
    assert!(!fresh.status().accepting_orders);
}

#[test]
fn merge_never_relaxes() {
    let active = engine().snapshot(ts(1));
    let mut cur = engine();
    cur.halt_global("kill", ts(1));
    cur.restore_restrictive(&active, RestoreScope::Full)
        .unwrap();
    assert!(cur.global_state().is_halted());

    let mut ro = engine();
    let _ = ro.set_reduce_only_by(&support::op(), ts(1));
    let snap = ro.snapshot(ts(2));
    let mut cur = engine();
    cur.restore_restrictive(&snap, RestoreScope::HaltsOnly)
        .unwrap();
    assert_eq!(*cur.global_state(), snap.global_state);
}

#[test]
fn algo_halt_and_suspension_carried_in_halts_only() {
    let mut e = engine();
    e.halt_algo(&AlgoId::new("a1"), "otr", ts(1));
    support::register(&mut e, "a2");
    let _ = e.suspend_algo_by(&support::op(), "a2", "sebi", ts(1));
    let snap = e.snapshot(ts(2));
    let mut fresh = engine();
    support::register(&mut fresh, "a2");
    fresh
        .restore_restrictive(&snap, RestoreScope::HaltsOnly)
        .unwrap();
    assert!(fresh.algo_state("a1").unwrap().is_halted());
    assert!(matches!(
        fresh.algo_registry().status("a2"),
        AlgoRegistrationStatus::Suspended { .. }
    ));
    assert_eq!(fresh.status().halted_algos, vec!["a1", "a2"]);
}

#[test]
fn halts_only_skips_counters_full_applies_them() {
    let mut e = engine();
    support::seed(&mut e, ts(5), |s| {
        s.daily_loss = Decimal::new(500, 0);
        s.cumulative_turnover
            .insert("a".into(), Decimal::new(100, 0));
        s.cumulative_pnl.insert("a".into(), Decimal::new(-50, 0));
        s.order_history.push(ts(5));
    });
    let snap = e.snapshot(ts(6));

    let mut h = engine();
    h.restore_restrictive(&snap, RestoreScope::HaltsOnly)
        .unwrap();
    assert_eq!(h.daily_loss(), Decimal::ZERO);
    assert_eq!(h.turnover_for_algo("a"), Decimal::ZERO);
    assert_eq!(h.order_history_len(), 0);

    let mut f = engine();
    support::seed(&mut f, ts(1), |s| {
        s.daily_loss = Decimal::new(900, 0);
        s.cumulative_turnover
            .insert("a".into(), Decimal::new(300, 0));
        s.cumulative_pnl.insert("a".into(), Decimal::new(-10, 0));
        s.order_history.push(ts(1));
    });
    f.restore_restrictive(&snap, RestoreScope::Full).unwrap();
    assert_eq!(f.daily_loss(), Decimal::new(900, 0));
    assert_eq!(f.turnover_for_algo("a"), Decimal::new(300, 0));
    assert_eq!(f.pnl_for_algo("a"), Decimal::new(-50, 0));
    assert_eq!(f.snapshot(ts(6)).order_history, vec![ts(1), ts(5)]);
}

#[test]
fn wrong_version_rejected_engine_unchanged() {
    let mut e = engine();
    e.halt_global("k", ts(1));
    let mut snap = engine().snapshot(ts(2));
    snap.version = RISK_SNAPSHOT_VERSION + 1;
    let before = e.snapshot(ts(3));
    let err = e
        .restore_restrictive(&snap, RestoreScope::Full)
        .unwrap_err();
    assert_eq!(
        err,
        SnapshotError::UnsupportedVersion {
            found: RISK_SNAPSHOT_VERSION + 1,
            expected: RISK_SNAPSHOT_VERSION
        }
    );
    assert_eq!(e.snapshot(ts(3)), before);
}

#[test]
fn unknown_field_rejected() {
    let snap = engine().snapshot(ts(1));
    let mut v = serde_json::to_value(&snap).unwrap();
    v["bogus"] = serde_json::json!(1);
    assert!(serde_json::from_value::<RiskSnapshot>(v).is_err());
}

#[test]
fn full_restore_keeps_same_instant_orders() {
    let mut e = engine();
    support::seed(&mut e, ts(5), |s| s.order_history = vec![ts(5); 3]);
    let mut older = engine();
    support::seed(&mut older, ts(5), |s| s.order_history = vec![ts(5), ts(4)]);
    let snap = older.snapshot(ts(6));
    e.restore_restrictive(&snap, RestoreScope::Full).unwrap();
    let hist = e.snapshot(ts(6)).order_history;
    assert_eq!(hist, vec![ts(4), ts(5), ts(5), ts(5)]);
    // Idempotent.
    e.restore_restrictive(&snap, RestoreScope::Full).unwrap();
    assert_eq!(e.order_history_len(), 4);
}
