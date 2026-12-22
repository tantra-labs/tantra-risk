//! Bounded tracker capacity tests for gap 0008 item 3 (fail-closed `CapacityExceeded`).

mod support;

use chrono::{DateTime, Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::*;
use tantra_risk::*;

fn now0() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2025, 8, 1, 10, 0, 0).unwrap()
}

fn otr() -> OtrConfig {
    OtrConfig {
        max_otr: Decimal::from(1_000_000),
        warning_threshold: Decimal::from(1_000_000),
        ..Default::default()
    }
}

fn inst(sym: &str) -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, sym).unwrap()
}

fn order(i: u128, sym: &str, algo: &str) -> OrderRequest {
    OrderRequest::with_id(
        uuid::Uuid::from_u128(i),
        inst(sym),
        OrderSide::Buy,
        OrderType::Market,
        Quantity::from_u64(10),
        algo,
    )
}

#[allow(clippy::result_large_err)]
fn fast(e: &mut RiskEngine, algo: &str, sym: &str, now: DateTime<Utc>) -> Result<(), RiskRefusal> {
    e.check_order_fast(
        algo,
        &inst(sym),
        OrderSide::Buy,
        Quantity::from_u64(10),
        None,
        now,
    )
}

#[test]
fn defaults_present_and_zero_invalid() {
    const { assert!(DEFAULT_MAX_TRACKED_ALGOS > 0) };
    const { assert!(DEFAULT_MAX_TRACKED_SCRIPS > 0) };
    const { assert!(DEFAULT_MAX_OTR_EVENTS > 0) };
    assert!(RiskLimits::default().is_valid());
    for l in [
        RiskLimits {
            max_tracked_algos: Some(0),
            ..Default::default()
        },
        RiskLimits {
            max_tracked_scrips: Some(0),
            ..Default::default()
        },
        RiskLimits {
            max_otr_events_per_tracker: Some(0),
            ..Default::default()
        },
    ] {
        assert!(!l.is_valid());
    }
}

#[test]
fn slow_path_algo_cap_refuses_new_algo_only() {
    let limits = RiskLimits {
        max_tracked_algos: Some(2),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, otr());
    for a in ["a1", "a2", "a3"] {
        support::register(&mut e, a);
    }
    let now = now0();
    assert!(e.check_order(&order(1, "INFY", "a1"), now).is_ok());
    assert!(e.check_order(&order(2, "INFY", "a2"), now).is_ok());
    let r = e.check_order(&order(3, "INFY", "a3"), now).unwrap_err();
    assert_eq!(r.rule(), "capacity_exceeded");
    assert!(e.check_order(&order(4, "INFY", "a1"), now).is_ok());
    assert_eq!(e.tracked_algo_count(), 2);
}

#[test]
fn fast_path_algo_cap_refuses_new_algo_only() {
    let limits = RiskLimits {
        max_tracked_algos: Some(2),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, otr());
    for a in ["a1", "a2", "a3"] {
        support::register(&mut e, a);
    }
    let now = now0();
    assert!(fast(&mut e, "a1", "INFY", now).is_ok());
    assert!(fast(&mut e, "a2", "INFY", now).is_ok());
    let r = fast(&mut e, "a3", "INFY", now).unwrap_err();
    assert_eq!(r.rule(), "capacity_exceeded");
    assert!(fast(&mut e, "a1", "INFY", now).is_ok());
    assert_eq!(e.tracked_algo_count(), 2);
}

#[test]
fn slow_and_fast_scrip_cap() {
    let limits = RiskLimits {
        max_tracked_scrips: Some(2),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, otr());
    support::register(&mut e, "a1");
    let now = now0();
    assert!(e.check_order(&order(1, "INFY", "a1"), now).is_ok());
    assert!(fast(&mut e, "a1", "TCS", now).is_ok());
    let r = e.check_order(&order(2, "SBIN", "a1"), now).unwrap_err();
    assert_eq!(r.rule(), "capacity_exceeded");
    let r = fast(&mut e, "a1", "WIPRO", now).unwrap_err();
    assert_eq!(r.rule(), "capacity_exceeded");
    assert!(e.check_order(&order(3, "INFY", "a1"), now).is_ok());
    assert!(fast(&mut e, "a1", "TCS", now).is_ok());
    assert_eq!(e.tracked_scrip_count(), 2);
}

#[test]
fn event_cap_slow_path_refuses_sixth_placement() {
    let limits = RiskLimits {
        max_otr_events_per_tracker: Some(5),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, otr());
    support::register(&mut e, "a1");
    let now = now0();
    for i in 0..5u128 {
        assert!(
            e.check_order(
                &order(i, "INFY", "a1"),
                now + Duration::milliseconds(i as i64)
            )
            .is_ok()
        );
    }
    let r = e
        .check_order(&order(9, "INFY", "a1"), now + Duration::milliseconds(10))
        .unwrap_err();
    assert_eq!(r.rule(), "capacity_exceeded");
    assert!(
        matches!(r, RiskRefusal::CapacityExceeded { ref resource, limit: 5 } if resource == "otr_events")
    );
}

#[test]
fn event_cap_fast_path_refuses_sixth_placement_but_fills_recorded() {
    let limits = RiskLimits {
        max_otr_events_per_tracker: Some(5),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, otr());
    support::register(&mut e, "a1");
    let now = now0();
    for i in 0..5 {
        assert!(fast(&mut e, "a1", "INFY", now + Duration::milliseconds(i)).is_ok());
    }
    let r = fast(&mut e, "a1", "INFY", now + Duration::milliseconds(10)).unwrap_err();
    assert_eq!(r.rule(), "capacity_exceeded");
    // Window expiry frees the tracker again.
    assert!(fast(&mut e, "a1", "INFY", now + Duration::minutes(10)).is_ok());
}
