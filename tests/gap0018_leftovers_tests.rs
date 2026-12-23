//! Gap 0018 leftovers: scrip halts in snapshots, `now` on every refusal, audited
//! configuration, audited day roll and market-circuit clear.

mod support;

use chrono::{DateTime, Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use std::sync::{Arc, Mutex};
use tantra_core::*;
use tantra_risk::*;

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inst(s: &str) -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, s).unwrap()
}

#[derive(Debug, Default)]
struct Rec {
    changes: Mutex<Vec<StateChange>>,
    refusals: Mutex<Vec<RefusalRecord>>,
}

impl RiskObserver for Rec {
    fn on_state_change(&self, c: &StateChange) {
        self.changes.lock().unwrap().push(c.clone());
    }
    fn on_refusal(&self, r: &RefusalRecord) {
        self.refusals.lock().unwrap().push(r.clone());
    }
}

fn otr_engine() -> RiskEngine {
    let cfg = OtrConfig {
        max_otr: Decimal::from(3),
        min_orders_before_enforcement: 1,
        warning_threshold: Decimal::from(1000),
        ..OtrConfig::default()
    };
    RiskEngine::new(RiskLimits::default(), cfg)
}

#[allow(clippy::result_large_err)]
fn fast(e: &mut RiskEngine, algo: &str, i: &InstrumentId) -> Result<(), RiskRefusal> {
    e.check_order_fast(algo, i, OrderSide::Buy, Quantity::from_u64(1), None, t0())
}

/// Engine with scrip AAA halted by an OTR breach (algo "x" is not halted).
fn halted_engine() -> (RiskEngine, InstrumentId) {
    let mut e = otr_engine();
    support::register(&mut e, "x");
    support::register(&mut e, "y");
    let a = inst("AAA");
    for _ in 0..3 {
        assert!(fast(&mut e, "y", &a).is_ok());
    }
    assert!(matches!(
        fast(&mut e, "x", &a),
        Err(RiskRefusal::ScripOtrBreached { .. })
    ));
    assert!(e.is_scrip_halted(&a));
    (e, a)
}

#[test]
fn resume_scrip_by_clears_scrip_halt() {
    let (mut e, a) = halted_engine();
    let c = e.resume_scrip_by(&support::op(), &a, t0());
    assert_eq!(c.scope, StateScope::Scrip(a.to_string()));
    assert_eq!(c.from, "halted");
    assert!(!e.is_scrip_halted(&a));
}

#[test]
fn resume_limit_halts_by_clears_scrip_halt() {
    let (mut e, a) = halted_engine();
    let changes = e.resume_limit_halts_by(&support::op(), t0());
    let scrips: Vec<_> = changes
        .iter()
        .filter(|c| matches!(c.scope, StateScope::Scrip(_)))
        .collect();
    assert_eq!(scrips.len(), 1);
    assert_eq!(scrips[0].scope, StateScope::Scrip(a.to_string()));
    assert!(!e.is_scrip_halted(&a));
}

#[test]
fn scrip_halt_survives_snapshot_restore() {
    let (e, a) = halted_engine();
    let snap = e.snapshot(t0());
    assert_eq!(snap.version, RISK_SNAPSHOT_VERSION);
    assert_eq!(snap.scrip_halts, vec![(a.clone(), t0())]);
    let json = serde_json::to_string(&snap).unwrap();
    let back: RiskSnapshot = serde_json::from_str(&json).unwrap();
    let mut fresh = otr_engine();
    fresh
        .restore_restrictive(&back, RestoreScope::Full)
        .unwrap();
    assert!(fresh.is_scrip_halted(&a));
}

#[test]
fn restore_keeps_earlier_halt_time_and_never_lifts() {
    let (e, a) = halted_engine();
    let mut snap = e.snapshot(t0());
    snap.scrip_halts = vec![(a.clone(), t0() + Duration::seconds(30))];
    let mut live = e;
    live.restore_restrictive(&snap, RestoreScope::Full).unwrap();
    assert_eq!(live.snapshot(t0()).scrip_halts, vec![(a.clone(), t0())]);
    let mut empty = e_empty_snapshot();
    empty.scrip_halts.clear();
    live.restore_restrictive(&empty, RestoreScope::Full)
        .unwrap();
    assert!(live.is_scrip_halted(&a));
}

fn e_empty_snapshot() -> RiskSnapshot {
    RiskEngine::default().snapshot(t0())
}

#[test]
fn v1_snapshot_without_scrip_halts_restores() {
    let snap = e_empty_snapshot();
    let mut v: serde_json::Value = serde_json::to_value(&snap).unwrap();
    let obj = v.as_object_mut().unwrap();
    obj.remove("scrip_halts");
    obj.insert("version".into(), 1.into());
    let old: RiskSnapshot = serde_json::from_value(v).unwrap();
    assert_eq!(old.version, 1);
    assert!(old.scrip_halts.is_empty());
    let mut e = RiskEngine::default();
    e.restore_restrictive(&old, RestoreScope::Full).unwrap();
    assert!(e.snapshot(t0()).scrip_halts.is_empty());
}

#[test]
fn halts_only_restore_drops_scrip_halts() {
    let (e, a) = halted_engine();
    let snap = e.snapshot(t0());
    assert_eq!(snap.scrip_halts.len(), 1);
    let mut next_day = otr_engine();
    next_day
        .restore_restrictive(&snap, RestoreScope::HaltsOnly)
        .unwrap();
    assert!(!next_day.is_scrip_halted(&a));
}

#[test]
fn unknown_versions_rejected() {
    for bad in [0, RISK_SNAPSHOT_VERSION + 1] {
        let mut snap = e_empty_snapshot();
        snap.version = bad;
        let mut e = RiskEngine::default();
        assert_eq!(
            e.restore_restrictive(&snap, RestoreScope::Full),
            Err(SnapshotError::UnsupportedVersion {
                found: bad,
                expected: RISK_SNAPSHOT_VERSION
            })
        );
    }
}

#[test]
fn gate_refusals_all_carry_now() {
    use rust_decimal::Decimal as D;
    let rec = Arc::new(Rec::default());
    let limits = RiskLimits {
        max_mis_leverage: Some(D::from(2)),
        max_position_concentration_pct: Some(D::from(10)),
        ..RiskLimits::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default()).with_observer(rec.clone());
    let now = t0() + Duration::seconds(7);
    assert!(
        e.check_position_concentration(&inst("AAA"), D::from(500), D::from(1000), now)
            .is_err()
    );
    assert!(
        e.check_mis_leverage(D::from(500), D::from(100), now)
            .is_err()
    );
    let p = |v: i64| Price::try_new(D::from(v)).unwrap();
    assert!(
        e.check_stop_update(OrderSide::Buy, p(100), p(90), now)
            .is_err()
    );
    let got = rec.refusals.lock().unwrap();
    assert_eq!(got.len(), 3);
    assert!(got.iter().all(|r| r.now == Some(now)));
}

#[test]
fn config_setters_apply_and_audit() {
    let rec = Arc::new(Rec::default());
    let mut e = RiskEngine::default().with_observer(rec.clone());
    let op = support::op();

    let with_loss = RiskLimits {
        max_daily_loss: Some(Decimal::from(5000)),
        ..RiskLimits::default()
    };
    e.set_limits_by(&op, with_loss, t0());
    let c = e.set_limits_by(&op, RiskLimits::default(), t0());
    assert_eq!(c.scope, StateScope::Config("limits".into()));
    assert!(
        c.from.starts_with("max_daily_loss=") && c.from.contains("5000"),
        "{}",
        c.from
    );
    assert_eq!(c.to, "max_daily_loss=null");
    let collar = RiskLimits {
        price_collar_bps: Some(150),
        ..RiskLimits::default()
    };
    let c = e.set_limits_by(&op, collar.clone(), t0());
    assert_eq!(c.to, "price_collar_bps=150", "{}", c.to);
    let c = e.set_limits_by(&op, collar, t0());
    assert_eq!((c.from.as_str(), c.to.as_str()), ("unchanged", "unchanged"));

    let a = inst("AAA");
    let c = e.set_freeze_limit_by(&op, a.clone(), Quantity::from_u64(100), t0());
    assert_eq!(c.scope, StateScope::Config(format!("freeze_limit:{a}")));
    assert_eq!(c.from, "unset");
    assert_eq!(c.to, "100");
    let c = e.set_freeze_limit_by(&op, a.clone(), Quantity::from_u64(50), t0());
    assert_eq!((c.from.as_str(), c.to.as_str()), ("100", "50"));
    assert_eq!(e.suggest_freeze_slices(&a, Quantity::from_u64(100)), 2);

    let cfg = OtrConfig {
        max_otr: Decimal::from(7),
        ..OtrConfig::default()
    };
    let c = e.set_otr_config_by(&op, cfg, t0());
    assert_eq!(c.scope, StateScope::Config("otr_config".into()));
    assert!(c.to.contains('7'));

    assert_eq!(rec.changes.lock().unwrap().len(), 7);
}

#[test]
fn roll_session_audits_at_ist_midnight_with_observer_only() {
    let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 6).unwrap();
    let rec = Arc::new(Rec::default());
    let mut e = otr_engine().with_observer(rec.clone());
    support::register(&mut e, "x");
    support::register(&mut e, "y");
    let a = inst("AAA");
    for _ in 0..3 {
        fast(&mut e, "y", &a).unwrap();
    }
    assert!(fast(&mut e, "x", &a).is_err());
    rec.changes.lock().unwrap().clear();
    assert!(e.roll_session(day));
    assert!(!e.is_scrip_halted(&a));
    let got = rec.changes.lock().unwrap();
    let midnight_utc = Utc.with_ymd_and_hms(2026, 1, 5, 18, 30, 0).unwrap();
    let scrip: Vec<_> = got
        .iter()
        .filter(|c| matches!(c.scope, StateScope::Scrip(_)))
        .collect();
    assert_eq!(scrip.len(), 1);
    assert_eq!(scrip[0].at, midnight_utc);
    assert_eq!(
        scrip[0].operator.as_ref().unwrap().as_str(),
        "system:day_rollover"
    );
    drop(got);

    let (mut plain, a2) = halted_engine();
    assert!(plain.roll_session(day));
    assert!(!plain.is_scrip_halted(&a2));
}

#[test]
fn clear_market_circuit_emits_once_when_set() {
    let rec = Arc::new(Rec::default());
    let mut e = RiskEngine::default().with_observer(rec.clone());
    e.clear_market_circuit(t0());
    assert!(rec.changes.lock().unwrap().is_empty());
    e.trigger_market_circuit("NIFTY", 10, None, t0());
    e.trigger_market_circuit("NIFTY", 15, None, t0());
    {
        let trips = rec.changes.lock().unwrap();
        assert_eq!(trips.len(), 2);
        assert_eq!(
            (trips[0].from.as_str(), trips[0].to.as_str()),
            ("clear", "halted (NIFTY 10%)")
        );
        assert_eq!(trips[1].from, "halted (NIFTY 10%)");
        assert_eq!(
            trips[1].operator.as_ref().unwrap().as_str(),
            "system:market_circuit"
        );
    }
    rec.changes.lock().unwrap().clear();
    e.clear_market_circuit(t0());
    e.clear_market_circuit(t0());
    let got = rec.changes.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].from, "halted (NIFTY 15%)");
    assert_eq!(got[0].to, "clear");
    assert_eq!(
        got[0].operator.as_ref().unwrap().as_str(),
        "system:market_circuit_clear"
    );
}
