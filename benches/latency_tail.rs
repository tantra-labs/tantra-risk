//! True tail-latency measurement for `RiskEngine::check_order_fast` (gap 0015).
//!
//! Times 1_000_000 steady-state approve calls individually and prints
//! p50/p99/p99.9/p99.99/max in microseconds. Exits non-zero when p99.99
//! exceeds the 15 us SLA budget, unless `TANTRA_LATENCY_TAIL_ENFORCE=0`
//! (noisy shared CI hosts may set it to 0 and treat the output as
//! informational). Default is to enforce.
use tantra_core::AlgoId;

use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

use chrono::Utc;
use rust_decimal::Decimal;
use tantra_core::{Exchange, InstrumentId, OrderSide, Quantity};
use tantra_risk::{OperatorId, OtrConfig, RiskEngine, RiskLimits};

const WARMUP: usize = 10_000;
const SAMPLES: usize = 1_000_000;
const BUDGET_NS: u64 = 15_000;

fn percentile(sorted: &[u64], p: f64) -> u64 {
    let idx = ((sorted.len() as f64) * p / 100.0).ceil() as usize;
    sorted[idx.clamp(1, sorted.len()) - 1]
}

fn us(ns: u64) -> f64 {
    ns as f64 / 1000.0
}

fn main() -> ExitCode {
    // OTR ceiling lifted so every call approves (no fills are reported).
    let otr = OtrConfig {
        max_otr: Decimal::from(1_000_000_000u64),
        warning_threshold: Decimal::from(1_000_000_000u64),
        ..Default::default()
    };
    let mut engine = RiskEngine::new(RiskLimits::default(), otr);
    let _ = engine.register_algo_by(
        &OperatorId::service("bench"),
        &AlgoId::new("bench-algo"),
        Utc::now(),
    );
    let instrument = InstrumentId::try_new(Exchange::Nse, "RELIANCE").unwrap();
    let qty = Quantity::from_u64(10);
    let mut now = Utc::now();

    #[allow(clippy::result_large_err)] // RiskRefusal is the crate's public error type
    let call = |engine: &mut RiskEngine, now: &mut chrono::DateTime<Utc>| {
        *now += chrono::Duration::seconds(1);
        engine.check_order_fast(
            black_box("bench-algo"),
            black_box(&instrument),
            black_box(OrderSide::Buy),
            black_box(qty),
            black_box(None),
            black_box(*now),
        )
    };

    for _ in 0..WARMUP {
        assert!(call(&mut engine, &mut now).is_ok(), "warmup must approve");
    }

    let mut samples: Vec<u64> = Vec::with_capacity(SAMPLES);
    for _ in 0..SAMPLES {
        let start = Instant::now();
        let result = call(&mut engine, &mut now);
        let elapsed = start.elapsed().as_nanos() as u64;
        assert!(black_box(result).is_ok(), "every call must approve");
        samples.push(elapsed);
    }
    samples.sort_unstable();

    let p9999 = percentile(&samples, 99.99);
    println!("check_order_fast latency over {SAMPLES} calls (us):");
    println!("  p50     {:8.3}", us(percentile(&samples, 50.0)));
    println!("  p99     {:8.3}", us(percentile(&samples, 99.0)));
    println!("  p99.9   {:8.3}", us(percentile(&samples, 99.9)));
    println!("  p99.99  {:8.3}", us(p9999));
    println!("  max     {:8.3}", us(samples[samples.len() - 1]));

    let enforce = std::env::var("TANTRA_LATENCY_TAIL_ENFORCE").map_or(true, |v| v != "0");
    if p9999 > BUDGET_NS {
        println!(
            "p99.99 {:.3} us exceeds {:.1} us budget",
            us(p9999),
            us(BUDGET_NS)
        );
        if enforce {
            return ExitCode::FAILURE;
        }
        println!("TANTRA_LATENCY_TAIL_ENFORCE=0: informational only");
    }
    ExitCode::SUCCESS
}
