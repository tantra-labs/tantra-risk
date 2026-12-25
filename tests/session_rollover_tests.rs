mod support;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use tantra_risk::{OtrConfig, OtrTracker, RiskEngine, RiskLimits};

fn engine() -> RiskEngine {
    RiskEngine::new(RiskLimits::default(), OtrConfig::default())
}

fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
}

fn ts() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 4, 5, 0, 0).unwrap()
}

#[test]
fn roll_clears_day_scoped_state() {
    let mut e = engine();
    e.record_realized_loss(Decimal::new(500, 0));
    e.record_pnl("a1", Decimal::new(-100, 0), ts());
    e.record_cancellation("a1", ts());
    assert!(e.daily_loss() > Decimal::ZERO);
    assert!(e.roll_session(day(5)));
    assert_eq!(e.daily_loss(), Decimal::ZERO);
    let snap = e.snapshot(ts());
    assert!(snap.cumulative_pnl.is_empty());
    assert!(snap.cumulative_turnover.is_empty());
    assert!(snap.order_history.is_empty());
    assert_eq!(e.session_day(), Some(day(5)));
}

#[test]
fn roll_is_idempotent() {
    let mut e = engine();
    assert!(e.roll_session(day(5)));
    e.record_realized_loss(Decimal::new(7, 0));
    assert!(!e.roll_session(day(5)));
    assert_eq!(e.daily_loss(), Decimal::new(7, 0));
    assert!(e.roll_session(day(6)));
    assert_eq!(e.daily_loss(), Decimal::ZERO);
}

#[test]
fn trading_day_uses_ist() {
    let a = Utc.with_ymd_and_hms(2026, 12, 4, 18, 29, 59).unwrap();
    let b = Utc.with_ymd_and_hms(2026, 12, 4, 18, 30, 0).unwrap();
    assert_eq!(RiskEngine::trading_day(a), day(4));
    assert_eq!(RiskEngine::trading_day(b), day(5));
}

/// Shared vectors owned by `tantra-core` (gap 0007): `trading_day` is the IST day of the
/// instant, the same in Rust and Python.
#[test]
fn trading_day_matches_core_golden_vectors() {
    #[derive(serde::Deserialize)]
    struct Case {
        label: String,
        instant: DateTime<Utc>,
        ist_date: NaiveDate,
    }
    #[derive(serde::Deserialize)]
    struct Golden {
        cases: Vec<Case>,
    }
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tantra-core/tests/golden/ist_trading_day.json"
    );
    let text = std::fs::read_to_string(path).expect("tantra-core golden vectors");
    let g: Golden = serde_json::from_str(&text).unwrap();
    assert!(!g.cases.is_empty());
    for c in g.cases {
        assert_eq!(
            RiskEngine::trading_day(c.instant),
            c.ist_date,
            "{}",
            c.label
        );
    }
}

#[test]
fn otr_tracker_reset_equals_new() {
    let mut t = OtrTracker::new();
    t.record_order_placement(ts());
    t.record_order_mod_or_cancel(ts());
    t.reset();
    assert_eq!(t, OtrTracker::new());
    assert_eq!(t.window_otr(ts(), 60_000), Decimal::ZERO);
}

proptest! {
    #[test]
    fn roll_matches_fresh_engine(ops in proptest::collection::vec((0u8..3, -10_000i64..10_000, 0usize..3), 0..40)) {
        let mut e = engine();
        for (k, v, a) in ops {
            let algo = ["a1", "a2", "a3"][a];
            match k {
                0 => e.record_realized_loss(Decimal::new(v, 0)),
                1 => e.record_pnl(algo, Decimal::new(v, 0), ts()),
                _ => e.record_cancellation(algo, ts()),
            }
        }
        e.roll_session(day(5));
        let f = engine();
        prop_assert_eq!(e.daily_loss(), f.daily_loss());
        let (es, fs) = (e.snapshot(ts()), f.snapshot(ts()));
        prop_assert_eq!(&es.cumulative_turnover, &fs.cumulative_turnover);
        prop_assert_eq!(&es.cumulative_pnl, &fs.cumulative_pnl);
        prop_assert_eq!(&es.order_history, &fs.order_history);
        for t in es.algo_trackers.values().chain(es.scrip_trackers.iter().map(|(_, t)| t)) {
            prop_assert_eq!(t, &OtrTracker::new());
        }
    }
}

#[test]
fn shared_roll_is_idempotent_and_clears_day_state() {
    use tantra_risk::SharedRiskEngine;
    let s = SharedRiskEngine::new(engine());
    assert_eq!(s.session_day(), None);
    assert!(s.roll_session(day(5)));
    assert_eq!(s.session_day(), Some(day(5)));
    s.with(|e| e.record_realized_loss(Decimal::new(7, 0)));
    s.with(|e| e.record_cancellation("a1", ts()));
    assert!(!s.roll_session(day(5)));
    assert_eq!(s.read(|e| e.daily_loss()), Decimal::new(7, 0));
    assert!(s.roll_session(day(6)));
    assert_eq!(s.read(|e| e.daily_loss()), Decimal::ZERO);
    assert!(s.read(|e| {
        e.snapshot(ts())
            .algo_trackers
            .values()
            .all(|t| t.day_order_operations() == 0)
    }));
    assert_eq!(
        SharedRiskEngine::trading_day(ts()),
        RiskEngine::trading_day(ts())
    );
}

#[test]
fn shared_roll_leaves_operator_halts() {
    use tantra_risk::{GlobalState, SharedRiskEngine};
    let s = SharedRiskEngine::new(engine());
    s.with(|e| e.halt_global("operator kill", ts()));
    assert!(s.roll_session(day(5)));
    assert!(s.read(|e| matches!(e.global_state(), GlobalState::Halted { .. })));
}
