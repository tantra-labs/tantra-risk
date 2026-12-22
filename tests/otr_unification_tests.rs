//! Gap 0009 item 5 — one OTR definition: the SEBI one-minute window. Cumulative
//! counters are day-scoped statistics and never decide breach or warning.

mod support;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::{Exchange, InstrumentId, OrderSide, Quantity};
use tantra_risk::{OtrConfig, OtrTracker, RiskEngine, RiskLimits, RiskRefusal};

const ALGO: &str = "algo-1";

fn t0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inst(sym: &str) -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, sym).unwrap()
}

fn cfg() -> OtrConfig {
    OtrConfig {
        max_otr: Decimal::from(3),
        min_orders_before_enforcement: 1,
        warning_threshold: Decimal::from(1000),
        ..OtrConfig::default()
    }
}

#[allow(clippy::result_large_err)]
fn fast(e: &mut RiskEngine, i: &InstrumentId, now: DateTime<Utc>) -> Result<(), RiskRefusal> {
    e.check_order_fast(ALGO, i, OrderSide::Sell, Quantity::from_u64(1), None, now)
}

#[test]
fn breach_decision_identical_for_tracker_and_engine() {
    let i = inst("AAA");
    let cfg = cfg();
    let mut e = RiskEngine::new(RiskLimits::default(), cfg.clone());
    support::register(&mut e, ALGO);
    let mut tracker = OtrTracker::new();
    let mut refused = false;
    for _ in 0..6 {
        let expected = tracker.assess_prospective(t0(), &cfg).breached;
        let r = fast(&mut e, &i, t0());
        assert_eq!(r.is_err(), expected, "tracker and engine disagree: {r:?}");
        if expected {
            assert!(matches!(r, Err(RiskRefusal::OtrBreached { .. })));
            refused = true;
            break;
        }
        tracker.record_order_placement(t0());
    }
    assert!(refused, "breach must occur within the loop");
    // The engine's own tracker agrees with the mirror before the refused op.
    assert_eq!(
        e.snapshot(t0()).algo_trackers[ALGO].day_order_operations(),
        3
    );
}

#[test]
fn cumulative_stats_do_not_affect_breach_after_window_slides() {
    let cfg = cfg();
    let mut t = OtrTracker::new();
    for _ in 0..60 {
        t.record_order_placement(t0());
    }
    assert!(t.is_breached(t0(), &cfg));
    let later = t0() + chrono::Duration::seconds(61);
    assert!(!t.is_breached(later, &cfg));
    assert_eq!(t.warning_ratio(later, &cfg), None);
    // Day stats still show the history, under a name that cannot be mistaken
    // for the enforced ratio.
    assert_eq!(t.day_order_operations(), 60);
    assert_eq!(t.day_otr(), Decimal::from(60));
    assert_eq!(t.assess(later, &cfg).ratio, Decimal::ZERO);
}

#[test]
fn engine_otr_accessors_are_windowed() {
    let i = inst("AAA");
    let mut e = RiskEngine::new(RiskLimits::default(), cfg());
    support::register(&mut e, ALGO);
    for _ in 0..3 {
        assert!(fast(&mut e, &i, t0()).is_ok());
    }
    assert_eq!(e.otr_for_algo(ALGO, t0()), Some(Decimal::from(3)));
    let later = t0() + chrono::Duration::seconds(61);
    assert_eq!(e.otr_for_algo(ALGO, later), Some(Decimal::ZERO));
    assert_eq!(e.otr_for_scrip(&i, later), Some(Decimal::ZERO));
    // Window slid: the algo can trade again (cumulative 3 ops would have been 4 > 3).
    assert!(fast(&mut e, &i, later).is_ok());
}

#[test]
fn warning_uses_windowed_ratio() {
    let cfg = OtrConfig {
        max_otr: Decimal::from(50),
        warning_threshold: Decimal::from(40),
        ..OtrConfig::default()
    };
    let mut t = OtrTracker::new();
    for _ in 0..45 {
        t.record_order_placement(t0());
    }
    assert_eq!(t.warning_ratio(t0(), &cfg), Some(Decimal::from(45)));
    let later = t0() + chrono::Duration::seconds(120);
    assert_eq!(t.warning_ratio(later, &cfg), None);
}

#[test]
fn modify_and_cancel_counters_are_separate() {
    let mut t = OtrTracker::new();
    t.record_order_modification(t0());
    t.record_order_modification(t0());
    t.record_order_mod_or_cancel(t0());
    assert_eq!(t.orders_modified, 2);
    assert_eq!(t.orders_cancelled, 1);
    assert_eq!(t.orders_placed, 0);
    assert_eq!(t.day_order_operations(), 3);
    // Both kinds count as one window operation each.
    assert_eq!(
        t.assess(t0(), &OtrConfig::default()).ratio,
        Decimal::from(3)
    );
}

#[test]
fn roll_session_clears_day_stats() {
    let i = inst("AAA");
    let mut e = RiskEngine::new(RiskLimits::default(), cfg());
    support::register(&mut e, ALGO);
    for _ in 0..3 {
        assert!(fast(&mut e, &i, t0()).is_ok());
    }
    e.record_cancellation_for_scrip(ALGO, &i, t0());
    assert!(e.snapshot(t0()).algo_trackers[ALGO].day_order_operations() > 0);
    assert!(e.roll_session(NaiveDate::from_ymd_opt(2026, 1, 6).unwrap()));
    let rolled = e.snapshot(t0());
    for t in rolled
        .algo_trackers
        .values()
        .chain(rolled.scrip_trackers.iter().map(|(_, t)| t))
    {
        assert_eq!(t, &OtrTracker::new());
        assert_eq!(t.day_order_operations(), 0);
        assert_eq!(t.day_otr(), Decimal::ZERO);
    }
    assert_eq!(e.otr_for_algo(ALGO, t0()), Some(Decimal::ZERO));
}
