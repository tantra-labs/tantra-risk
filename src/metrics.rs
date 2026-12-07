//! Institutional Prometheus metrics for pre-trade risk engine observability.
//!
//! # Pre-Trade Risk Gate Service Level Objective (SLO)
//!
//! Under institutional Indian market microstructure rules (NSE / BSE / SEBI),
//! the pre-trade risk gate sits directly on the deterministic execution path.
//!
//! - **Latency Target**: $p99.99 < 15\,\mu\text{s}$ ($p50 < 1\,\mu\text{s}$, $p99 < 5\,\mu\text{s}$)
//! - **Throughput Capacity**: $\ge 50,000$ order checks/second burst load
//! - **Allocation Invariant**: Zero heap allocations on the `check_order_fast`
//!   approve path in steady state (trackers registered, sliding-window buffers at
//!   capacity), verified by `tests/alloc_free_fast_path_tests.rs`. The slower
//!   `check_order` / `check_decision` pipelines and all refusal paths may allocate.
//!
//! **`check_order_fast` is the SLA path**; latency and allocation guarantees apply
//! to it only, and REST/actor callers that need the SLA should route to it.
//!
//! # Exported Telemetry
//!
//! - `risk_eval_duration_seconds`: Evaluation latency histogram with sub-microsecond buckets
//!   (100ns, 250ns, 500ns, 1µs, 5µs, 15µs, 50µs, 100µs).
//! - `risk_orders_evaluated_total{algo_id, result="approved"|"rejected"}`: Evaluated decisions.
//! - `risk_breaches_total{algo_id, rule_name}`: Individual regulatory and risk rule violations.
//! - `risk_otr_current_ratio{algo_id, scrip}`: Active rolling Order-to-Trade Ratio.

//!
//! # Cargo feature `prometheus-metrics` (default on)
//!
//! With the feature off (e.g. `wasm32-unknown-unknown`, gap 0015) [`RiskMetrics`]
//! is a zero-cost no-op with the same recording API, and [`EvalTimer`] never
//! reads the clock, keeping the crate free of `std::time::Instant`.

use crate::algo_registry::AlgoIdRegistry;

/// Constant `algo_id` label for every id absent from the SEBI registry (gap 0013).
pub const UNREGISTERED_ALGO_LABEL: &str = "unregistered";
/// Constant `scrip` label for symbols beyond the distinct-scrip cap.
pub const OTHER_SCRIP_LABEL: &str = "other";
/// Aggregate (algo-wide) `scrip` label.
pub const ALL_SCRIPS_LABEL: &str = "*";
/// Maximum distinct scrip label values before overflow maps to `"other"`.
pub const MAX_SCRIP_LABELS: usize = 64;

/// Single label policy for caller-supplied `algo_id`: registered ids keep their
/// own series, everything else maps to [`UNREGISTERED_ALGO_LABEL`]. Constant-time
/// and allocation-free; any observer adapter must label through this helper.
#[inline]
pub fn algo_label<'a>(registry: &AlgoIdRegistry, algo_id: &'a str) -> &'a str {
    if registry.is_known(algo_id) {
        algo_id
    } else {
        UNREGISTERED_ALGO_LABEL
    }
}

/// Standard sub-microsecond histogram buckets for pre-trade risk evaluation.
///
/// Configured specifically to measure nanosecond and microsecond resolution:
/// - 100 ns (0.00000010)
/// - 250 ns (0.00000025)
/// - 500 ns (0.00000050)
/// - 1 µs   (0.00000100)
/// - 5 µs   (0.00000500)
/// - 15 µs  (0.00001500) - Regulatory & SLO ceiling
/// - 50 µs  (0.00005000)
/// - 100 µs (0.00010000)
pub const RISK_EVAL_BUCKETS: &[f64] = &[
    0.000_000_100, // 100 ns
    0.000_000_250, // 250 ns
    0.000_000_500, // 500 ns
    0.000_001_000, // 1 µs
    0.000_005_000, // 5 µs
    0.000_015_000, // 15 µs (Pre-Trade SLO ceiling)
    0.000_050_000, // 50 µs
    0.000_100_000, // 100 µs
];

/// Evaluation timer: wall-clock when `prometheus-metrics` is on, inert otherwise.
#[derive(Clone, Copy)]
pub struct EvalTimer(#[cfg(feature = "prometheus-metrics")] std::time::Instant);

impl EvalTimer {
    /// Start timing (no clock read without `prometheus-metrics`).
    #[inline]
    pub fn start() -> Self {
        #[cfg(feature = "prometheus-metrics")]
        {
            Self(std::time::Instant::now())
        }
        #[cfg(not(feature = "prometheus-metrics"))]
        {
            Self()
        }
    }

    /// Elapsed seconds (always `0.0` without `prometheus-metrics`).
    #[inline]
    pub fn elapsed_secs(&self) -> f64 {
        #[cfg(feature = "prometheus-metrics")]
        {
            self.0.elapsed().as_secs_f64()
        }
        #[cfg(not(feature = "prometheus-metrics"))]
        {
            0.0
        }
    }
}

#[cfg(not(feature = "prometheus-metrics"))]
mod noop {
    use super::AlgoIdRegistry;

    /// No-op metrics collector (feature `prometheus-metrics` disabled).
    #[derive(Clone, Copy, Debug, Default)]
    pub struct RiskMetrics;

    impl RiskMetrics {
        /// Always succeeds.
        pub fn new() -> Result<Self, std::convert::Infallible> {
            Ok(Self)
        }
        /// No-op.
        #[inline]
        pub fn record_evaluation_duration(&self, _duration_seconds: f64) {}
        /// No-op.
        #[inline]
        pub fn record_order_evaluated(&self, _r: &AlgoIdRegistry, _algo_id: &str, _approved: bool) {
        }
        /// No-op.
        #[inline]
        pub fn record_breach(&self, _r: &AlgoIdRegistry, _algo_id: &str, _rule_name: &str) {}
        /// No-op.
        #[inline]
        pub fn set_otr_ratio(
            &self,
            _r: &AlgoIdRegistry,
            _algo_id: &str,
            _scrip: &str,
            _ratio: f64,
        ) {
        }
    }

    static NOOP: RiskMetrics = RiskMetrics;

    /// Reference to the no-op collector.
    #[inline]
    pub fn global_metrics() -> &'static RiskMetrics {
        &NOOP
    }
}
#[cfg(not(feature = "prometheus-metrics"))]
pub use noop::{RiskMetrics, global_metrics};

#[cfg(feature = "prometheus-metrics")]
mod prom {
    use super::*;
    use std::collections::HashSet;
    use std::sync::{LazyLock, Mutex};

    /// Pre-trade risk gate Prometheus metrics collector.
    #[derive(Clone)]
    pub struct RiskMetrics {
        registry: prometheus::Registry,
        pub eval_duration: prometheus::Histogram,
        pub orders_evaluated: prometheus::CounterVec,
        pub breaches: prometheus::CounterVec,
        pub otr_ratio: prometheus::GaugeVec,
        seen_scrips: std::sync::Arc<Mutex<HashSet<String>>>,
    }

    impl RiskMetrics {
        /// Initialize a new RiskMetrics registry and register all pre-trade risk metrics.
        pub fn new() -> Result<Self, prometheus::Error> {
            let registry = prometheus::Registry::new();

            // 1. Evaluation duration histogram with sub-microsecond buckets
            let hist_opts = prometheus::HistogramOpts::new(
                "risk_eval_duration_seconds",
                "prometheus::Histogram of pre-trade risk evaluation latency in seconds",
            )
            .buckets(RISK_EVAL_BUCKETS.to_vec());
            let eval_duration = prometheus::Histogram::with_opts(hist_opts)?;
            registry.register(Box::new(eval_duration.clone()))?;

            // 2. Orders evaluated counter (labels: algo_id, result)
            let orders_opts = prometheus::Opts::new(
                "risk_orders_evaluated_total",
                "Total number of orders evaluated by pre-trade risk gate",
            );
            let orders_evaluated =
                prometheus::CounterVec::new(orders_opts, &["algo_id", "result"])?;
            registry.register(Box::new(orders_evaluated.clone()))?;

            // 3. Breaches counter (labels: algo_id, rule_name)
            let breach_opts = prometheus::Opts::new(
                "risk_breaches_total",
                "Total number of pre-trade risk and regulatory rule breaches",
            );
            let breaches = prometheus::CounterVec::new(breach_opts, &["algo_id", "rule_name"])?;
            registry.register(Box::new(breaches.clone()))?;

            // 4. Current OTR ratio gauge (labels: algo_id, scrip)
            let otr_opts = prometheus::Opts::new(
                "risk_otr_current_ratio",
                "Active rolling Order-to-Trade Ratio (OTR) per algo_id and scrip",
            );
            let otr_ratio = prometheus::GaugeVec::new(otr_opts, &["algo_id", "scrip"])?;
            registry.register(Box::new(otr_ratio.clone()))?;

            Ok(Self {
                registry,
                eval_duration,
                orders_evaluated,
                breaches,
                otr_ratio,
                seen_scrips: std::sync::Arc::default(),
            })
        }

        /// Record risk evaluation latency in seconds.
        #[inline]
        pub fn record_evaluation_duration(&self, duration_seconds: f64) {
            self.eval_duration.observe(duration_seconds);
        }

        /// Record an evaluated order decision (approved or rejected).
        /// The `algo_id` label is sanitised through [`algo_label`].
        #[inline]
        pub fn record_order_evaluated(
            &self,
            registry: &AlgoIdRegistry,
            algo_id: &str,
            approved: bool,
        ) {
            let result = if approved { "approved" } else { "rejected" };
            self.orders_evaluated
                .with_label_values(&[algo_label(registry, algo_id), result])
                .inc();
        }

        /// Record a rule breach. The `algo_id` label is sanitised through [`algo_label`].
        #[inline]
        pub fn record_breach(&self, registry: &AlgoIdRegistry, algo_id: &str, rule_name: &str) {
            self.breaches
                .with_label_values(&[algo_label(registry, algo_id), rule_name])
                .inc();
        }

        /// Set current active rolling OTR ratio for an algo and scrip. The algo label
        /// is sanitised through [`algo_label`]; the scrip label is capped at
        /// [`MAX_SCRIP_LABELS`] distinct values, the rest mapping to `"other"`.
        #[inline]
        pub fn set_otr_ratio(
            &self,
            registry: &AlgoIdRegistry,
            algo_id: &str,
            scrip: &str,
            ratio: f64,
        ) {
            let scrip = self.scrip_label(scrip);
            self.otr_ratio
                .with_label_values(&[algo_label(registry, algo_id), scrip])
                .set(ratio);
        }

        fn scrip_label<'a>(&self, scrip: &'a str) -> &'a str {
            if scrip == ALL_SCRIPS_LABEL {
                return scrip;
            }
            let mut seen = self
                .seen_scrips
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if seen.contains(scrip) {
                scrip
            } else if seen.len() < MAX_SCRIP_LABELS {
                seen.insert(scrip.to_string());
                scrip
            } else {
                OTHER_SCRIP_LABEL
            }
        }

        /// Access the underlying Prometheus registry.
        pub fn registry(&self) -> &prometheus::Registry {
            &self.registry
        }

        /// Export registered Prometheus metrics as UTF-8 Prometheus text format.
        pub fn export_metrics(&self) -> Result<String, prometheus::Error> {
            let metric_families = self.registry.gather();
            let encoder = prometheus::TextEncoder::new();
            let mut buffer = Vec::new();
            prometheus::Encoder::encode(&encoder, &metric_families, &mut buffer)?;
            String::from_utf8(buffer).map_err(|e| {
                prometheus::Error::Msg(format!("Prometheus text conversion failed: {e}"))
            })
        }
    }

    /// Global lazy-initialized singleton metrics collector.
    pub static GLOBAL_RISK_METRICS: LazyLock<RiskMetrics> = LazyLock::new(|| {
        RiskMetrics::new().expect("Failed to initialize global pre-trade risk metrics collector")
    });

    /// Get a reference to the global pre-trade risk metrics collector.
    #[inline]
    pub fn global_metrics() -> &'static RiskMetrics {
        &GLOBAL_RISK_METRICS
    }
}
#[cfg(feature = "prometheus-metrics")]
pub use prom::*;
