//! Gap 0013: Prometheus label cardinality must stay bounded under forged
//! `algo_id` / scrip input. Single `#[test]` because the metrics are a global
//! singleton shared by every engine in the process.

#![cfg(feature = "prometheus-metrics")]

mod support;

use chrono::{DateTime, Duration, Utc};
use tantra_core::{Exchange, InstrumentId, OrderSide, Quantity};
use tantra_risk::metrics::{MAX_SCRIP_LABELS, OTHER_SCRIP_LABEL, UNREGISTERED_ALGO_LABEL};
use tantra_risk::{OtrConfig, RiskEngine, RiskLimits, global_metrics};

fn series_count() -> usize {
    global_metrics()
        .registry()
        .gather()
        .iter()
        .filter(|f| {
            f.get_name().starts_with("risk_") && f.get_name() != "risk_eval_duration_seconds"
        })
        .map(|f| f.get_metric().len())
        .sum()
}

fn has_label(value: &str) -> bool {
    global_metrics().registry().gather().iter().any(|f| {
        f.get_metric()
            .iter()
            .any(|m| m.get_label().iter().any(|l| l.get_value() == value))
    })
}

#[test]
fn bogus_algo_ids_and_scrips_do_not_grow_series() {
    let mut engine = RiskEngine::new(RiskLimits::default(), OtrConfig::default());
    support::register(&mut engine, "real-algo");
    let mut now: DateTime<Utc> = Utc::now();
    let qty = Quantity::from_u64(1);
    let reliance = InstrumentId::try_new(Exchange::Nse, "RELIANCE").unwrap();

    // Registered id gets its own series.
    now += Duration::seconds(1);
    let _ = engine.check_order_fast("real-algo", &reliance, OrderSide::Buy, qty, None, now);
    assert!(has_label("real-algo"));

    // Warm up one bogus call so the "unregistered" series exist, then baseline.
    now += Duration::seconds(1);
    let _ = engine.check_order_fast("bogus-warm", &reliance, OrderSide::Buy, qty, None, now);
    assert!(has_label(UNREGISTERED_ALGO_LABEL));
    let baseline = series_count();

    for i in 0..10_000 {
        now += Duration::seconds(1);
        let id = format!("forged-{i}");
        let sym = format!("SYM{i}");
        let inst = InstrumentId::try_new(Exchange::Nse, &sym).unwrap();
        let _ = engine.check_order_fast(&id, &inst, OrderSide::Buy, qty, None, now);
    }
    let after_fast = series_count();
    // Only new refusal rule names may add series; never one per forged id.
    assert!(
        after_fast <= baseline + 20,
        "fast path grew series {baseline} -> {after_fast}"
    );
    assert!(!has_label("forged-9999"));

    // Registered algo cycling through 10k scrips: scrip label capped (+ "*", "other").
    for i in 0..10_000 {
        now += Duration::seconds(1);
        let sym = format!("SCRIP{i}");
        let inst = InstrumentId::try_new(Exchange::Nse, &sym).unwrap();
        let _ = engine.check_order_fast("real-algo", &inst, OrderSide::Buy, qty, None, now);
    }
    assert!(!has_label("SCRIP9999"));
    assert!(
        series_count() <= after_fast + 20,
        "scrip label growth: {} -> {}",
        after_fast,
        series_count()
    );
    check_order_path_bounds_series_and_caps_scrips();
}

fn check_order_path_bounds_series_and_caps_scrips() {
    use tantra_core::{OrderRequest, OrderType};
    let limits = RiskLimits {
        max_tracked_algos: Some(100_000),
        max_tracked_scrips: Some(100_000),
        ..Default::default()
    };
    let mut engine = RiskEngine::new(
        limits,
        OtrConfig {
            max_otr: rust_decimal::Decimal::from(1_000_000_000u64),
            warning_threshold: rust_decimal::Decimal::from(1_000_000_000u64),
            ..Default::default()
        },
    );
    support::register(&mut engine, "real-algo-2");
    let mut now: DateTime<Utc> = Utc::now();
    let mk = |i: u128, sym: &str, algo: &str| {
        OrderRequest::with_id(
            uuid::Uuid::from_u128(i),
            InstrumentId::try_new(Exchange::Nse, sym).unwrap(),
            OrderSide::Buy,
            OrderType::Market,
            Quantity::from_u64(1),
            algo,
        )
    };
    now += Duration::seconds(1);
    let _ = engine.check_order(&mk(0, "WARM", "bogus-warm"), now);
    let baseline = series_count();
    for i in 1..=10_000u128 {
        now += Duration::seconds(1);
        let _ = engine.check_order(&mk(i, &format!("Q{i}"), &format!("forged2-{i}")), now);
    }
    // Empty algo id also goes to the constant label.
    let _ = engine.check_order(&mk(99_999, "WARM", ""), now);
    assert!(series_count() <= baseline + 20);
    assert!(!has_label("forged2-9999"));

    for i in 0..10_000u128 {
        now += Duration::seconds(1);
        let r = engine.check_order(&mk(i + 20_000, &format!("W{i}"), "real-algo-2"), now);
        assert!(r.is_ok(), "{r:?}");
    }
    assert!(has_label("real-algo-2"));
    assert!(has_label(OTHER_SCRIP_LABEL));
    assert!(!has_label("W9999"));
    let scrip_values: std::collections::HashSet<String> = global_metrics()
        .registry()
        .gather()
        .iter()
        .filter(|f| f.get_name() == "risk_otr_current_ratio")
        .flat_map(|f| f.get_metric().to_vec())
        .flat_map(|m| m.get_label().to_vec())
        .filter(|l| l.get_name() == "scrip")
        .map(|l| l.get_value().to_string())
        .collect();
    assert!(scrip_values.len() <= MAX_SCRIP_LABELS + 2);
}
