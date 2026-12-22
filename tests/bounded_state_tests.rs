//! Bounded-state tests for gap 0008: counter-based OTR windows and rate-limit history.

mod support;

use chrono::{DateTime, Duration, TimeZone, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use tantra_core::*;
use tantra_risk::*;

fn base() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2025, 8, 1, 10, 0, 0).unwrap()
}

/// kind: 0 = placement, 1 = modification, 2 = cancel, 3 = fill
fn naive_window_otr(events: &[(DateTime<Utc>, u8)], now: DateTime<Utc>, window_ms: u64) -> Decimal {
    let cutoff = now - Duration::milliseconds(window_ms as i64);
    // Eviction is a front-pop of the in-order prefix older than cutoff.
    let live: Vec<_> = events.iter().filter(|(ts, _)| *ts >= cutoff).collect();
    let ops = live.iter().filter(|(_, k)| *k != 3).count() as u64;
    let fills = live.iter().filter(|(_, k)| *k == 3).count() as u64;
    Decimal::from(ops) / Decimal::from(fills.max(1))
}

proptest! {
    #[test]
    fn window_otr_matches_naive(steps in proptest::collection::vec((0u64..5_000, 0u8..4, any::<bool>()), 1..300)) {
        let window_ms = 10_000u64;
        let mut tracker = OtrTracker::new();
        let mut events: Vec<(DateTime<Utc>, u8)> = Vec::new();
        let mut now = base();
        for (dt, kind, query) in steps {
            now += Duration::milliseconds(dt as i64);
            match kind {
                0 => tracker.record_order_placement(now),
                1 => tracker.record_order_modification(now),
                2 => tracker.record_order_mod_or_cancel(now),
                _ => tracker.record_fill(now),
            }
            events.push((now, kind));
            if query {
                let expected = naive_window_otr(&events, now, window_ms);
                prop_assert_eq!(tracker.window_otr(now, window_ms), expected);
                events.retain(|(ts, _)| *ts >= now - Duration::milliseconds(window_ms as i64));
            }
        }
    }
}

#[test]
fn order_history_stays_empty_without_rate_limit() {
    // Default OTR would halt the algo after the grace period; lift it so
    // all 10k orders are approved with `order_rate_limit == None`.
    let otr = OtrConfig {
        max_otr: Decimal::from(1_000_000),
        warning_threshold: Decimal::from(1_000_000),
        ..Default::default()
    };
    let mut engine = RiskEngine::new(RiskLimits::default(), otr);
    support::register(&mut engine, "algo-1");
    let now = Utc::now();
    let req = OrderRequest::with_id(
        uuid::Uuid::from_u128(1),
        InstrumentId::try_new(Exchange::Nse, "INFY").unwrap(),
        OrderSide::Buy,
        OrderType::Market,
        Quantity::from_u64(10),
        "algo-1",
    );
    for _ in 0..10_000 {
        assert!(engine.check_order(&req, now).is_ok());
    }
    assert_eq!(engine.order_history_len(), 0);
}

#[test]
fn otr_event_count_bounded_over_100k_events() {
    let mut tracker = OtrTracker::new();
    let mut now = base();
    let window_ms = 1_000u64;
    // One event per ms, so at most ~1001 events fall within a 1s window.
    for i in 0..100_000u64 {
        now += Duration::milliseconds(1);
        if i % 10 == 0 {
            tracker.record_fill(now);
        } else {
            tracker.record_order_placement(now);
        }
        let _ = tracker.window_otr(now, window_ms);
        assert!(tracker.event_count() <= 1_001);
    }
}
