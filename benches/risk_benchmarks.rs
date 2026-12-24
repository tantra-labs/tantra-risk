//! Microsecond-latency benchmarks for tantra-risk RiskEngine.
//!
//! Target: < 15µs per order check on the pre-trade evaluation loop.
//! Uses Criterion for statistical measurement and regression detection.
use tantra_core::AlgoId;

use chrono::Utc;
use criterion::{Criterion, black_box, criterion_group, criterion_main};
use tantra_core::{Exchange, InstrumentId, OrderRequest, OrderSide, OrderType, Price, Quantity};
use tantra_risk::{OperatorId, OtrConfig, RiskEngine, RiskLimits};

fn make_order_request(algo_id: &str, symbol: &str, qty: u64) -> OrderRequest {
    OrderRequest::with_id(
        uuid::Uuid::from_u128(1),
        InstrumentId::try_new(Exchange::Nse, symbol).unwrap(),
        OrderSide::Buy,
        OrderType::Market,
        Quantity::from_u64(qty),
        algo_id,
    )
}

/// Benchmark: Basic order check with no limits configured.
fn bench_check_order_basic(c: &mut Criterion) {
    let mut engine = RiskEngine::default();
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let req = make_order_request("bench-algo", "RELIANCE", 10);
    let mut now = Utc::now();

    c.bench_function("check_order_basic", |b| {
        b.iter(|| {
            now += chrono::Duration::milliseconds(1);
            let result = engine.check_order(black_box(&req), black_box(now));
            let _ = black_box(result);
        })
    });
}

/// Benchmark: Order check with price band validation.
fn bench_check_order_with_price_band(c: &mut Criterion) {
    let mut engine = RiskEngine::default();
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let band = tantra_core::PriceBand::try_new(
        Price::from_rupees("2000.00").unwrap(),
        Price::from_rupees("3000.00").unwrap(),
        Price::from_rupees("2500.00").unwrap(),
    )
    .unwrap();
    engine.set_price_band(
        InstrumentId::try_new(Exchange::Nse, "RELIANCE").unwrap(),
        band,
    );
    let req = make_order_request("bench-algo", "RELIANCE", 10);
    let mut now = Utc::now();

    c.bench_function("check_order_with_price_band", |b| {
        b.iter(|| {
            now += chrono::Duration::milliseconds(1);
            let result = engine.check_order(black_box(&req), black_box(now));
            let _ = black_box(result);
        })
    });
}

/// Benchmark: Order check with OTR tracking (multiple orders).
fn bench_check_order_with_otr(c: &mut Criterion) {
    let mut engine = RiskEngine::default();
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let req = make_order_request("bench-algo", "RELIANCE", 10);
    let mut now = Utc::now();

    c.bench_function("check_order_with_otr", |b| {
        b.iter(|| {
            now += chrono::Duration::milliseconds(1);
            let result = engine.check_order(black_box(&req), black_box(now));
            let _ = black_box(result);
        })
    });
}

/// Benchmark: Order check with freeze limit validation.
fn bench_check_order_with_freeze_limit(c: &mut Criterion) {
    let mut limits = RiskLimits::default();
    limits.freeze_limits.insert(
        InstrumentId::try_new(Exchange::Nse, "NIFTY").unwrap(),
        Quantity::from_u64(1800),
    );
    let mut engine = RiskEngine::new(limits, OtrConfig::default());
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let req = make_order_request("bench-algo", "NIFTY", 100);
    let mut now = Utc::now();

    c.bench_function("check_order_with_freeze_limit", |b| {
        b.iter(|| {
            now += chrono::Duration::milliseconds(1);
            let result = engine.check_order(black_box(&req), black_box(now));
            let _ = black_box(result);
        })
    });
}

/// Benchmark: Order check with notional limit.
fn bench_check_order_with_notional_limit(c: &mut Criterion) {
    let limits = RiskLimits {
        max_notional_per_order: Some(rust_decimal::Decimal::from(2_500_000)),
        ..Default::default()
    };
    let mut engine = RiskEngine::new(limits, OtrConfig::default());
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let req = OrderRequest::with_id(
        uuid::Uuid::from_u128(1),
        InstrumentId::try_new(Exchange::Nse, "RELIANCE").unwrap(),
        OrderSide::Buy,
        OrderType::Limit(Price::from_rupees("3000.00").unwrap()),
        Quantity::from_u64(1000),
        "bench-algo",
    );
    let mut now = Utc::now();

    c.bench_function("check_order_with_notional_limit", |b| {
        b.iter(|| {
            now += chrono::Duration::milliseconds(1);
            let result = engine.check_order(black_box(&req), black_box(now));
            let _ = black_box(result);
        })
    });
}

/// Benchmark: check_order_fast (zero-allocation path) with pre-registered algo.
fn bench_check_order_fast(c: &mut Criterion) {
    let mut engine = RiskEngine::default();
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let mut now = Utc::now();

    c.bench_function("check_order_fast", |b| {
        b.iter(|| {
            now += chrono::Duration::milliseconds(1);
            let result = engine.check_order_fast(
                black_box("bench-algo"),
                black_box(&InstrumentId::try_new(Exchange::Nse, "RELIANCE").unwrap()),
                black_box(OrderSide::Buy),
                black_box(Quantity::from_u64(10)),
                black_box(None),
                black_box(now),
            );
            let _ = black_box(result);
        })
    });
}

/// Benchmark: Multiple sequential order checks (realistic throughput scenario).
fn bench_sequential_order_checks(c: &mut Criterion) {
    let mut engine = RiskEngine::default();
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let mut now = Utc::now();

    c.bench_function("sequential_order_checks", |b| {
        b.iter(|| {
            for i in 0..100u64 {
                let req = make_order_request("bench-algo", "RELIANCE", i + 1);
                now += chrono::Duration::milliseconds(1);
                let result = engine.check_order(black_box(&req), black_box(now));
                let _ = black_box(result);
            }
        })
    });
}

/// Benchmark: OTR breach scenario (algo gets halted after threshold).
fn bench_otr_breach(c: &mut Criterion) {
    let limits = RiskLimits::default();
    let otr_config = OtrConfig {
        max_otr: rust_decimal::Decimal::from(10),
        min_orders_before_enforcement: 5,
        warning_threshold: rust_decimal::Decimal::from(40),
        window_1min_ms: 60_000,
        window_5min_ms: 300_000,
        halt_cooldown_ms: 0,
    };
    let mut engine = RiskEngine::new(limits, otr_config);
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("breach-algo"),
        Utc::now(),
    );
    let req = make_order_request("breach-algo", "WIPRO", 1);
    let mut now = Utc::now();

    c.bench_function("otr_breach", |b| {
        b.iter(|| {
            now += chrono::Duration::milliseconds(1);
            let result = engine.check_order(black_box(&req), black_box(now));
            let _ = black_box(result);
        })
    });
}

criterion_group!(
    risk_benches,
    bench_check_order_basic,
    bench_check_order_with_price_band,
    bench_check_order_with_otr,
    bench_check_order_with_freeze_limit,
    bench_check_order_with_notional_limit,
    bench_check_order_fast,
    bench_sequential_order_checks,
    bench_otr_breach,
);

criterion_main!(risk_benches);
