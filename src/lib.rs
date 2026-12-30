//! # व्यापार・門 tantra-risk
//!
//! Synchronous, deterministic pre-trade risk engine and regulatory compliance validator for Indian equities (NSE / BSE / NFO).
//!
//! # Pre-Trade Risk Gate SLO
//!
//! Under high-throughput algorithmic execution conditions:
//! - **Evaluation Latency**: $p99.99 < 15\,\mu\text{s}$ under burst loads ($p50 < 1\,\mu\text{s}$, $p99 < 5\,\mu\text{s}$)
//! - **Throughput Capacity**: $\ge 50,000$ checks/second burst capacity
//! - **Zero-Allocation Invariant**: Zero heap allocations on the critical evaluation hot path ([`RiskEngine::check_order_fast`])
//! - **Pure Zero-I/O Domain Invariant**: 100% deterministic, in-memory synchronous execution
//!
//! # Core Capabilities
//! - SEBI Retail Algo circular per-algo ID stateful tracking and circuit breaker
//! - Real-time Order-to-Trade Ratio (OTR) calculation & enforcement (overall and scrip-level)
//! - Scrip-wise circuit limits & price band validation
//! - Global emergency kill-switch and per-algo halt controls
//! - Maximum notional, position size, exchange freeze limit slicing, and event-time rate limiting
//! - Dynamic position sizing risk budget gate ([`validate_sizing_request`])
//! - Small-capital options suitability gate ([`evaluate_options_suitability`], [`RiskEngine::check_options_suitability`])
//! - Portfolio single-scrip / underlying / sector concentration gate ([`evaluate_concentration`], [`RiskEngine::check_portfolio_concentration`])
//! - Institutional Prometheus metrics ([`RiskMetrics`]) and OpenTelemetry W3C distributed trace context propagation

// `RiskRefusal` deliberately returns large aggregate payloads (e.g. the embedded
// `SizingRiskRefusal` breakdown) by value so the refusal reason is fully
// diagnosable on the hot path. Boxing the variants would alter the public
// refusal API and every pattern-match in downstream gates, so the
// `clippy::result_large_err` lint is consciously accepted at the crate level.
#![allow(clippy::result_large_err)]

pub mod algo_registry;
pub mod audit;
pub mod concentration_gate;
pub mod context;
pub mod engine;
pub mod error;
pub mod limits;
pub mod metrics;
pub mod modify;
pub mod options_suitability_gate;
pub mod otr;
pub mod refusal;
pub mod shared;
pub mod sizing_gate;
pub mod snapshot;
pub mod state;
pub mod tool_hints;
pub mod trade_plan_gate;

pub use algo_registry::{AlgoIdRegistry, AlgoRegistrationStatus, AlgoRegistryError};
pub use audit::{
    OperatorId, RefusalRecord, ResumeError, RiskControl, RiskGate, RiskObserver, StateChange,
    StateScope,
};
pub use concentration_gate::{
    ConcentrationInput, ConcentrationLimits, ConcentrationReport, InstrumentClassification,
    InstrumentEntry, ProposedExposure, WeightChange, evaluate_concentration,
};
pub use context::{KillSwitchScope, LiquidityCheckContext, MarginCheckContext, PreTradeContext};
pub use engine::{DeferredRefusal, GateRefusal, RiskEngine};
pub use error::RiskError;
pub use limits::{
    DEFAULT_MAX_OTR_EVENTS, DEFAULT_MAX_TRACKED_ALGOS, DEFAULT_MAX_TRACKED_SCRIPS, OrderRateLimit,
    RiskLimits, RiskStrictness,
};
pub use metrics::{RISK_EVAL_BUCKETS, RiskMetrics, global_metrics};
pub use modify::{RestingOrderSnapshot, TradingSpec};
pub use options_suitability_gate::{
    OptionsRiskProfile, OptionsSuitabilityError, OptionsSuitabilityInput, OptionsSuitabilityLimits,
    evaluate_options_suitability,
};
pub use otr::{DEFAULT_MIN_ORDERS_BEFORE_ENFORCEMENT, OtrAssessment, OtrConfig, OtrTracker};
pub use refusal::{ReferenceField, RiskRefusal};
pub use shared::{POISONED_HALT_REASON, SharedRiskEngine};
pub use sizing_gate::{SizingRiskRefusal, validate_sizing_request};
pub use snapshot::{
    RISK_SNAPSHOT_MIN_VERSION, RISK_SNAPSHOT_VERSION, RestoreScope, RiskSnapshot, RiskStatus,
    SnapshotError,
};
pub use state::{AlgoState, GlobalState, HaltCause};
pub use tool_hints::{McpToolAnnotations, ToolRiskHint, risk_classification};
pub use trade_plan_gate::{StopProtectionConfig, validate_stop_update, validate_trade_plan};
