//! The synchronous, deterministic Risk Gate (`tantra-risk`).
//!
//! A pure synchronous module that cannot be bypassed by LLMs or strategies.
//! Operates between Strategy Decision / Execution Request and the Broker Executor.

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use tantra_core::{
    AccountId, AlgoId, Decision, Exchange, FillReport, InstrumentId, ModifyRequest, OrderRequest,
    OrderSide, OrderType, PositionSizingRequest, Price, PriceBand, Quantity, RiskBudget,
    TraceContext,
};

use tantra_core::OptionsCapitalCheck;

use crate::error::RiskError;
use crate::sizing_gate::SizingRiskRefusal;
use crate::trade_plan_gate::{StopProtectionConfig, validate_stop_update, validate_trade_plan};

use crate::algo_registry::AlgoIdRegistry;
use crate::concentration_gate::{
    ConcentrationInput, ConcentrationLimits, ConcentrationReport, evaluate_concentration,
};
use crate::context::{KillSwitchScope, PreTradeContext};
use crate::limits::RiskLimits;
use crate::modify::{RestingOrderSnapshot, TradingSpec};
use crate::options_suitability_gate::{
    OptionsSuitabilityError, OptionsSuitabilityInput, OptionsSuitabilityLimits,
    evaluate_options_suitability,
};
use crate::otr::{OtrConfig, OtrTracker};
use crate::refusal::{ReferenceField, RiskRefusal};
use crate::state::{AlgoState, GlobalState, HaltCause, MarketCircuitHalt};

/// Synchronous, deterministic risk engine.
#[derive(Debug, Clone)]
pub struct RiskEngine {
    /// Global trading state (Active, ReduceOnly, Halted)
    pub(crate) global_state: GlobalState,
    /// Market-wide index circuit breaker status (10%, 15%, 20%)
    pub(crate) market_circuit: Option<MarketCircuitHalt>,
    /// Per-algo ID operational states, keyed on the typed [`AlgoId`] (gap 0012
    /// item 3). Interning (item 4) is not done: the key hashes and compares
    /// exactly like the `String` it replaced.
    pub(crate) algo_states: HashMap<AlgoId, AlgoState>,
    /// Per-algo OTR trackers
    pub(crate) algo_trackers: HashMap<AlgoId, OtrTracker>,
    /// Per-scrip OTR trackers
    pub(crate) scrip_trackers: HashMap<InstrumentId, OtrTracker>,
    /// Scrips halted by a per-scrip OTR breach (halt time). Only the scrip is
    /// refused; the algo's other instruments are unaffected. Cleared at session
    /// rollover and after `halt_cooldown_ms`.
    pub(crate) scrip_halts: HashMap<InstrumentId, DateTime<Utc>>,
    /// SEBI Algo ID registry for registered/active algo validation.
    pub(crate) algo_registry: AlgoIdRegistry,
    /// Refusal counters by rule name
    pub(crate) refusal_counts: HashMap<String, u64>,
    /// Set only inside `check_order_deferring_exit`: liftable refusals are parked, not recorded.
    defer_exit: bool,
    /// The liftable refusal parked by the current deferring check.
    deferred: Option<DeferredRefusal>,
    /// Cumulative daily notional turnover in INR per algo
    pub(crate) cumulative_turnover: HashMap<AlgoId, Decimal>,
    /// Cumulative daily realized PnL in INR per algo
    pub(crate) cumulative_pnl: HashMap<AlgoId, Decimal>,
    /// OTR regulatory configuration
    otr_config: OtrConfig,
    /// Hard risk limits
    pub(crate) limits: RiskLimits,
    /// Scrip-wise price bands / circuit limits
    pub(crate) price_bands: HashMap<InstrumentId, PriceBand>,
    /// Per-instrument lot/tick reference data (not snapshotted, like price bands).
    trading_specs: HashMap<InstrumentId, TradingSpec>,
    /// Restricted instruments: new placements and modifies are refused (not snapshotted).
    restricted: HashSet<InstrumentId>,
    /// Account kill switches (account to reason); keyed on `OrderRequest::client_id`.
    pub(crate) account_halts: HashMap<AccountId, String>,
    /// MCP kill switch reason, when engaged; read through [`RiskEngine::check_mcp_gate`].
    pub(crate) mcp_halt: Option<String>,
    /// Timestamps of recently approved orders for rate limiting
    pub(crate) order_history: VecDeque<DateTime<Utc>>,
    /// Per-account approved-order timestamps (per-account rate window); cleared on roll.
    pub(crate) order_history_by_account: HashMap<AccountId, VecDeque<DateTime<Utc>>>,
    /// Per-account realized daily loss (positive INR); cleared on session roll.
    pub(crate) daily_loss_by_account: HashMap<AccountId, Decimal>,
    /// Cumulative daily realized loss (positive number representing loss in INR)
    pub(crate) daily_loss: Decimal,
    /// Trading day (IST) the day-scoped counters belong to; `None` until first roll.
    pub(crate) session_day: Option<NaiveDate>,
    /// Per-algo realized daily loss (positive INR); cleared on session roll.
    pub(crate) daily_loss_by_algo: HashMap<AlgoId, Decimal>,
    /// Cause of the current global halt, if halted.
    pub(crate) global_halt_cause: Option<HaltCause>,
    /// Cause of each current per-algo halt.
    pub(crate) algo_halt_causes: HashMap<AlgoId, HaltCause>,
    /// True when the global state was `ReduceOnly` (an operator setting) at the
    /// moment a limit breach halted trading. Lifting that limit halt returns to
    /// `ReduceOnly` instead of `Active`, so a new day never relaxes the operator.
    pub(crate) reduce_only_before_halt: bool,
    /// Stop-protection configuration for trade-plan validation
    stop_protection: StopProtectionConfig,
    /// Optional audit observer (`None` by default; one branch on the hot path).
    observer: Option<std::sync::Arc<dyn crate::audit::RiskObserver>>,
}

/// Fail-closed engine with default (empty) limits; not for live use. Build live
/// engines with [`RiskEngine::new`] from validated [`RiskLimits`], or use
/// [`RiskEngine::unconfigured`] for a placeholder that refuses every order.
/// Per-call placement inputs beyond the core order fields.
#[derive(Clone, Copy, Default)]
struct Extras<'a> {
    /// Account key (`OrderRequest::client_id`), when the order carries one.
    client_id: Option<&'a str>,
    /// Caller-supplied margin and liquidity context.
    ctx: Option<&'a PreTradeContext>,
}

/// Kind of operation passing through the shared gate-state and OTR checks.
#[derive(Debug, Clone, Copy)]
enum GateOp {
    /// New order placement on the given side.
    Place(OrderSide),
    /// New placement the caller attests only reduces a held position (root ADR 0008):
    /// admitted under reduce-only regardless of side, and under a daily-loss halt.
    PlaceReducing,
    /// Modification of a resting order.
    Modify,
}

/// Prices of an order under evaluation: limit and trigger legs plus whether it is a
/// market order (the only kind the price collar applies to). `Copy`, allocation-free.
#[derive(Debug, Clone, Copy)]
struct PriceSpec {
    limit: Option<Price>,
    trigger: Option<Price>,
    market: bool,
}

impl PriceSpec {
    fn from_order_type(t: &OrderType) -> Self {
        Self {
            limit: t.limit_price(),
            trigger: t.trigger_price(),
            market: matches!(t, OrderType::Market),
        }
    }

    /// A bare optional limit price: `None` means a market order.
    fn from_limit(limit: Option<Price>) -> Self {
        Self {
            limit,
            trigger: None,
            market: limit.is_none(),
        }
    }

    /// Price used for notional: limit, else trigger.
    fn eval_price(&self) -> Option<Price> {
        self.limit.or(self.trigger)
    }
}

/// Outcome of [`RiskEngine::check_order_deferring_exit`] when the order is refused.
#[derive(Debug, Clone, PartialEq)]
pub enum GateRefusal {
    /// Final refusal; already recorded (counters, metrics, observer).
    Final(RiskRefusal),
    /// Refused only by the daily-loss limit or the halt it caused; NOT recorded yet.
    /// The caller must either pass the order through `check_order_reducing` (when it
    /// proves the order only closes held quantity) or call `record_deferred_refusal`.
    LiftableByExit(DeferredRefusal),
}

/// A refusal not yet recorded; consumed by [`RiskEngine::record_deferred_refusal`].
#[must_use]
#[derive(Debug, Clone, PartialEq)]
pub struct DeferredRefusal {
    refusal: RiskRefusal,
    algo_id: Option<String>,
    instrument: Option<String>,
    now: Option<DateTime<Utc>>,
}

impl DeferredRefusal {
    /// The refusal `check_order` would have returned.
    pub fn refusal(&self) -> &RiskRefusal {
        &self.refusal
    }
}

/// Caller-known context for a refusal (no clock read; `now` as supplied).
#[derive(Debug, Clone, Copy)]
struct RefCtx<'a> {
    algo_id: Option<&'a str>,
    instrument: Option<&'a InstrumentId>,
    now: Option<DateTime<Utc>>,
}

impl<'a> RefCtx<'a> {
    fn new(
        algo_id: Option<&'a str>,
        instrument: Option<&'a InstrumentId>,
        now: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            algo_id,
            instrument,
            now,
        }
    }
}

impl Default for RiskEngine {
    fn default() -> Self {
        Self {
            global_state: GlobalState::Active,
            market_circuit: None,
            algo_states: HashMap::new(),
            algo_trackers: HashMap::new(),
            scrip_trackers: HashMap::new(),
            scrip_halts: HashMap::new(),
            algo_registry: AlgoIdRegistry::new(),
            refusal_counts: HashMap::new(),
            defer_exit: false,
            deferred: None,
            cumulative_turnover: HashMap::new(),
            cumulative_pnl: HashMap::new(),
            otr_config: OtrConfig::default(),
            limits: RiskLimits::default(),
            price_bands: HashMap::new(),
            trading_specs: HashMap::new(),
            restricted: HashSet::new(),
            account_halts: HashMap::new(),
            mcp_halt: None,
            order_history: VecDeque::new(),
            order_history_by_account: HashMap::new(),
            daily_loss_by_account: HashMap::new(),
            daily_loss: Decimal::ZERO,
            session_day: None,
            daily_loss_by_algo: HashMap::new(),
            global_halt_cause: None,
            algo_halt_causes: HashMap::new(),
            reduce_only_before_halt: false,
            stop_protection: StopProtectionConfig::default(),
            observer: None,
        }
    }
}

impl RiskEngine {
    /// Create a new risk engine with specified limits and OTR settings.
    pub fn new(limits: RiskLimits, otr_config: OtrConfig) -> Self {
        Self {
            global_state: GlobalState::Active,
            market_circuit: None,
            algo_states: HashMap::new(),
            algo_trackers: HashMap::new(),
            scrip_trackers: HashMap::new(),
            scrip_halts: HashMap::new(),
            algo_registry: AlgoIdRegistry::new(),
            refusal_counts: HashMap::new(),
            defer_exit: false,
            deferred: None,
            cumulative_turnover: HashMap::new(),
            cumulative_pnl: HashMap::new(),
            otr_config,
            limits,
            price_bands: HashMap::new(),
            trading_specs: HashMap::new(),
            restricted: HashSet::new(),
            account_halts: HashMap::new(),
            mcp_halt: None,
            order_history: VecDeque::new(),
            order_history_by_account: HashMap::new(),
            daily_loss_by_account: HashMap::new(),
            daily_loss: Decimal::ZERO,
            session_day: None,
            daily_loss_by_algo: HashMap::new(),
            global_halt_cause: None,
            algo_halt_causes: HashMap::new(),
            reduce_only_before_halt: false,
            stop_protection: StopProtectionConfig::default(),
            observer: None,
        }
    }

    /// Placeholder engine that refuses every order (`GlobalHalted`) until it is
    /// replaced by one built with [`RiskEngine::new`] from validated limits.
    pub fn unconfigured() -> Self {
        let mut engine = Self::default();
        engine.halt_global(
            "risk engine unconfigured: build with RiskEngine::new(validated RiskLimits)",
            DateTime::<Utc>::UNIX_EPOCH,
        );
        engine
    }

    /// Configure stop-protection validation parameters for trade plans.
    pub fn with_stop_protection(mut self, config: StopProtectionConfig) -> Self {
        self.stop_protection = config;
        self
    }

    /// The engine's current stop-protection configuration.
    pub fn stop_protection(&self) -> &StopProtectionConfig {
        &self.stop_protection
    }

    /// Trigger platform-wide emergency kill switch.
    ///
    /// Emits a [`crate::audit::StateChange`] (operator marker `system:halt`) to an installed observer.
    pub fn halt_global(&mut self, reason: impl Into<String>, timestamp: DateTime<Utc>) {
        self.halt_global_with(reason.into(), timestamp, HaltCause::Operator);
    }

    fn halt_global_with(&mut self, reason: String, timestamp: DateTime<Utc>, cause: HaltCause) {
        // A limit breach never downgrades an operator halt (a halt with no
        // recorded cause counts as an operator halt).
        if cause.is_limit()
            && self.global_state.is_halted()
            && !self.global_halt_cause.is_some_and(HaltCause::is_limit)
        {
            return;
        }
        match cause {
            HaltCause::Operator => self.reduce_only_before_halt = false,
            HaltCause::LimitBreach | HaltCause::DailyLoss => {
                if matches!(self.global_state, GlobalState::ReduceOnly) {
                    self.reduce_only_before_halt = true;
                }
            }
        }
        tracing::warn!("TRIGGERING GLOBAL KILL-SWITCH: {}", reason);
        let from = self
            .observer
            .is_some()
            .then(|| Self::global_label(&self.global_state));
        let to_reason = self.observer.is_some().then(|| reason.clone());
        self.global_state = GlobalState::Halted {
            reason,
            halted_at: timestamp,
        };
        self.global_halt_cause = Some(cause);
        if let (Some(from), Some(r)) = (from, to_reason) {
            let to = format!("halted: {r}");
            self.emit_system(
                timestamp,
                cause,
                crate::audit::StateScope::Global,
                from,
                to,
                &r,
            );
        }
    }

    /// Global halt caused by a limit breach (auto-resumed at session rollover).
    pub fn halt_global_for_breach(&mut self, reason: impl Into<String>, timestamp: DateTime<Utc>) {
        self.halt_global_with(reason.into(), timestamp, HaltCause::LimitBreach);
    }

    /// Resume platform trading from global halt.
    ///
    /// Internal: the public path is [`Self::resume_global_by`] (gap 0011).
    fn resume_global(&mut self) {
        tracing::info!("Resuming global platform trading");
        self.global_state = GlobalState::Active;
        self.global_halt_cause = None;
        self.reduce_only_before_halt = false;
    }

    /// Lift a limit-breach global halt: back to `ReduceOnly` when that was the
    /// operator's setting before the breach, else `Active`. Clears the cause and flag.
    fn lift_global_limit_halt(&mut self) {
        tracing::info!("Lifting global limit halt");
        self.global_state = if self.reduce_only_before_halt {
            GlobalState::ReduceOnly
        } else {
            GlobalState::Active
        };
        self.global_halt_cause = None;
        self.reduce_only_before_halt = false;
    }

    /// Set platform to reduce-only mode.
    ///
    /// This is an operator setting: it clears any halt cause and the
    /// reduce-only-before-halt flag, so a later day roll never undoes it.
    fn set_reduce_only(&mut self) {
        self.global_state = GlobalState::ReduceOnly;
        self.global_halt_cause = None;
        self.reduce_only_before_halt = false;
    }

    /// Trigger market-wide index circuit halt (10%, 15%, 20%).
    pub fn trigger_market_circuit(
        &mut self,
        index_symbol: impl Into<String>,
        stage_pct: u8,
        resume_at: Option<DateTime<Utc>>,
        halted_at: DateTime<Utc>,
    ) {
        let sym = index_symbol.into();
        tracing::warn!(
            "MARKET-WIDE INDEX CIRCUIT BREAKER TRIP: {} stage {}%",
            sym,
            stage_pct
        );
        let from = self.market_circuit.as_ref().map_or_else(
            || "clear".to_string(),
            |c| format!("halted ({} {}%)", c.index_symbol, c.stage_pct),
        );
        self.emit(&crate::audit::StateChange {
            at: halted_at,
            operator: Some(crate::audit::OperatorId::system("system:market_circuit")),
            scope: crate::audit::StateScope::Global,
            from,
            to: format!("halted ({sym} {stage_pct}%)"),
            reason: "trigger_market_circuit".to_string(),
        });
        self.market_circuit = Some(MarketCircuitHalt {
            index_symbol: sym,
            stage_pct,
            halted_at,
            resume_at,
        });
    }

    /// Clear market-wide index circuit breaker at `now`.
    ///
    /// When a circuit was set and an observer is installed, reports a
    /// `system:market_circuit_clear` change; clearing an unset circuit emits nothing.
    pub fn clear_market_circuit(&mut self, now: DateTime<Utc>) {
        tracing::info!("Clearing market-wide index circuit breaker");
        if let Some(c) = self.market_circuit.take() {
            self.emit(&crate::audit::StateChange {
                at: now,
                operator: Some(crate::audit::OperatorId::system(
                    "system:market_circuit_clear",
                )),
                scope: crate::audit::StateScope::Global,
                from: format!("halted ({} {}%)", c.index_symbol, c.stage_pct),
                to: "clear".to_string(),
                reason: "clear_market_circuit".to_string(),
            });
        }
    }

    /// Halt an individual algorithm by ID (SEBI circular compliance).
    pub fn halt_algo(
        &mut self,
        algo_id: &AlgoId,
        reason: impl Into<String>,
        timestamp: DateTime<Utc>,
    ) {
        self.halt_algo_with(algo_id, reason.into(), timestamp, HaltCause::Operator);
    }

    fn halt_algo_with(
        &mut self,
        algo_id: &AlgoId,
        reason: String,
        timestamp: DateTime<Utc>,
        cause: HaltCause,
    ) {
        // A limit breach never downgrades an operator halt of the same algo.
        if cause.is_limit()
            && self
                .algo_states
                .get(algo_id)
                .is_some_and(AlgoState::is_halted)
            && !self
                .algo_halt_causes
                .get(algo_id)
                .is_some_and(|c| c.is_limit())
        {
            return;
        }
        tracing::warn!("Halted algo '{}': {}", algo_id, reason);
        let from = self
            .observer
            .is_some()
            .then(|| Self::algo_label(self.algo_states.get(algo_id)));
        let r = self.observer.is_some().then(|| reason.clone());
        self.algo_states.insert(
            algo_id.clone(),
            AlgoState::Halted {
                reason,
                halted_at: timestamp,
            },
        );
        self.algo_halt_causes.insert(algo_id.clone(), cause);
        if let (Some(from), Some(r)) = (from, r) {
            let to = format!("Halted {{ reason: {r:?} }}");
            self.emit_system(
                timestamp,
                cause,
                crate::audit::StateScope::Algo(algo_id.to_string()),
                from,
                to,
                &r,
            );
        }
    }

    /// Halt an algo because a limit was breached (auto-resumed at rollover).
    pub fn halt_algo_for_breach(
        &mut self,
        algo_id: &AlgoId,
        reason: impl Into<String>,
        timestamp: DateTime<Utc>,
    ) {
        self.halt_algo_with(algo_id, reason.into(), timestamp, HaltCause::LimitBreach);
    }

    /// Resume an individual algorithm.
    ///
    /// Internal: the public path is [`Self::resume_algo_by`] (gap 0011).
    fn resume_algo(&mut self, algo_id: &str) {
        tracing::info!("Resumed algo '{}'", algo_id);
        self.algo_states
            .insert(AlgoId::new(algo_id), AlgoState::Active);
        self.algo_halt_causes.remove(algo_id);
    }

    /// Resume only halts caused by a limit breach; operator halts are kept.
    ///
    /// Internal (session roll): the public path is [`Self::resume_limit_halts_by`] (gap 0011).
    ///
    /// A global limit halt lifts to `ReduceOnly` when the operator had set that
    /// before the breach (see [`Self::reduce_only_before_halt`]), else to `Active`.
    fn resume_limit_halts(&mut self) {
        if self.global_halt_cause.is_some_and(HaltCause::is_limit) {
            self.lift_global_limit_halt();
        }
        let ids: Vec<String> = self
            .algo_halt_causes
            .iter()
            .filter(|(_, c)| c.is_limit())
            .map(|(k, _)| k.as_str().to_string())
            .collect();
        for id in ids {
            self.resume_algo(&id);
        }
        self.scrip_halts.clear();
    }

    /// Whether the scrip is halted by a per-scrip OTR breach.
    pub fn is_scrip_halted(&self, instrument: &InstrumentId) -> bool {
        self.scrip_halts.contains_key(instrument)
    }

    /// Update or register a scrip-wise price band.
    pub fn set_price_band(&mut self, instrument: InstrumentId, band: PriceBand) {
        self.price_bands.insert(instrument, band);
    }

    /// Register lot/tick reference data. When set, quantities must be whole multiples of
    /// `lot_size` and limit/trigger prices multiples of `tick_size`; without a spec the
    /// rule is not applied.
    pub fn set_trading_spec(&mut self, instrument: InstrumentId, spec: TradingSpec) {
        self.trading_specs.insert(instrument, spec);
    }

    /// Validate that a price is within the scrip's operational price band.
    ///
    /// Returns `Ok(())` if no band is set for the instrument, or if the price
    /// is within the band. Returns `Err(RiskRefusal::PriceBandViolation)` otherwise.
    pub fn validate_price_band(
        &self,
        instrument: &InstrumentId,
        price: Price,
    ) -> Result<(), RiskRefusal> {
        if let Some(band) = self.price_bands.get(instrument) {
            if !band.contains(price) {
                return Err(RiskRefusal::PriceBandViolation { price, band: *band });
            }
        }
        Ok(())
    }

    // ---- audit: observer, read accessors, `_by` operator-attributed methods (gap 0011) ----

    /// Install an audit observer (state changes, halts and refusals; see gap 0011).
    pub fn with_observer(mut self, o: std::sync::Arc<dyn crate::audit::RiskObserver>) -> Self {
        self.observer = Some(o);
        self
    }

    fn emit(&self, c: &crate::audit::StateChange) {
        if let Some(o) = &self.observer {
            o.on_state_change(c);
        }
    }

    /// Emit a halt transition with a system operator marker (observer only).
    fn emit_system(
        &self,
        at: DateTime<Utc>,
        cause: HaltCause,
        scope: crate::audit::StateScope,
        from: String,
        to: String,
        reason: &str,
    ) {
        let marker = match cause {
            HaltCause::Operator => "system:halt",
            HaltCause::LimitBreach | HaltCause::DailyLoss => "system:limit_breach",
        };
        self.emit(&crate::audit::StateChange {
            at,
            operator: Some(crate::audit::OperatorId::system(marker)),
            scope,
            from,
            to,
            reason: reason.to_string(),
        });
    }

    fn global_label(s: &GlobalState) -> String {
        match s {
            GlobalState::Active => "active".to_string(),
            GlobalState::ReduceOnly => "reduce_only".to_string(),
            GlobalState::Halted { reason, .. } => format!("halted: {reason}"),
        }
    }

    fn algo_label(s: Option<&AlgoState>) -> String {
        match s {
            None => "unset".to_string(),
            Some(AlgoState::Active) => "active".to_string(),
            Some(other) => format!("{other:?}"),
        }
    }

    fn registry_label(s: &crate::algo_registry::AlgoRegistrationStatus) -> String {
        use crate::algo_registry::AlgoRegistrationStatus as S;
        match s {
            S::Active => "active".to_string(),
            S::Suspended { reason } => format!("suspended: {reason}"),
            S::NotRegistered => "not_registered".to_string(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn audited(
        &self,
        now: DateTime<Utc>,
        operator: &crate::audit::OperatorId,
        scope: crate::audit::StateScope,
        from: String,
        to: String,
        reason: &str,
    ) -> crate::audit::StateChange {
        let c = crate::audit::StateChange {
            at: now,
            operator: Some(operator.clone()),
            scope,
            from,
            to,
            reason: reason.to_string(),
        };
        self.emit(&c);
        c
    }

    /// Cause of the current global halt, if any.
    pub fn global_halt_cause(&self) -> Option<HaltCause> {
        self.global_halt_cause
    }

    /// Cause of an algo's halt, if any.
    pub fn algo_halt_cause(&self, algo_id: &str) -> Option<HaltCause> {
        self.algo_halt_causes.get(algo_id).copied()
    }

    /// Daily realized loss of one algo (zero when absent).
    pub fn daily_loss_for_algo(&self, algo_id: &str) -> Decimal {
        self.daily_loss_by_algo
            .get(algo_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Configured order-to-trade configuration.
    pub fn otr_config(&self) -> &OtrConfig {
        &self.otr_config
    }

    /// Price band configured for an instrument.
    pub fn price_band(&self, instrument: &InstrumentId) -> Option<PriceBand> {
        self.price_bands.get(instrument).copied()
    }

    /// Number of configured price bands.
    pub fn price_band_count(&self) -> usize {
        self.price_bands.len()
    }

    /// Active market-wide circuit halt, if any.
    pub fn market_circuit(&self) -> Option<&MarketCircuitHalt> {
        self.market_circuit.as_ref()
    }

    /// Current session day, if set.
    pub fn session_day(&self) -> Option<NaiveDate> {
        self.session_day
    }

    /// Whether a limit halt will lift to reduce-only.
    pub fn reduce_only_before_halt(&self) -> bool {
        self.reduce_only_before_halt
    }

    /// The SEBI algo-id registry.
    pub fn algo_registry(&self) -> &AlgoIdRegistry {
        &self.algo_registry
    }

    /// Number of per-algo OTR trackers.
    pub fn tracked_algo_count(&self) -> usize {
        self.algo_trackers.len()
    }

    /// Number of per-scrip OTR trackers.
    pub fn tracked_scrip_count(&self) -> usize {
        self.scrip_trackers.len()
    }

    /// Replace the hard limits. Boot-time configuration, not audited; runtime
    /// changes go through [`Self::set_limits_by`].
    pub fn set_limits(&mut self, limits: RiskLimits) {
        self.limits = limits;
    }

    /// Set one instrument's freeze limit. Boot-time configuration, not audited;
    /// runtime changes go through [`Self::set_freeze_limit_by`].
    pub fn set_freeze_limit(&mut self, instrument: InstrumentId, quantity: Quantity) {
        self.limits.freeze_limits.insert(instrument, quantity);
    }

    /// Replace the OTR configuration. Boot-time configuration, not audited;
    /// runtime changes go through [`Self::set_otr_config_by`].
    pub fn set_otr_config(&mut self, config: OtrConfig) {
        self.otr_config = config;
    }

    /// Audited [`Self::set_limits`]: `from`/`to` show `max_daily_loss` before and after.
    pub fn set_limits_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        limits: RiskLimits,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let (from, to) = Self::limits_diff(&self.limits, &limits);
        self.limits = limits;
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Config("limits".to_string()),
            from,
            to,
            "set_limits",
        )
    }

    /// Changed top-level fields of two limit sets as `field=value` lists
    /// (`from`, `to`), sorted by field; `"unchanged"` for both when equal.
    fn limits_diff(old: &RiskLimits, new: &RiskLimits) -> (String, String) {
        let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) =
            (serde_json::to_value(old), serde_json::to_value(new))
        else {
            return (format!("{old:?}"), format!("{new:?}"));
        };
        let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
        keys.sort();
        keys.dedup();
        let null = serde_json::Value::Null;
        let (mut from, mut to) = (Vec::new(), Vec::new());
        for k in keys {
            let (x, y) = (a.get(k).unwrap_or(&null), b.get(k).unwrap_or(&null));
            if x != y {
                from.push(format!("{k}={x}"));
                to.push(format!("{k}={y}"));
            }
        }
        if from.is_empty() {
            return ("unchanged".to_string(), "unchanged".to_string());
        }
        (from.join(", "), to.join(", "))
    }

    /// Audited [`Self::set_freeze_limit`].
    pub fn set_freeze_limit_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        instrument: InstrumentId,
        quantity: Quantity,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let scope = crate::audit::StateScope::Config(format!("freeze_limit:{instrument}"));
        let from = match self.limits.freeze_limits.get(&instrument) {
            Some(q) => q.value().to_string(),
            None => "unset".to_string(),
        };
        let to = quantity.value().to_string();
        self.limits.freeze_limits.insert(instrument, quantity);
        self.audited(now, operator, scope, from, to, "set_freeze_limit")
    }

    /// Audited [`Self::set_otr_config`]: `from`/`to` are debug summaries.
    pub fn set_otr_config_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        config: OtrConfig,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let from = format!("{:?}", self.otr_config);
        let to = format!("{config:?}");
        self.otr_config = config;
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Config("otr_config".to_string()),
            from,
            to,
            "set_otr_config",
        )
    }

    /// Audited reduce-only. Under a limit halt the halt is kept and the
    /// engine lifts to reduce-only when the limit halt is resumed.
    pub fn set_reduce_only_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let from = Self::global_label(&self.global_state);
        let to = if self.global_halt_cause.is_some_and(HaltCause::is_limit) {
            self.reduce_only_before_halt = true;
            format!("{from} (reduce_only when the limit halt lifts)")
        } else {
            self.set_reduce_only();
            "reduce_only".to_string()
        };
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Global,
            from,
            to,
            "set_reduce_only",
        )
    }

    /// Resume one scrip halted by a per-scrip OTR breach, with an audit record.
    pub fn resume_scrip_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        instrument: &InstrumentId,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let was = self.scrip_halts.remove(instrument).is_some();
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Scrip(instrument.to_string()),
            if was { "halted" } else { "active" }.to_string(),
            "active".to_string(),
            "resume_scrip",
        )
    }

    /// Current global trading state.
    pub fn global_state(&self) -> &GlobalState {
        &self.global_state
    }

    /// State of one algo, if any has been set.
    pub fn algo_state(&self, algo_id: &str) -> Option<&AlgoState> {
        self.algo_states.get(algo_id)
    }

    /// Configured hard limits.
    pub fn limits(&self) -> &RiskLimits {
        &self.limits
    }

    /// Cumulative daily realized loss (INR, positive).
    pub fn daily_loss(&self) -> Decimal {
        self.daily_loss
    }

    /// Number of timestamps held for order-rate limiting.
    pub fn order_history_len(&self) -> usize {
        self.order_history.len()
    }

    /// Refusal counters by rule name.
    pub fn refusal_counts(&self) -> &HashMap<String, u64> {
        &self.refusal_counts
    }

    /// Resume global trading from an operator halt, with an audit record.
    ///
    /// Refuses with [`crate::ResumeError::LimitBreachRequiresPrivilegedResume`]
    /// when the global halt was caused by a limit breach; use
    /// [`Self::resume_limit_halts_by`] for that. Operator halts resume normally.
    pub fn resume_global_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        now: DateTime<Utc>,
    ) -> Result<crate::audit::StateChange, crate::audit::ResumeError> {
        if self.global_halt_cause.is_some_and(HaltCause::is_limit) {
            return Err(
                crate::audit::ResumeError::LimitBreachRequiresPrivilegedResume {
                    scope: crate::audit::StateScope::Global,
                },
            );
        }
        Ok(self.resume_global_audited(operator, now, false))
    }

    /// Audited global resume. `lift_limit` lifts a limit halt (possibly to
    /// reduce-only); otherwise the platform goes to active.
    fn resume_global_audited(
        &mut self,
        operator: &crate::audit::OperatorId,
        now: DateTime<Utc>,
        lift_limit: bool,
    ) -> crate::audit::StateChange {
        let from = Self::global_label(&self.global_state);
        if lift_limit {
            self.lift_global_limit_halt();
        } else {
            self.resume_global();
        }
        let to = Self::global_label(&self.global_state);
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Global,
            from,
            to,
            "resume_global",
        )
    }

    /// Resume one algo from an operator halt, with an audit record.
    ///
    /// Refuses with [`crate::ResumeError::LimitBreachRequiresPrivilegedResume`]
    /// when the algo halt was caused by a limit breach; use
    /// [`Self::resume_limit_halts_by`] for that. Operator halts resume normally.
    pub fn resume_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> Result<crate::audit::StateChange, crate::audit::ResumeError> {
        if self
            .algo_halt_causes
            .get(algo_id)
            .is_some_and(|c| c.is_limit())
        {
            return Err(
                crate::audit::ResumeError::LimitBreachRequiresPrivilegedResume {
                    scope: crate::audit::StateScope::Algo(algo_id.to_string()),
                },
            );
        }
        Ok(self.resume_algo_audited(operator, algo_id, now))
    }

    fn resume_algo_audited(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let from = Self::algo_label(self.algo_states.get(algo_id));
        self.resume_algo(algo_id);
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Algo(algo_id.to_string()),
            from,
            "active".to_string(),
            "resume_algo",
        )
    }

    /// Lift every limit halt (global, algo, scrip); one change per halt cleared. This is
    /// the privileged path for breach halts.
    pub fn resume_limit_halts_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        now: DateTime<Utc>,
    ) -> Vec<crate::audit::StateChange> {
        let mut out = Vec::new();
        if self.global_halt_cause.is_some_and(HaltCause::is_limit) {
            out.push(self.resume_global_audited(operator, now, true));
        }
        let mut ids: Vec<String> = self
            .algo_halt_causes
            .iter()
            .filter(|(_, c)| c.is_limit())
            .map(|(k, _)| k.as_str().to_string())
            .collect();
        ids.sort();
        for id in ids {
            out.push(self.resume_algo_audited(operator, &id, now));
        }
        let mut scrips: Vec<(String, InstrumentId)> = self
            .scrip_halts
            .keys()
            .map(|i| (i.to_string(), i.clone()))
            .collect();
        scrips.sort_by(|a, b| a.0.cmp(&b.0));
        for (label, inst) in scrips {
            self.scrip_halts.remove(&inst);
            out.push(self.audited(
                now,
                operator,
                crate::audit::StateScope::Scrip(label),
                "halted".to_string(),
                "active".to_string(),
                "resume_limit_halts",
            ));
        }
        out
    }

    fn registry_change(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
        reason: &str,
        apply: impl FnOnce(&mut AlgoIdRegistry),
    ) -> crate::audit::StateChange {
        let from = Self::registry_label(&self.algo_registry.status(algo_id));
        apply(&mut self.algo_registry);
        let to = Self::registry_label(&self.algo_registry.status(algo_id));
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Registry(algo_id.to_string()),
            from,
            to,
            reason,
        )
    }

    /// Register an algo ID with the SEBI registry, with an audit record.
    pub fn register_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &AlgoId,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        self.registry_change(operator, algo_id.as_str(), now, "register_algo", |r| {
            r.register(algo_id.clone())
        })
    }

    /// Suspend a registered algo ID, with an audit record.
    pub fn suspend_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        reason: impl Into<String>,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let reason = reason.into();
        self.registry_change(operator, algo_id, now, "suspend_algo", |r| {
            r.suspend(algo_id, reason)
        })
    }

    /// Reactivate a suspended algo ID, with an audit record.
    pub fn reactivate_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        self.registry_change(operator, algo_id, now, "reactivate_algo", |r| {
            r.reactivate(algo_id)
        })
    }

    /// Unregister an algo ID from the SEBI registry, with an audit record.
    pub fn unregister_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        self.registry_change(operator, algo_id, now, "unregister_algo", |r| {
            r.unregister(algo_id)
        })
    }

    /// Check if an algo ID is registered and active.
    pub fn is_algo_registered(&self, algo_id: &str) -> bool {
        self.algo_registry.is_registered_and_active(algo_id).is_ok()
    }

    /// Fail-closed capacity gate for a placement/modification on the algo and
    /// scrip OTR trackers: refuses new trackers beyond the map caps and
    /// recording on trackers already holding the per-tracker event cap.
    fn check_tracker_capacity(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        let window_ms = self.otr_config.window_1min_ms;
        let max_algos = self
            .limits
            .max_tracked_algos
            .unwrap_or(crate::limits::DEFAULT_MAX_TRACKED_ALGOS) as usize;
        let max_scrips = self
            .limits
            .max_tracked_scrips
            .unwrap_or(crate::limits::DEFAULT_MAX_TRACKED_SCRIPS) as usize;
        let max_events = self
            .limits
            .max_otr_events_per_tracker
            .unwrap_or(crate::limits::DEFAULT_MAX_OTR_EVENTS) as usize;
        let full = |resource: &str, limit: usize| RiskRefusal::CapacityExceeded {
            resource: resource.to_string(),
            limit: limit as u64,
        };
        // A tracker at its event cap first evicts events outside the enforced window.
        if let Some(t) = self.algo_trackers.get_mut(algo_id) {
            if t.event_count() >= max_events {
                t.window_otr(now, window_ms);
            }
        }
        if let Some(t) = self.scrip_trackers.get_mut(instrument) {
            if t.event_count() >= max_events {
                t.window_otr(now, window_ms);
            }
        }
        match self.algo_trackers.get(algo_id) {
            None if self.algo_trackers.len() >= max_algos => {
                return Err(full("algo_trackers", max_algos));
            }
            Some(t) if t.event_count() >= max_events => return Err(full("otr_events", max_events)),
            _ => {}
        }
        match self.scrip_trackers.get(instrument) {
            None if self.scrip_trackers.len() >= max_scrips => {
                return Err(full("scrip_trackers", max_scrips));
            }
            Some(t) if t.event_count() >= max_events => return Err(full("otr_events", max_events)),
            _ => {}
        }
        Ok(())
    }

    /// Record a trade fill to update OTR and trackers.
    ///
    /// Does not roll the day: a fill's time can come from a broker.
    pub fn record_fill(&mut self, fill: &FillReport) {
        if let Some(tracker) = self.capped_algo_tracker(fill.algo_id.as_str()) {
            tracker.record_fill(fill.timestamp);
        }
        if let Some(scrip_tracker) = self.capped_scrip_tracker(&fill.instrument) {
            scrip_tracker.record_fill(fill.timestamp);
        }

        let turnover = fill.price.value().saturating_mul(fill.quantity.value());
        let total = self
            .cumulative_turnover
            .entry(fill.algo_id.clone())
            .or_insert(Decimal::ZERO);
        *total = total.saturating_add(turnover);
    }

    /// Record an order cancellation or modification.
    ///
    /// Does not roll the day: its time can come from a broker.
    pub fn record_cancellation(&mut self, algo_id: &str, ts: DateTime<Utc>) {
        if let Some(tracker) = self.capped_algo_tracker(algo_id) {
            tracker.record_order_mod_or_cancel(ts);
        }
    }

    /// Record an order cancellation or modification with instrument.
    pub fn record_cancellation_for_scrip(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        ts: DateTime<Utc>,
    ) {
        self.record_cancellation(algo_id, ts);
        if let Some(scrip_tracker) = self.capped_scrip_tracker(instrument) {
            scrip_tracker.record_order_mod_or_cancel(ts);
        }
    }

    /// Existing or newly created algo tracker; `None` (with a warning) when a new
    /// one would exceed the map cap. Recording cannot refuse, so it is dropped.
    fn capped_algo_tracker(&mut self, algo_id: &str) -> Option<&mut OtrTracker> {
        let max = self
            .limits
            .max_tracked_algos
            .unwrap_or(crate::limits::DEFAULT_MAX_TRACKED_ALGOS) as usize;
        if !self.algo_trackers.contains_key(algo_id) && self.algo_trackers.len() >= max {
            tracing::warn!(max, "algo tracker cap reached; dropping record");
            return None;
        }
        Some(self.algo_trackers.entry(AlgoId::new(algo_id)).or_default())
    }

    /// Scrip counterpart of [`Self::capped_algo_tracker`].
    fn capped_scrip_tracker(&mut self, instrument: &InstrumentId) -> Option<&mut OtrTracker> {
        let max = self
            .limits
            .max_tracked_scrips
            .unwrap_or(crate::limits::DEFAULT_MAX_TRACKED_SCRIPS) as usize;
        if !self.scrip_trackers.contains_key(instrument) && self.scrip_trackers.len() >= max {
            tracing::warn!(max, "scrip tracker cap reached; dropping record");
            return None;
        }
        Some(self.scrip_trackers.entry(instrument.clone()).or_default())
    }

    /// IST (UTC+05:30) calendar date for `now`.
    pub fn trading_day(now: DateTime<Utc>) -> NaiveDate {
        let ist = FixedOffset::east_opt(5 * 3600 + 1800).expect("valid IST offset");
        now.with_timezone(&ist).date_naive()
    }

    /// Roll day-scoped state to `day` and lift limit halts. Returns false (no-op) when
    /// already on `day` or a later one. Operator halts, limits, registry, bands and
    /// refusal counts are untouched. Hosts with a clock use [`Self::roll_to`].
    /// With an observer installed, lifted halts are reported as operator
    /// `system:day_rollover` stamped at IST midnight of `day`.
    pub fn roll_session(&mut self, day: NaiveDate) -> bool {
        if self.session_day.is_some_and(|current| day <= current) {
            return false;
        }
        let ist = FixedOffset::east_opt(5 * 3600 + 1800).expect("valid IST offset");
        let midnight = day
            .and_hms_opt(0, 0, 0)
            .and_then(|t| t.and_local_timezone(ist).single())
            .map(|t| t.with_timezone(&Utc));
        self.roll_to_day(day, midnight);
        true
    }

    /// Roll the gate to the trading day of `now`, by itself, with no host call.
    ///
    /// The first call on a fresh engine only notes the day and clears nothing
    /// (returns false). A later day does the full roll (returns true). The same
    /// day or an earlier one changes nothing (false), so a stale clock never
    /// rolls back. Rolling lifts limit-breach halts only: operator halts and
    /// reduce-only survive. With an observer installed, each lifted halt is
    /// reported as operator `system:day_rollover` at `now`.
    ///
    /// Called first by every check entry point and by [`Self::record_pnl`].
    /// [`Self::record_fill`] and the `record_cancellation*` methods do not roll,
    /// because their times can come from a broker.
    pub fn roll_to(&mut self, now: DateTime<Utc>) -> bool {
        let today = Self::trading_day(now);
        match self.session_day {
            None => {
                self.session_day = Some(today);
                false
            }
            Some(day) if today > day => {
                self.roll_to_day(today, Some(now));
                true
            }
            Some(_) => false,
        }
    }

    /// Shared roll body. `audit_at` is the time to stamp lifted halts with when
    /// an observer is installed; `None` rolls without audit.
    fn roll_to_day(&mut self, day: NaiveDate, audit_at: Option<DateTime<Utc>>) {
        self.daily_loss = Decimal::ZERO;
        self.daily_loss_by_algo.clear();
        self.daily_loss_by_account.clear();
        self.order_history_by_account.clear();
        match audit_at {
            Some(at) if self.observer.is_some() => {
                let system = crate::audit::OperatorId::system("system:day_rollover");
                self.resume_limit_halts_by(&system, at);
            }
            _ => self.resume_limit_halts(),
        }
        self.cumulative_turnover.clear();
        self.cumulative_pnl.clear();
        self.order_history.clear();
        self.algo_trackers.values_mut().for_each(OtrTracker::reset);
        self.scrip_trackers.values_mut().for_each(OtrTracker::reset);
        self.scrip_halts.clear();
        self.session_day = Some(day);
    }

    /// Record realized loss to update daily drawdown (saturating, never panics).
    pub fn record_realized_loss(&mut self, loss_inr: Decimal) {
        if loss_inr > Decimal::ZERO {
            self.daily_loss = self.daily_loss.saturating_add(loss_inr);
        }
    }

    /// Record realized PnL for an algorithm at time `now`.
    ///
    /// Rolls the day first (see [`Self::roll_to`]), so a loss dated on a new
    /// trading day lands in the new day. Accumulators saturate, never panic.
    pub fn record_pnl(&mut self, algo_id: &str, pnl: Decimal, now: DateTime<Utc>) {
        self.roll_to(now);
        let total = self
            .cumulative_pnl
            .entry(AlgoId::new(algo_id))
            .or_insert(Decimal::ZERO);
        *total = total.saturating_add(pnl);
        if pnl < Decimal::ZERO {
            let loss = -pnl;
            self.daily_loss = self.daily_loss.saturating_add(loss);
            let by_algo = self
                .daily_loss_by_algo
                .entry(AlgoId::new(algo_id))
                .or_insert(Decimal::ZERO);
            *by_algo = by_algo.saturating_add(loss);
        }
    }

    /// Maximum distinct accounts tracked per per-account map (shares the algo cap).
    pub(crate) fn max_tracked_accounts(&self) -> usize {
        self.limits
            .max_tracked_algos
            .unwrap_or(crate::limits::DEFAULT_MAX_TRACKED_ALGOS) as usize
    }

    /// [`Self::record_pnl`] plus per-account loss accumulation (losses only).
    ///
    /// The global and per-algo accounting is identical to `record_pnl`. A loss for a new
    /// account is dropped (with a warning) once the account map holds the tracked cap;
    /// the global and algo counters still take it.
    pub fn record_account_pnl(
        &mut self,
        account: &AccountId,
        algo_id: &str,
        pnl: Decimal,
        now: DateTime<Utc>,
    ) {
        self.record_pnl(algo_id, pnl, now);
        if pnl >= Decimal::ZERO {
            return;
        }
        let max = self.max_tracked_accounts();
        if !self.daily_loss_by_account.contains_key(account)
            && self.daily_loss_by_account.len() >= max
        {
            tracing::warn!(max, "account loss cap reached; dropping account record");
            return;
        }
        let e = self
            .daily_loss_by_account
            .entry(account.clone())
            .or_insert(Decimal::ZERO);
        *e = e.saturating_add(-pnl);
    }

    /// Raise per-account daily loss to persisted values (boot); max-merge, never relaxes.
    ///
    /// Rolls to `now` first; ignores zero/negative values and new accounts beyond the cap.
    pub fn restore_account_daily_loss(
        &mut self,
        losses: &BTreeMap<String, Decimal>,
        now: DateTime<Utc>,
    ) {
        self.roll_to(now);
        let max = self.max_tracked_accounts();
        for (account, loss) in losses {
            if *loss <= Decimal::ZERO {
                continue;
            }
            let id = AccountId::new(account.as_str());
            if !self.daily_loss_by_account.contains_key(&id)
                && self.daily_loss_by_account.len() >= max
            {
                tracing::warn!(max, "account loss cap reached; dropping restored account");
                continue;
            }
            let e = self
                .daily_loss_by_account
                .entry(id)
                .or_insert(Decimal::ZERO);
            *e = (*e).max(*loss);
        }
    }

    /// Realized daily loss (positive INR) booked for `account` today.
    pub fn daily_loss_for_account(&self, account: &AccountId) -> Decimal {
        self.daily_loss_by_account
            .get(account)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Raise the daily loss counters to previously persisted values (boot).
    ///
    /// Rolls to `now` first, then raises each algo's loss to the larger of its
    /// current and stored value, and the total to at least the sum over algos.
    /// Never lowers anything, ignores zero and negative values, and calling it
    /// twice changes nothing.
    pub fn restore_daily_loss(&mut self, losses: &BTreeMap<String, Decimal>, now: DateTime<Utc>) {
        self.roll_to(now);
        for (algo, loss) in losses {
            if *loss > Decimal::ZERO {
                let e = self
                    .daily_loss_by_algo
                    .entry(AlgoId::new(algo.as_str()))
                    .or_insert(Decimal::ZERO);
                *e = (*e).max(*loss);
            }
        }
        let sum = self
            .daily_loss_by_algo
            .values()
            .fold(Decimal::ZERO, |a, v| a.saturating_add(*v));
        self.daily_loss = self.daily_loss.max(sum);
    }

    /// Record a risk refusal occurrence for metrics.
    fn record_refusal(&mut self, refusal: &RiskRefusal) {
        let rule = refusal.rule();
        *self.refusal_counts.entry(rule.to_string()).or_insert(0) += 1;
    }

    /// Single refusal path: count the refusal by rule and hand it back.
    ///
    /// The observer (if any) is notified with the caller-supplied context; no
    /// string is built unless one is installed.
    fn refuse(&mut self, refusal: RiskRefusal, ctx: RefCtx<'_>) -> RiskRefusal {
        self.record_refusal(&refusal);
        if let Some(o) = &self.observer {
            o.on_refusal(&crate::audit::RefusalRecord {
                algo_id: ctx.algo_id.map(str::to_string),
                instrument: ctx.instrument.map(ToString::to_string),
                rule: refusal.rule(),
                now: ctx.now,
            });
        }
        refusal
    }

    /// Whether a halt with this cause is lifted for an attested closing order.
    fn lifts_for_exit(cause: Option<HaltCause>) -> bool {
        cause == Some(HaltCause::DailyLoss)
    }

    /// [`Self::refuse`] for a refusal a closing order lifts: while a deferring check
    /// runs, the refusal is parked unrecorded instead.
    fn refuse_liftable(&mut self, refusal: RiskRefusal, ctx: RefCtx<'_>) -> RiskRefusal {
        if !self.defer_exit {
            return self.refuse(refusal, ctx);
        }
        self.deferred = Some(DeferredRefusal {
            refusal: refusal.clone(),
            algo_id: ctx.algo_id.map(str::to_string),
            instrument: ctx.instrument.map(ToString::to_string),
            now: ctx.now,
        });
        refusal
    }

    /// Enforced (one-minute window) OTR for an algo ID at `now`.
    pub fn otr_for_algo(&self, algo_id: &str, now: DateTime<Utc>) -> Option<Decimal> {
        self.algo_trackers
            .get(algo_id)
            .map(|t| t.assess(now, &self.otr_config).ratio)
    }

    /// Enforced (one-minute window) OTR for an instrument at `now`.
    pub fn otr_for_scrip(&self, instrument: &InstrumentId, now: DateTime<Utc>) -> Option<Decimal> {
        self.scrip_trackers
            .get(instrument)
            .map(|t| t.assess(now, &self.otr_config).ratio)
    }

    /// Returns total refusal count across all rules.
    pub fn total_refusals(&self) -> u64 {
        self.refusal_counts.values().sum()
    }

    /// Returns refusal count for a specific rule.
    pub fn refusals_for_rule(&self, rule: &str) -> u64 {
        self.refusal_counts.get(rule).copied().unwrap_or(0)
    }

    /// Returns cumulative turnover for an algo ID in INR.
    pub fn turnover_for_algo(&self, algo_id: &str) -> Decimal {
        self.cumulative_turnover
            .get(algo_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Returns cumulative realized PnL for an algo ID in INR.
    pub fn pnl_for_algo(&self, algo_id: &str) -> Decimal {
        self.cumulative_pnl
            .get(algo_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    /// Synchronously check an AI/LLM Decision.
    ///
    /// # Exchange resolution for `PlaceOrder` (gap 0012 item 2)
    ///
    /// The instrument comes typed from the decision (core plan 0008): explicit
    /// exchanges use their own freeze/band entries; legacy bare symbols were
    /// mapped to NSE when the decision was read.
    pub fn check_decision(
        &mut self,
        decision: &Decision,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.roll_to(now);
        // Validate basic decision structure
        if let Err(e) = decision.validate() {
            let refusal = RiskRefusal::InvalidOrder {
                error: e.to_string(),
            };
            return Err(self.refuse(refusal, RefCtx::new(None, None, Some(now))));
        }

        match decision {
            Decision::PlaceOrder {
                instrument,
                side,
                qty,
                price_limit,
                algo_id,
                ..
            } => self.evaluate_core(
                algo_id.as_str(),
                instrument,
                *side,
                *qty,
                PriceSpec::from_limit(*price_limit),
                now,
                None,
                false,
                Extras::default(),
            ),
            Decision::Hold { .. } => Ok(()),
            // Cancels are always allowed, including under global halt, reduce-only,
            // market circuit and algo halt: they only reduce risk.
            Decision::CancelAll { algo_id, .. } => {
                if let Some(id) = algo_id {
                    self.record_cancellation(id.as_str(), now);
                }
                Ok(())
            }
            // Always allowed (see above); recorded on the algo and scrip trackers.
            Decision::CancelOrder {
                instrument,
                algo_id,
                ..
            } => {
                if let Some(id) = algo_id {
                    self.record_cancellation_for_scrip(id.as_str(), instrument, now);
                }
                Ok(())
            }
            // A modify passes the same gate state, OTR and reference-data rules as a
            // placement, using the decision's own instrument (it carries its exchange).
            // No price collar: a modify does not create a market order. This arm has no
            // resting-order context, so a price-only modify cannot be notional-checked
            // (the open quantity is unknown). Callers holding the resting order MUST use
            // [`RiskEngine::check_modify`], which closes that bypass. Modifies do not
            // touch `order_history` / the order rate limit (out of scope).
            Decision::ModifyOrder {
                instrument,
                new_qty,
                new_price,
                algo_id,
                ..
            } => {
                if new_qty.is_none() && new_price.is_none() {
                    let r = RiskRefusal::InvalidOrder {
                        error: "modify must change price or quantity".to_string(),
                    };
                    return Err(self.refuse(
                        r,
                        RefCtx::new(Some(algo_id.as_str()), Some(instrument), Some(now)),
                    ));
                }
                // Pure checks first; OTR is recorded only on approval (gap 0014).
                self.check_gate_state(algo_id.as_str(), GateOp::Modify, now)?;
                self.check_scoped(algo_id.as_str(), instrument, None, GateOp::Modify, now)?;
                if let Err(r) = self.check_modify_reference(instrument, *new_qty, *new_price, now) {
                    return Err(self.refuse(
                        r,
                        RefCtx::new(Some(algo_id.as_str()), Some(instrument), Some(now)),
                    ));
                }
                self.check_daily_loss(algo_id.as_str(), GateOp::Modify, now)?;
                self.check_otr(algo_id.as_str(), instrument, now, true)?;
                self.commit_otr(algo_id.as_str(), instrument, GateOp::Modify, now);
                Ok(())
            }
        }
    }

    /// Gate a modification of a resting order with full order context (gap 0021).
    ///
    /// Builds the effective order type and quantity (`req` fields over `resting`) and runs
    /// the placement reference rules on them: band on limit and trigger, stop ordering,
    /// lot/tick, quantity limits and notional always (priced at limit, else trigger, else
    /// band reference). No market collar unless the effective type is `Market`. Then
    /// daily loss and OTR (recorded only on approval), as for `Decision::ModifyOrder`.
    ///
    /// # Errors
    /// [`RiskRefusal::InvalidOrder`] for a malformed request, an instrument mismatch or a
    /// price the effective order type cannot carry; otherwise the usual gate refusals.
    pub fn check_modify(
        &mut self,
        resting: &RestingOrderSnapshot,
        req: &ModifyRequest,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.roll_to(now);
        let algo_id = req.algo_id.as_str();
        let instrument = &req.instrument;
        let ctx = RefCtx::new(Some(algo_id), Some(instrument), Some(now));
        let invalid =
            |this: &mut Self, error: String| this.refuse(RiskRefusal::InvalidOrder { error }, ctx);
        if let Err(e) = req.validate() {
            return Err(invalid(self, e.to_string()));
        }
        if req.instrument != resting.instrument {
            return Err(invalid(
                self,
                format!(
                    "modify instrument {} does not match resting order instrument {}",
                    req.instrument, resting.instrument
                ),
            ));
        }
        // SEBI attribution: only the algo that placed the order may modify it.
        if req.algo_id != resting.algo_id {
            return Err(invalid(
                self,
                format!(
                    "modify algo_id {} does not match resting order algo_id {}",
                    req.algo_id.as_str(),
                    resting.algo_id.as_str()
                ),
            ));
        }
        self.check_gate_state(algo_id, GateOp::Modify, now)?;
        self.check_scoped(algo_id, instrument, None, GateOp::Modify, now)?;

        let effective = match Self::effective_order_type(resting, req) {
            Ok(t) => t,
            Err(error) => return Err(invalid(self, error)),
        };
        let qty = req.new_qty.unwrap_or(resting.open_qty);
        if !qty.is_positive() {
            return Err(invalid(self, "effective quantity must be positive".into()));
        }
        let ps = PriceSpec::from_order_type(&effective);
        if let Err(r) = self.check_reference_rules(instrument, resting.side, qty, ps, now) {
            return Err(self.refuse(r, ctx));
        }
        self.check_daily_loss(algo_id, GateOp::Modify, now)?;
        self.check_otr(algo_id, instrument, now, true)?;
        self.commit_otr(algo_id, instrument, GateOp::Modify, now);
        Ok(())
    }

    /// Resting order type with the request's type/price/trigger changes applied.
    fn effective_order_type(
        resting: &RestingOrderSnapshot,
        req: &ModifyRequest,
    ) -> Result<OrderType, String> {
        let base = req.new_order_type.unwrap_or(resting.order_type);
        let cannot = |what: &str| format!("{what} cannot be applied to a {base:?} order");
        match base {
            OrderType::Market => {
                if req.new_price.is_some() || req.new_trigger_price.is_some() {
                    return Err(cannot("price/trigger"));
                }
                Ok(OrderType::Market)
            }
            OrderType::Limit(p) => {
                if req.new_trigger_price.is_some() {
                    return Err(cannot("trigger price"));
                }
                Ok(OrderType::Limit(req.new_price.unwrap_or(p)))
            }
            OrderType::StopLoss(t) => {
                if req.new_price.is_some() {
                    return Err(cannot("limit price"));
                }
                Ok(OrderType::StopLoss(req.new_trigger_price.unwrap_or(t)))
            }
            OrderType::StopLimit { trigger, limit } => Ok(OrderType::StopLimit {
                trigger: req.new_trigger_price.unwrap_or(trigger),
                limit: req.new_price.unwrap_or(limit),
            }),
        }
    }

    /// Reference-data rules for a modify: staleness and band for `new_price`;
    /// max quantity, freeze limit and notional for `new_qty`.
    fn check_modify_reference(
        &self,
        instrument: &InstrumentId,
        new_qty: Option<Quantity>,
        new_price: Option<Price>,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.check_price_band(instrument, new_price, now)?;
        if let Some(qty) = new_qty {
            self.check_quantity_limits(instrument, qty)?;
            self.check_notional(instrument, qty, new_price)?;
        }
        Ok(())
    }

    /// Synchronously check an outgoing OrderRequest before sending to broker.
    pub fn check_order(
        &mut self,
        order: &OrderRequest,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        // Never defer here, even if a panicking deferring check left the flag set.
        self.defer_exit = false;
        self.check_order_attested(order, now, false, None)
    }

    /// [`Self::check_order`] plus caller-supplied margin and liquidity rules (gap 0022).
    ///
    /// Every placement rule and the context rules run as pure checks before any OTR or
    /// rate-window commit, so a context refusal never counts toward OTR. Margin rules
    /// (`InsufficientMargin`, `CashCollateralRatioBreached`) apply to this non-reducing
    /// placement path only; there is no reducing variant.
    ///
    /// # Errors
    /// [`RiskRefusal::InvalidOrder`] when `min_cash_ratio` is outside `[0, 1]`; otherwise
    /// the usual gate refusals plus the context refusals.
    pub fn check_order_with_context(
        &mut self,
        order: &OrderRequest,
        ctx: &PreTradeContext,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.defer_exit = false;
        self.check_order_attested(order, now, false, Some(ctx))
    }

    /// Margin sufficiency, cash ratio and ADV participation (pure; reducing orders exempt).
    fn check_context(
        &self,
        instrument: &InstrumentId,
        op: GateOp,
        quantity: Quantity,
        ctx: &PreTradeContext,
    ) -> Result<(), RiskRefusal> {
        if matches!(op, GateOp::PlaceReducing) {
            return Ok(());
        }
        if let Some(m) = &ctx.margin {
            if m.min_cash_ratio < Decimal::ZERO || m.min_cash_ratio > Decimal::ONE {
                return Err(RiskRefusal::InvalidOrder {
                    error: "min_cash_ratio must be within [0, 1]".to_string(),
                });
            }
            let required = m.required.final_required;
            let invalid = |e: tantra_core::CoreError| RiskRefusal::InvalidOrder {
                error: format!("margin context: {e}"),
            };
            let available = m
                .available_cash
                .checked_add(m.pledged_collateral)
                .map_err(invalid)?;
            if required.amount() > available.amount() {
                return Err(RiskRefusal::InsufficientMargin {
                    required,
                    available,
                });
            }
            let required_cash =
                tantra_core::Money::new(m.min_cash_ratio * required.amount(), required.currency());
            if m.available_cash.amount() < required_cash.amount() {
                return Err(RiskRefusal::CashCollateralRatioBreached {
                    required_cash,
                    available_cash: m.available_cash,
                    min_cash_ratio: m.min_cash_ratio,
                });
            }
        }
        if let (Some(cap), Some(liq)) = (self.limits.max_adv_participation, &ctx.liquidity) {
            match liq.adv20_qty.filter(|a| a.is_positive()) {
                Some(adv20) => {
                    if quantity.value() > cap * adv20.value() {
                        return Err(RiskRefusal::AdvParticipationExceeded {
                            instrument: instrument.clone(),
                            quantity,
                            adv20,
                            max_fraction: cap,
                        });
                    }
                }
                None if self.limits.strictness.is_fail_closed() => {
                    return Err(RiskRefusal::MissingReferenceData {
                        instrument: Some(instrument.clone()),
                        field: ReferenceField::Adv20,
                    });
                }
                None => {}
            }
        } else if self.limits.max_adv_participation.is_some()
            && ctx.liquidity.is_none()
            && self.limits.strictness.is_fail_closed()
        {
            return Err(RiskRefusal::MissingReferenceData {
                instrument: Some(instrument.clone()),
                field: ReferenceField::Adv20,
            });
        }
        Ok(())
    }

    /// Restricted-scrip and account kill-switch checks (after the global/algo halts).
    ///
    /// Reducing placements are exempt from the restricted list only; an operator account
    /// halt blocks every order of that account, mirroring an operator algo halt. An order
    /// without a `client_id` is never blocked by an account halt.
    fn check_scoped(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        client_id: Option<&str>,
        op: GateOp,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        if !self.account_halts.is_empty() {
            if let Some(acc) = client_id {
                if let Some(reason) = self.account_halts.get(&AccountId::new(acc)) {
                    let r = RiskRefusal::AccountHalted {
                        account: acc.to_string(),
                        reason: reason.clone(),
                    };
                    return Err(
                        self.refuse(r, RefCtx::new(Some(algo_id), Some(instrument), Some(now)))
                    );
                }
            }
        }
        if !matches!(op, GateOp::PlaceReducing) && self.restricted.contains(instrument) {
            let r = RiskRefusal::RestrictedScrip {
                instrument: instrument.clone(),
            };
            return Err(self.refuse(r, RefCtx::new(Some(algo_id), Some(instrument), Some(now))));
        }
        Ok(())
    }

    /// Boot-time setter for the restricted-scrip list (replaces the set; unaudited).
    pub fn set_restricted_scrips(&mut self, scrips: impl IntoIterator<Item = InstrumentId>) {
        self.restricted = scrips.into_iter().collect();
    }

    /// Whether the instrument is on the restricted list.
    pub fn is_scrip_restricted(&self, instrument: &InstrumentId) -> bool {
        self.restricted.contains(instrument)
    }

    /// Replace the restricted-scrip list, with an audit record.
    pub fn set_restricted_scrips_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        scrips: impl IntoIterator<Item = InstrumentId>,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        let from = self.restricted.len();
        self.set_restricted_scrips(scrips);
        self.audited(
            now,
            operator,
            crate::audit::StateScope::Config("restricted_scrips".to_string()),
            format!("{from} restricted"),
            format!("{} restricted", self.restricted.len()),
            "set_restricted_scrips",
        )
    }

    /// Engage a scoped kill switch, with an audit record. Global and algo scopes use
    /// the existing halt state; account and MCP scopes are engine-owned and snapshotted.
    pub fn engage_kill_switch_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        scope: KillSwitchScope,
        reason: String,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        use crate::audit::StateScope;
        match scope {
            KillSwitchScope::Global => {
                let from = Self::global_label(&self.global_state);
                self.halt_global(reason, now);
                let to = Self::global_label(&self.global_state);
                self.audited(
                    now,
                    operator,
                    StateScope::Global,
                    from,
                    to,
                    "engage_kill_switch",
                )
            }
            KillSwitchScope::Algo(id) => {
                let from = Self::algo_label(self.algo_states.get(&id));
                self.halt_algo(&id, reason, now);
                let to = Self::algo_label(self.algo_states.get(&id));
                self.audited(
                    now,
                    operator,
                    StateScope::Algo(id.to_string()),
                    from,
                    to,
                    "engage_kill_switch",
                )
            }
            KillSwitchScope::Account(id) => {
                let from = if self.account_halts.contains_key(&id) {
                    "halted"
                } else {
                    "active"
                };
                self.account_halts.insert(id.clone(), reason.clone());
                self.audited(
                    now,
                    operator,
                    StateScope::Account(id.to_string()),
                    from.to_string(),
                    format!("Halted {{ reason: {reason:?} }}"),
                    "engage_kill_switch",
                )
            }
            KillSwitchScope::Mcp => {
                let from = if self.mcp_halt.is_some() {
                    "halted"
                } else {
                    "active"
                };
                self.mcp_halt = Some(reason.clone());
                self.audited(
                    now,
                    operator,
                    StateScope::Mcp,
                    from.to_string(),
                    format!("Halted {{ reason: {reason:?} }}"),
                    "engage_kill_switch",
                )
            }
        }
    }

    /// Release a scoped kill switch, with an audit record. Global and algo scopes keep
    /// their limit-halt restriction ([`crate::ResumeError`]).
    pub fn release_kill_switch_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        scope: KillSwitchScope,
        now: DateTime<Utc>,
    ) -> Result<crate::audit::StateChange, crate::audit::ResumeError> {
        use crate::audit::StateScope;
        match scope {
            KillSwitchScope::Global => self.resume_global_by(operator, now),
            KillSwitchScope::Algo(id) => self.resume_algo_by(operator, id.as_str(), now),
            KillSwitchScope::Account(id) => {
                let from = if self.account_halts.remove(&id).is_some() {
                    "halted"
                } else {
                    "active"
                };
                Ok(self.audited(
                    now,
                    operator,
                    StateScope::Account(id.to_string()),
                    from.to_string(),
                    "active".to_string(),
                    "release_kill_switch",
                ))
            }
            KillSwitchScope::Mcp => {
                let from = if self.mcp_halt.take().is_some() {
                    "halted"
                } else {
                    "active"
                };
                Ok(self.audited(
                    now,
                    operator,
                    StateScope::Mcp,
                    from.to_string(),
                    "active".to_string(),
                    "release_kill_switch",
                ))
            }
        }
    }

    /// Gate for MCP tools that trade. The engine cannot see an order's origin, so the
    /// runtime MCP surface must call this before accepting any MCP tool that trades
    /// (agent plan 0023). A global halt takes precedence.
    ///
    /// # Errors
    /// [`RiskRefusal::GlobalHalted`] under a global halt, else [`RiskRefusal::McpHalted`]
    /// when the MCP kill switch is engaged.
    pub fn check_mcp_gate(&self) -> Result<(), RiskRefusal> {
        if let GlobalState::Halted { reason, .. } = &self.global_state {
            return Err(RiskRefusal::GlobalHalted {
                reason: reason.clone(),
            });
        }
        match &self.mcp_halt {
            Some(reason) => Err(RiskRefusal::McpHalted {
                reason: reason.clone(),
            }),
            None => Ok(()),
        }
    }

    /// [`Self::check_order`] for an order the caller has verified, against its own
    /// position book, only reduces a held position (e.g. a Buy covering a short).
    ///
    /// Under `GlobalState::ReduceOnly` the position-free side rule is lifted for this
    /// order. It also passes the daily-loss limit and the halt that limit causes, global or
    /// per algo, so a position can still be closed on a day trading was stopped. Every other
    /// rule (operator halt, OTR halt, circuit, registry, OTR, reference data, notional) still
    /// applies, and OTR/rate accounting is identical.
    /// This is the position-aware layer of root ADR 0002 feeding the shared gate (root
    /// ADR 0008); only callers holding real position state may use it.
    pub fn check_order_reducing(
        &mut self,
        order: &OrderRequest,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.defer_exit = false;
        self.check_order_attested(order, now, true, None)
    }

    /// [`Self::check_order`] that does not record a refusal a closing order could lift
    /// (the daily-loss limit and the halt it caused, global or per algo).
    ///
    /// Such a refusal comes back as [`GateRefusal::LiftableByExit`] with nothing counted,
    /// observed or measured; the caller then either passes the order through
    /// [`Self::check_order_reducing`] or calls [`Self::record_deferred_refusal`]. Every
    /// other refusal is final and recorded as `check_order` records it. Checks, OTR and
    /// rate accounting are identical to `check_order`.
    pub fn check_order_deferring_exit(
        &mut self,
        order: &OrderRequest,
        now: DateTime<Utc>,
    ) -> Result<(), GateRefusal> {
        // A stale parked refusal (from a check that panicked) must not leak into this one.
        self.deferred = None;
        self.defer_exit = true;
        let result = self.check_order_attested(order, now, false, None);
        self.defer_exit = false;
        match (result, self.deferred.take()) {
            (Ok(()), _) => Ok(()),
            (Err(_), Some(d)) => Err(GateRefusal::LiftableByExit(d)),
            (Err(r), None) => Err(GateRefusal::Final(r)),
        }
    }

    /// Records a deferred refusal exactly as `check_order` would have, and returns it.
    pub fn record_deferred_refusal(&mut self, d: DeferredRefusal) -> RiskRefusal {
        self.record_refusal(&d.refusal);
        if let Some(o) = &self.observer {
            o.on_refusal(&crate::audit::RefusalRecord {
                algo_id: d.algo_id.clone(),
                instrument: d.instrument.clone(),
                rule: d.refusal.rule(),
                now: d.now,
            });
        }
        let algo = d.algo_id.as_deref().unwrap_or("");
        let metrics = crate::metrics::global_metrics();
        metrics.record_order_evaluated(&self.algo_registry, algo, false);
        metrics.record_breach(&self.algo_registry, algo, d.refusal.rule());
        d.refusal
    }

    fn check_order_attested(
        &mut self,
        order: &OrderRequest,
        now: DateTime<Utc>,
        reduces_position: bool,
        ctx: Option<&PreTradeContext>,
    ) -> Result<(), RiskRefusal> {
        self.roll_to(now);
        // Enforce structural order validation per SEBI & market rules
        if order.algo_id.as_str().trim().is_empty() {
            let refusal = RiskRefusal::InvalidOrder {
                error: "algo_id cannot be empty".to_string(),
            };
            let refusal = self.refuse(
                refusal,
                RefCtx::new(
                    Some(order.algo_id.as_str()),
                    Some(&order.instrument),
                    Some(now),
                ),
            );
            let metrics = crate::metrics::global_metrics();
            let reg = &self.algo_registry;
            metrics.record_order_evaluated(reg, order.algo_id.as_str(), false);
            metrics.record_breach(reg, order.algo_id.as_str(), refusal.rule());
            return Err(refusal);
        }
        if !order.quantity.is_positive() {
            let refusal = RiskRefusal::InvalidOrder {
                error: "quantity must be strictly positive".to_string(),
            };
            let refusal = self.refuse(
                refusal,
                RefCtx::new(
                    Some(order.algo_id.as_str()),
                    Some(&order.instrument),
                    Some(now),
                ),
            );
            let metrics = crate::metrics::global_metrics();
            let reg = &self.algo_registry;
            metrics.record_order_evaluated(reg, order.algo_id.as_str(), false);
            metrics.record_breach(reg, order.algo_id.as_str(), refusal.rule());
            return Err(refusal);
        }

        let price_spec = PriceSpec::from_order_type(&order.order_type);
        self.evaluate_core(
            order.algo_id.as_str(),
            &order.instrument,
            order.side,
            order.quantity,
            price_spec,
            now,
            order.trace_context.as_ref(),
            reduces_position,
            Extras {
                client_id: order.client_id.as_deref(),
                ctx,
            },
        )
    }

    /// Core synchronous risk evaluation pipeline instrumented with OpenTelemetry
    /// tracing spans propagating W3C [`TraceContext`] from `tantra-core`.
    #[allow(clippy::too_many_arguments)]
    fn evaluate_core(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        side: OrderSide,
        quantity: Quantity,
        price_spec: PriceSpec,
        now: DateTime<Utc>,
        trace_context: Option<&TraceContext>,
        reduces_position: bool,
        extras: Extras<'_>,
    ) -> Result<(), RiskRefusal> {
        let start_time = crate::metrics::EvalTimer::start();

        // Span creation and trace-id string building only when an INFO
        // subscriber is interested (gap 0015 item 3): no per-call allocation
        // otherwise.
        let span = if tracing::enabled!(tracing::Level::INFO) {
            // Propagate W3C distributed trace context
            let traceparent = trace_context
                .map(|t| t.to_traceparent())
                .unwrap_or_default();
            let trace_id_hex = trace_context
                .map(|t| format!("{:032x}", u128::from_be_bytes(t.trace_id)))
                .unwrap_or_default();
            let span_id_hex = trace_context
                .map(|t| format!("{:016x}", u64::from_be_bytes(t.span_id)))
                .unwrap_or_default();
            tracing::info_span!(
                "risk_eval_core",
                otel.name = "risk_eval_core",
                otel.kind = "internal",
                algo_id = %algo_id,
                instrument = %instrument,
                side = ?side,
                quantity = %quantity,
                w3c.traceparent = %traceparent,
                trace_id = %trace_id_hex,
                span_id = %span_id_hex,
            )
        } else {
            tracing::Span::none()
        };
        let _enter = span.enter();

        let op = if reduces_position {
            GateOp::PlaceReducing
        } else {
            GateOp::Place(side)
        };
        let result = self.evaluate_core_checks(
            algo_id, instrument, op, side, quantity, price_spec, now, true, extras,
        );

        let duration_secs = start_time.elapsed_secs();
        let metrics = crate::metrics::global_metrics();
        metrics.record_evaluation_duration(duration_secs);

        match &result {
            Ok(()) => {
                metrics.record_order_evaluated(&self.algo_registry, algo_id, true);
            }
            // A parked liftable refusal is recorded later, if at all.
            Err(_) if self.deferred.is_some() => {}
            Err(refusal) => {
                metrics.record_order_evaluated(&self.algo_registry, algo_id, false);
                metrics.record_breach(&self.algo_registry, algo_id, refusal.rule());
            }
        }

        result
    }

    /// Shared steps 4-6 of both order pipelines: staleness, price band, market
    /// collar, max quantity, freeze limit and max notional.
    ///
    /// Under [`RiskStrictness::FailClosed`] a configured rule whose reference
    /// data is missing (or stale) refuses the order; under `Permissive` such
    /// rules are skipped. The approve path performs only map lookups and
    /// comparisons; allocation happens only when a refusal is built.
    fn check_reference_rules(
        &self,
        instrument: &InstrumentId,
        side: OrderSide,
        quantity: Quantity,
        price_spec: PriceSpec,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        // Band (and staleness) on the limit leg and on the trigger leg.
        self.check_price_band(instrument, price_spec.limit, now)?;
        if price_spec.trigger.is_some() {
            self.check_price_band(instrument, price_spec.trigger, now)?;
        }
        Self::check_stop_ordering(side, price_spec)?;
        self.check_lot_tick(instrument, quantity, price_spec)?;
        // The collar applies to market orders only; a stop-market is band-checked on its trigger.
        if price_spec.market {
            self.check_market_collar(instrument, side, None)?;
        }
        self.check_quantity_limits(instrument, quantity)?;
        self.check_notional(instrument, quantity, price_spec.eval_price())
    }

    /// A stop-limit's limit must not sit on the unfavourable side of its trigger:
    /// Buy `limit >= trigger`, Sell `limit <= trigger`.
    fn check_stop_ordering(side: OrderSide, ps: PriceSpec) -> Result<(), RiskRefusal> {
        if let (Some(limit), Some(trigger)) = (ps.limit, ps.trigger) {
            let ok = match side {
                OrderSide::Buy => limit.value() >= trigger.value(),
                OrderSide::Sell => limit.value() <= trigger.value(),
            };
            if !ok {
                return Err(RiskRefusal::InvalidOrder {
                    error: format!(
                        "stop-limit {side:?} limit {limit} must be {} trigger {trigger}",
                        if matches!(side, OrderSide::Buy) {
                            ">="
                        } else {
                            "<="
                        }
                    ),
                });
            }
        }
        Ok(())
    }

    /// Lot and tick alignment, applied only when a [`TradingSpec`] is set for the instrument.
    fn check_lot_tick(
        &self,
        instrument: &InstrumentId,
        quantity: Quantity,
        ps: PriceSpec,
    ) -> Result<(), RiskRefusal> {
        let Some(spec) = self.trading_specs.get(instrument) else {
            return Ok(());
        };
        if !(quantity.value() % spec.lot_size.value()).is_zero() {
            return Err(RiskRefusal::LotSizeViolation {
                instrument: instrument.clone(),
                quantity,
                lot_size: spec.lot_size,
            });
        }
        for price in [ps.limit, ps.trigger].into_iter().flatten() {
            if !(price.value() % spec.tick_size).is_zero() {
                return Err(RiskRefusal::TickSizeViolation {
                    instrument: instrument.clone(),
                    price,
                    tick_size: spec.tick_size,
                });
            }
        }
        Ok(())
    }

    /// Steps 4.0 and 4: reference staleness (fail-closed only) and limit-price
    /// band containment. A `None` price skips the containment check.
    fn check_price_band(
        &self,
        instrument: &InstrumentId,
        limit_price: Option<Price>,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        let strict = self.limits.strictness.is_fail_closed();
        let band = self.price_bands.get(instrument);

        // 4.0 Reference staleness (fail-closed only)
        if strict {
            if let (Some(band), Some(max_age_ms)) = (band, self.limits.max_reference_age_ms) {
                let max_age = chrono::Duration::try_milliseconds(
                    i64::try_from(max_age_ms).unwrap_or(i64::MAX),
                )
                .unwrap_or(chrono::Duration::MAX);
                let stale = match band.as_of() {
                    None => true,
                    Some(as_of) => now - as_of > max_age,
                };
                if stale {
                    return Err(RiskRefusal::StaleReferenceData {
                        instrument: instrument.clone(),
                        as_of: band.as_of(),
                        max_age_ms,
                    });
                }
            }
        }

        // 4. Circuit Limits & Price Band Check
        if let (Some(band), Some(price)) = (band, limit_price) {
            if !band.contains(price) {
                return Err(RiskRefusal::PriceBandViolation { price, band: *band });
            }
        }

        Ok(())
    }

    /// Step 4.5: market-order price collar (only applies when `limit_price` is `None`).
    fn check_market_collar(
        &self,
        instrument: &InstrumentId,
        side: OrderSide,
        limit_price: Option<Price>,
    ) -> Result<(), RiskRefusal> {
        let strict = self.limits.strictness.is_fail_closed();
        let band = self.price_bands.get(instrument);

        // 4.5 Market-Order Price Collar Check
        if limit_price.is_none() {
            if let Some(collar_bps) = self.limits.price_collar_bps {
                match band {
                    None if strict => {
                        return Err(RiskRefusal::MissingReferenceData {
                            instrument: Some(instrument.clone()),
                            field: ReferenceField::PriceBand,
                        });
                    }
                    None => {}
                    Some(band) => {
                        let reference = band.reference_price().value();
                        if reference > Decimal::ZERO {
                            let collar_frac = Decimal::from(collar_bps) / Decimal::from(10_000);
                            let (implied_price, in_collar) = match side {
                                // A market BUY could fill as high as the band's upper edge.
                                OrderSide::Buy => (
                                    band.upper(),
                                    band.upper().value()
                                        <= reference * (Decimal::ONE + collar_frac),
                                ),
                                // A market SELL could fill as low as the band's lower edge.
                                OrderSide::Sell => (
                                    band.lower(),
                                    band.lower().value()
                                        >= reference * (Decimal::ONE - collar_frac),
                                ),
                            };
                            if !in_collar {
                                return Err(RiskRefusal::PriceCollarViolation {
                                    instrument: instrument.clone(),
                                    implied_price,
                                    reference_price: band.reference_price(),
                                    collar_bps,
                                });
                            }
                        } else if strict {
                            // A zero reference is a degenerate band: nothing to collar against.
                            return Err(RiskRefusal::MissingReferenceData {
                                instrument: Some(instrument.clone()),
                                field: ReferenceField::ReferencePrice,
                            });
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Steps 5 and 5.5: max quantity per order and per-scrip freeze limit.
    fn check_quantity_limits(
        &self,
        instrument: &InstrumentId,
        quantity: Quantity,
    ) -> Result<(), RiskRefusal> {
        let strict = self.limits.strictness.is_fail_closed();

        // 5. Hard Maximum Quantity Check
        if let Some(max_qty) = self.limits.max_quantity_per_order {
            if quantity.value() > max_qty.value() {
                return Err(RiskRefusal::MaxQuantityExceeded {
                    requested: quantity,
                    limit: max_qty,
                });
            }
        }

        // 5.5 Exchange Freeze Limit Check (per-scrip quantity ceiling)
        match self.limits.freeze_limits.get(instrument) {
            Some(freeze_qty) => {
                if quantity.value() > freeze_qty.value() {
                    return Err(RiskRefusal::FreezeLimitExceeded {
                        instrument: instrument.clone(),
                        requested: quantity,
                        limit: *freeze_qty,
                    });
                }
            }
            None => {
                if strict
                    && matches!(
                        instrument.exchange(),
                        Exchange::Nfo | Exchange::Mcx | Exchange::Cds
                    )
                {
                    return Err(RiskRefusal::MissingReferenceData {
                        instrument: Some(instrument.clone()),
                        field: ReferenceField::FreezeLimit,
                    });
                }
            }
        }

        Ok(())
    }

    /// Step 6: max notional, priced at `limit_price` else the band reference.
    fn check_notional(
        &self,
        instrument: &InstrumentId,
        quantity: Quantity,
        limit_price: Option<Price>,
    ) -> Result<(), RiskRefusal> {
        let strict = self.limits.strictness.is_fail_closed();
        let band = self.price_bands.get(instrument);

        // 6. Hard Maximum Notional Check
        if let Some(max_notional) = self.limits.max_notional_per_order {
            let eval_price = match (limit_price, band) {
                (Some(p), _) => p,
                (None, Some(b)) => b.reference_price(),
                (None, None) if strict => {
                    return Err(RiskRefusal::MissingReferenceData {
                        instrument: Some(instrument.clone()),
                        field: ReferenceField::ReferencePrice,
                    });
                }
                (None, None) => Price::ZERO,
            };
            let notional = eval_price.value() * quantity.value();
            if notional > max_notional {
                return Err(RiskRefusal::MaxNotionalExceeded {
                    requested: notional,
                    limit: max_notional,
                });
            }
        }

        Ok(())
    }

    /// Shared check pipeline for both [`Self::check_order`] and
    /// [`Self::check_order_fast`] (gap 0014).
    ///
    /// Order: gate state, reference rules, daily loss, order-rate window, then
    /// OTR. Nothing is recorded until every check passed: the OTR trackers and the
    /// rate window are mutated only on approval, so a refused order never counts
    /// toward OTR (SEBI OTR counts orders sent to the exchange). Modifications and
    /// cancellations are recorded when they pass their own gate.
    #[allow(clippy::too_many_arguments)]
    fn evaluate_core_checks(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        op: GateOp,
        side: OrderSide,
        quantity: Quantity,
        price_spec: PriceSpec,
        now: DateTime<Utc>,
        emit_metrics: bool,
        extras: Extras<'_>,
    ) -> Result<(), RiskRefusal> {
        // 1-2.5. Kill-switch, reduce-only, market circuit, algo halt, algo registry.
        self.check_gate_state(algo_id, op, now)?;

        // 2.6. Restricted scrips and account kill switch (after the global halt).
        self.check_scoped(algo_id, instrument, extras.client_id, op, now)?;

        // 4-6. Reference-data rules: staleness, price band, market collar,
        //      max quantity, freeze limit, max notional.
        if let Err(r) = self.check_reference_rules(instrument, side, quantity, price_spec, now) {
            return Err(self.refuse(r, RefCtx::new(Some(algo_id), Some(instrument), Some(now))));
        }

        // 6.5. Caller-supplied margin and liquidity context (pure; before any commit).
        if let Some(ctx) = extras.ctx {
            if let Err(r) = self.check_context(instrument, op, quantity, ctx) {
                return Err(self.refuse(r, RefCtx::new(Some(algo_id), Some(instrument), Some(now))));
            }
        }

        // 7. Maximum Daily Loss Check
        self.check_daily_loss(algo_id, op, now)?;

        // 8. Order Rate Limit Check (read-only here; recorded on approval below)
        self.check_order_rate(now)?;

        // 8.5. Per-account daily loss and order rate (pure; global rules keep precedence).
        self.check_account_rules(algo_id, extras.client_id, op, now)?;

        // 3-3.5. Algo and per-scrip OTR (prospective: includes this order, records nothing).
        self.check_otr(algo_id, instrument, now, emit_metrics)?;

        // Approved: commit side effects.
        self.commit_otr(algo_id, instrument, op, now);
        if self.limits.order_rate_limit.is_some() {
            // Only tracked when a rate limit exists, so the deque stays empty otherwise.
            self.order_history.push_back(now);
        }
        if let (Some(_), Some(acc)) = (self.limits.order_rate_limit_per_account, extras.client_id) {
            self.order_history_by_account
                .entry(AccountId::new(acc))
                .or_default()
                .push_back(now);
        }
        Ok(())
    }

    /// Step 8.5: per-account daily loss (reducing orders exempt, like the global rule) and
    /// per-account order-rate window. Reads and evicts only; the timestamp is recorded
    /// on approval. Orders without a `client_id` skip both rules. A new account beyond
    /// the tracked cap is refused (fail closed) when a per-account rate limit is set.
    fn check_account_rules(
        &mut self,
        algo_id: &str,
        client_id: Option<&str>,
        op: GateOp,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        let Some(acc) = client_id else {
            return Ok(());
        };
        let id = AccountId::new(acc);
        if let Some(limit) = self.limits.max_daily_loss_per_account {
            if !matches!(op, GateOp::PlaceReducing) {
                let max = self.max_tracked_accounts();
                if !self.daily_loss_by_account.contains_key(&id)
                    && self.daily_loss_by_account.len() >= max
                {
                    let r = RiskRefusal::CapacityExceeded {
                        resource: "accounts".to_string(),
                        limit: max as u64,
                    };
                    return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
                }
                let loss = self.daily_loss_for_account(&id);
                if loss >= limit {
                    let r = RiskRefusal::AccountDailyLossExceeded {
                        account: acc.to_string(),
                        loss,
                        limit,
                    };
                    return Err(
                        self.refuse_liftable(r, RefCtx::new(Some(algo_id), None, Some(now)))
                    );
                }
            }
        }
        if let Some(rate) = self.limits.order_rate_limit_per_account {
            let cutoff = now - chrono::Duration::milliseconds(rate.window_ms as i64);
            let max = self.max_tracked_accounts();
            let count = match self.order_history_by_account.get_mut(&id) {
                Some(q) => {
                    while q.front().is_some_and(|t| *t < cutoff) {
                        q.pop_front();
                    }
                    q.len()
                }
                None => 0,
            };
            if count == 0 {
                self.order_history_by_account.remove(&id);
                if self.order_history_by_account.len() >= max {
                    let r = RiskRefusal::CapacityExceeded {
                        resource: "accounts".to_string(),
                        limit: max as u64,
                    };
                    return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
                }
            }
            if count >= rate.max_orders as usize {
                let r = RiskRefusal::AccountOrderRateExceeded {
                    account: acc.to_string(),
                    limit: rate.max_orders,
                };
                return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
            }
        }
        Ok(())
    }

    /// Step 8: sliding event-time order-rate window. Evicts expired timestamps
    /// (not state a refusal could inflate) and refuses when full; never records.
    fn check_order_rate(&mut self, now: DateTime<Utc>) -> Result<(), RiskRefusal> {
        let Some(rate_limit) = self.limits.order_rate_limit else {
            return Ok(());
        };
        let cutoff = now - chrono::Duration::milliseconds(rate_limit.window_ms as i64);
        while let Some(front) = self.order_history.front() {
            if *front < cutoff {
                self.order_history.pop_front();
            } else {
                break;
            }
        }
        if self.order_history.len() >= rate_limit.max_orders as usize {
            let r = RiskRefusal::OrderRateExceeded {
                count: self.order_history.len() as u32,
                limit: rate_limit.max_orders,
                window_ms: rate_limit.window_ms,
            };
            return Err(self.refuse(r, RefCtx::new(None, None, Some(now))));
        }
        Ok(())
    }

    /// Steps 1-2.5: global kill-switch, reduce-only, market circuit, per-algo
    /// halt (with auto-resume) and SEBI algo registry. Records refusals.
    fn check_gate_state(
        &mut self,
        algo_id: &str,
        op: GateOp,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        let reducing = matches!(op, GateOp::PlaceReducing);

        // 1. Global Kill-Switch Check. The daily-loss limit is the only automatic global
        // halt; an attested closing order passes it, but never an operator halt.
        let liftable = Self::lifts_for_exit(self.global_halt_cause);
        let closing_allowed = reducing && liftable;
        if let (false, GlobalState::Halted { reason, .. }) = (closing_allowed, &self.global_state) {
            let r = RiskRefusal::GlobalHalted {
                reason: reason.clone(),
            };
            let ctx = RefCtx::new(Some(algo_id), None, Some(now));
            return Err(if liftable {
                self.refuse_liftable(r, ctx)
            } else {
                self.refuse(r, ctx)
            });
        }

        // 1.25 Reduce-Only Mode Check
        // The gate is a pure, position-free pre-trade backstop: it cannot
        // verify against a real position book, so "reduces risk" is the
        // documented close-long approximation (Sell reduces / Buy opens).
        // Decision record: docs/design/code-reduce-only.md (workspace ADR
        // 0002-reduce-only-contract.md); position-aware reduction is enforced
        // upstream by tantra-runtime-api-rest::orders::state_refusal.
        if self.global_state == GlobalState::ReduceOnly {
            let details = match op {
                GateOp::Place(OrderSide::Buy) => {
                    Some("platform is reduce-only; BUY (order-opening) orders are not permitted")
                }
                GateOp::Place(OrderSide::Sell) | GateOp::PlaceReducing => None,
                GateOp::Modify => Some(
                    "platform is reduce-only; order modifications are not permitted \
                     (risk reduction cannot be verified without order state)",
                ),
            };
            if let Some(details) = details {
                let r = RiskRefusal::ReduceOnlyViolation {
                    details: details.to_string(),
                };
                return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
            }
        }

        // 1.5 Market-Wide Index Circuit Breaker Check
        if let Some(circuit) = &self.market_circuit {
            match circuit.resume_at {
                Some(resume) if now < resume => {
                    let r = RiskRefusal::MarketCircuitHalt {
                        index_symbol: circuit.index_symbol.clone(),
                        stage_pct: circuit.stage_pct,
                        resume_at: Some(resume),
                    };
                    return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
                }
                None => {
                    let r = RiskRefusal::MarketCircuitHalt {
                        index_symbol: circuit.index_symbol.clone(),
                        stage_pct: circuit.stage_pct,
                        resume_at: None,
                    };
                    return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
                }
                _ => {} // cooling-off period has passed
            }
        }

        // 2. Per-Algo ID Halt Check (with auto-resume after cooling-off). An attested
        // closing order passes the algo's own daily-loss halt, no other halt.
        let halt_cause = self.algo_halt_causes.get(algo_id).copied();
        let liftable = Self::lifts_for_exit(halt_cause);
        let closing_allowed = reducing && liftable;
        if let (false, Some(AlgoState::Halted { reason, halted_at })) =
            (closing_allowed, self.algo_states.get(algo_id))
        {
            // Auto-resume if cooldown period has expired; only for an order-to-trade halt.
            if halt_cause == Some(HaltCause::LimitBreach) && self.otr_config.halt_cooldown_ms > 0 {
                let cooldown =
                    chrono::Duration::milliseconds(self.otr_config.halt_cooldown_ms as i64);
                if now >= *halted_at + cooldown {
                    self.resume_algo(algo_id);
                    tracing::info!("Auto-resumed algo '{algo_id}' after OTR cooldown period");
                } else {
                    let r = RiskRefusal::AlgoHalted {
                        algo_id: algo_id.to_string(),
                        reason: reason.clone(),
                    };
                    return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
                }
            } else {
                let r = RiskRefusal::AlgoHalted {
                    algo_id: algo_id.to_string(),
                    reason: reason.clone(),
                };
                let ctx = RefCtx::new(Some(algo_id), None, Some(now));
                return Err(if liftable {
                    self.refuse_liftable(r, ctx)
                } else {
                    self.refuse(r, ctx)
                });
            }
        }

        // 2.5 SEBI Algo ID Registry Check
        if let Err(e) = self.algo_registry.is_registered_and_active(algo_id) {
            let r = RiskRefusal::AlgoNotRegistered {
                algo_id: algo_id.to_string(),
                reason: e.to_string(),
            };
            return Err(self.refuse(r, RefCtx::new(Some(algo_id), None, Some(now))));
        }

        Ok(())
    }

    /// Steps 3-3.5: algo and per-scrip sliding-window OTR, evaluated
    /// prospectively (the order under check counts) without recording it; see
    /// [`Self::commit_otr`]. An algo breach halts the algo; a scrip breach halts
    /// only that scrip (`scrip_halts`). OTR counts placements, modifications and
    /// cancellations that passed the gate, never locally refused orders.
    fn check_otr(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        now: DateTime<Utc>,
        emit_metrics: bool,
    ) -> Result<(), RiskRefusal> {
        if let Err(r) = self.check_tracker_capacity(algo_id, instrument, now) {
            return Err(self.refuse(r, RefCtx::new(Some(algo_id), Some(instrument), Some(now))));
        }
        let max_otr = self.otr_config.max_otr;

        // 3.5a Scrip already halted by a prior breach (auto-resume after cooldown).
        if let Some(halted_at) = self.scrip_halts.get(instrument).copied() {
            let cooled = self.otr_config.halt_cooldown_ms > 0
                && now
                    >= halted_at
                        + chrono::Duration::milliseconds(self.otr_config.halt_cooldown_ms as i64);
            if cooled {
                self.scrip_halts.remove(instrument);
            } else {
                let current_otr = self
                    .scrip_trackers
                    .get(instrument)
                    .map(|t| t.assess(now, &self.otr_config).ratio)
                    .unwrap_or(Decimal::ZERO);
                return Err(self.refuse(
                    RiskRefusal::ScripOtrBreached {
                        instrument: instrument.clone(),
                        current_otr,
                        max_otr,
                    },
                    RefCtx::new(Some(algo_id), Some(instrument), Some(now)),
                ));
            }
        }

        // 3. SEBI Order-to-Trade Ratio Check (algo)
        let cfg = &self.otr_config;
        let algo_verdict = match self.algo_trackers.get_mut(algo_id) {
            Some(t) => t.assess_prospective(now, cfg),
            None => OtrTracker::new().assess_prospective(now, cfg),
        };
        let window_otr = algo_verdict.ratio;
        if emit_metrics {
            crate::metrics::global_metrics().set_otr_ratio(
                &self.algo_registry,
                algo_id,
                "*",
                window_otr.to_f64().unwrap_or(0.0),
            );
        }
        if algo_verdict.breached {
            self.halt_algo_for_breach(
                &AlgoId::new(algo_id),
                format!("Automatic circuit breaker: 1-min OTR breached (ratio: {window_otr})"),
                now,
            );
            return Err(self.refuse(
                RiskRefusal::OtrBreached {
                    algo_id: algo_id.to_string(),
                    current_otr: window_otr,
                    max_otr,
                },
                RefCtx::new(Some(algo_id), Some(instrument), Some(now)),
            ));
        }
        if let Some(warning) = algo_verdict.warning {
            tracing::warn!(
                "Algo '{algo_id}' OTR in warning zone: {warning} > {}",
                self.otr_config.warning_threshold
            );
        }

        // 3.5 Per-Scrip OTR Circuit Breaker (SEBI scrip-level OTR limits)
        let cfg = &self.otr_config;
        let scrip_verdict = match self.scrip_trackers.get_mut(instrument) {
            Some(t) => t.assess_prospective(now, cfg),
            None => OtrTracker::new().assess_prospective(now, cfg),
        };
        let scrip_window_otr = scrip_verdict.ratio;
        if emit_metrics {
            crate::metrics::global_metrics().set_otr_ratio(
                &self.algo_registry,
                algo_id,
                instrument.symbol(),
                scrip_window_otr.to_f64().unwrap_or(0.0),
            );
        }
        if scrip_verdict.breached {
            tracing::warn!(
                "Scrip OTR breached for {} (ratio: {scrip_window_otr}); halting scrip",
                instrument.symbol()
            );
            self.scrip_halts.insert(instrument.clone(), now);
            return Err(self.refuse(
                RiskRefusal::ScripOtrBreached {
                    instrument: instrument.clone(),
                    current_otr: scrip_window_otr,
                    max_otr,
                },
                RefCtx::new(Some(algo_id), Some(instrument), Some(now)),
            ));
        }

        Ok(())
    }

    /// Record an approved placement/modification on the algo and scrip trackers.
    /// Capacity was verified by [`Self::check_tracker_capacity`]; allocates only
    /// the first time an algo or scrip is seen.
    fn commit_otr(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        op: GateOp,
        now: DateTime<Utc>,
    ) {
        let record = |t: &mut OtrTracker| match op {
            GateOp::Place(_) | GateOp::PlaceReducing => t.record_order_placement(now),
            GateOp::Modify => t.record_order_modification(now),
        };
        match self.algo_trackers.get_mut(algo_id) {
            Some(t) => record(t),
            None => {
                let mut t = OtrTracker::new();
                record(&mut t);
                self.algo_trackers.insert(AlgoId::new(algo_id), t);
            }
        }
        match self.scrip_trackers.get_mut(instrument) {
            Some(t) => record(t),
            None => {
                let mut t = OtrTracker::new();
                record(&mut t);
                self.scrip_trackers.insert(instrument.clone(), t);
            }
        }
    }

    /// The algo's daily loss and its limit, when the loss has reached the limit.
    fn algo_loss_over_limit(&self, algo_id: &str) -> Option<(Decimal, Decimal)> {
        let limit = self.limits.max_daily_loss_per_algo?;
        let loss = self
            .daily_loss_by_algo
            .get(algo_id)
            .copied()
            .unwrap_or(Decimal::ZERO);
        (loss >= limit).then_some((loss, limit))
    }

    /// Per-algo daily loss limit; a breach halts only that algo. An attested closing
    /// order trips the halt too, but is not refused by it.
    fn check_algo_daily_loss(
        &mut self,
        algo_id: &str,
        op: GateOp,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        let Some((loss, limit)) = self.algo_loss_over_limit(algo_id) else {
            return Ok(());
        };
        let reducing = matches!(op, GateOp::PlaceReducing);
        // An algo already halted got here as a closing order: do not halt it again.
        if !self
            .algo_states
            .get(algo_id)
            .is_some_and(AlgoState::is_halted)
        {
            self.halt_algo_with(
                &AlgoId::new(algo_id),
                format!("Algo daily loss limit breached: {loss} INR >= {limit} INR limit"),
                now,
                HaltCause::DailyLoss,
            );
        }
        if reducing {
            return Ok(());
        }
        let r = RiskRefusal::DailyLossExceeded {
            current_loss: loss,
            limit,
        };
        Err(self.refuse_liftable(r, RefCtx::new(Some(algo_id), None, Some(now))))
    }

    /// Step 7: maximum daily loss; a breach trips the global kill-switch. An attested
    /// closing order trips it too, but is not refused by it.
    fn check_daily_loss(
        &mut self,
        algo_id: &str,
        op: GateOp,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.check_algo_daily_loss(algo_id, op, now)?;
        // 7. Maximum Daily Loss Check
        let Some(max_loss) = self.limits.max_daily_loss else {
            return Ok(());
        };
        if self.daily_loss < max_loss {
            return Ok(());
        }
        // Trip global emergency kill-switch per SEBI requirements
        if !self.global_state.is_halted() {
            self.halt_global_with(
                format!(
                    "Daily loss limit breached: {} INR >= {} INR limit",
                    self.daily_loss, max_loss
                ),
                now,
                HaltCause::DailyLoss,
            );
        }
        if matches!(op, GateOp::PlaceReducing) {
            return Ok(());
        }
        let r = RiskRefusal::DailyLossExceeded {
            current_loss: self.daily_loss,
            limit: max_loss,
        };
        Err(self.refuse_liftable(r, RefCtx::new(Some(algo_id), None, Some(now))))
    }

    /// Zero-allocation pre-trade risk evaluation for the hot path.
    ///
    /// Unlike [`evaluate_core`](Self::evaluate_core), this method does not allocate
    /// on the HashMap entry path. It requires the algo ID to be pre-registered via
    /// [`register_algo_by`](Self::register_algo_by) and uses `HashMap::get()` instead of
    /// `HashMap::entry()` to avoid allocations.
    ///
    /// Target latency: < 15µs per order check.
    #[allow(clippy::too_many_arguments)]
    pub fn check_order_fast(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        side: OrderSide,
        quantity: Quantity,
        limit_price: Option<Price>,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.defer_exit = false;
        self.roll_to(now);
        let start_time = crate::metrics::EvalTimer::start();
        let result =
            self.check_order_fast_checks(algo_id, instrument, side, quantity, limit_price, now);

        let duration_secs = start_time.elapsed_secs();
        let metrics = crate::metrics::global_metrics();
        metrics.record_evaluation_duration(duration_secs);

        match &result {
            Ok(()) => {
                metrics.record_order_evaluated(&self.algo_registry, algo_id, true);
            }
            Err(refusal) => {
                metrics.record_order_evaluated(&self.algo_registry, algo_id, false);
                metrics.record_breach(&self.algo_registry, algo_id, refusal.rule());
            }
        }

        result
    }

    /// Zero-allocation approve path: the shared pipeline without metrics gauges.
    fn check_order_fast_checks(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        side: OrderSide,
        quantity: Quantity,
        limit_price: Option<Price>,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        self.evaluate_core_checks(
            algo_id,
            instrument,
            GateOp::Place(side),
            side,
            quantity,
            PriceSpec::from_limit(limit_price),
            now,
            false,
            Extras::default(),
        )
    }

    /// Check single-scrip position concentration against portfolio equity.
    ///
    /// Returns `Ok(())` if no concentration limit is configured, or if the
    /// position value is within the allowed percentage of total equity.
    /// Returns `Err(RiskRefusal::PositionConcentrationExceeded)` if the limit
    /// is breached.
    pub fn check_position_concentration(
        &mut self,
        instrument: &InstrumentId,
        position_value: Decimal,
        total_equity: Decimal,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        if let Some(max_frac) = self.limits.effective_position_concentration() {
            if total_equity <= Decimal::ZERO {
                if self.limits.strictness.is_fail_closed() {
                    let r = RiskRefusal::MissingReferenceData {
                        instrument: Some(instrument.clone()),
                        field: ReferenceField::TotalEquity,
                    };
                    return Err(self.refuse(r, RefCtx::new(None, Some(instrument), Some(now))));
                }
            } else {
                let concentration = position_value / total_equity;
                if concentration > max_frac {
                    let max_pct = max_frac * Decimal::from(100);
                    let r = RiskRefusal::PositionConcentrationExceeded {
                        instrument: instrument.clone(),
                        position_value,
                        total_equity,
                        max_pct,
                    };
                    return Err(self.refuse(r, RefCtx::new(None, Some(instrument), Some(now))));
                }
            }
        }
        Ok(())
    }

    /// Suggest how many slices are needed to bring an order under the freeze limit.
    ///
    /// Returns `Ok(num_slices)` if a freeze limit exists and the order exceeds it,
    /// where `num_slices` is the minimum number of child orders needed so each
    /// slice is at or below the freeze limit.
    /// Returns `Ok(1)` if no freeze limit exists or the order is within the limit.
    pub fn suggest_freeze_slices(&self, instrument: &InstrumentId, quantity: Quantity) -> u32 {
        if let Some(freeze_qty) = self.limits.freeze_limits.get(instrument) {
            if freeze_qty.value() > Decimal::ZERO && quantity.value() > freeze_qty.value() {
                // Decimal ceiling division: ceil(quantity / freeze_qty).
                let slices = (quantity.value() / freeze_qty.value()).ceil();
                return slices.to_u32().unwrap_or(u32::MAX).max(1);
            }
        }
        1
    }

    /// Check MIS (intraday) gross leverage against portfolio equity.
    ///
    /// Returns `Ok(())` if no leverage limit is configured, or if the gross
    /// exposure is within the allowed leverage multiple of total equity.
    /// Returns `Err(RiskRefusal::MisLeverageExceeded)` if the limit is breached.
    pub fn check_mis_leverage(
        &mut self,
        gross_exposure: Decimal,
        total_equity: Decimal,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        if let Some(max_leverage) = self.limits.max_mis_leverage {
            if total_equity <= Decimal::ZERO {
                if self.limits.strictness.is_fail_closed() {
                    let r = RiskRefusal::MissingReferenceData {
                        instrument: None,
                        field: ReferenceField::TotalEquity,
                    };
                    return Err(self.refuse(r, RefCtx::new(None, None, Some(now))));
                }
            } else {
                let leverage = gross_exposure / total_equity;
                if leverage > max_leverage {
                    let r = RiskRefusal::MisLeverageExceeded {
                        gross_exposure,
                        total_equity,
                        max_leverage,
                    };
                    return Err(self.refuse(r, RefCtx::new(None, None, Some(now))));
                }
            }
        }
        Ok(())
    }

    /// Synchronously validate a position sizing request against a risk budget and engine state.
    pub fn validate_sizing_request(
        &self,
        request: &PositionSizingRequest,
        budget: &RiskBudget,
    ) -> Result<(), RiskError> {
        if let GlobalState::Halted { reason, .. } = &self.global_state {
            return Err(RiskError::SizingRefusal(
                SizingRiskRefusal::PlatformHalted {
                    reason: reason.clone(),
                },
            ));
        }

        // Reduce-only: sizing always establishes new exposure, so it is refused
        // the same way the order paths refuse order-opening BUY orders.
        if self.global_state == GlobalState::ReduceOnly {
            return Err(RiskError::SizingRefusal(
                SizingRiskRefusal::ReduceOnlyViolation {
                    details: "platform is reduce-only; new position sizing is not permitted"
                        .to_string(),
                },
            ));
        }

        let mut effective_budget = budget.clone();
        if effective_budget.freeze_limit_qty.is_none() {
            if let Some(freeze) = self.limits.freeze_limits.get(&request.instrument) {
                effective_budget.freeze_limit_qty = Some(*freeze);
            }
        }

        crate::sizing_gate::validate_sizing_request(request, &effective_budget)
    }

    /// Synchronously validate a trade plan's stop protection.
    ///
    /// Runs [`validate_trade_plan`] with the engine's configured
    /// `price_collar_bps` (when present) and the engine's stop-protection
    /// configuration. `atr` / `adr_pct` are the scrip's ATR and ADR% when known;
    /// `None` skips the corresponding rule. Pure, synchronous, `Result<(), RiskRefusal>`
    /// on the same check-path style as the order checks.
    pub fn check_trade_plan(
        &mut self,
        plan: &tantra_research::TradePlan,
        reference: Price,
        atr: Option<Decimal>,
        adr_pct: Option<Decimal>,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        let collar_bps = self.limits.price_collar_bps.map(Decimal::from);
        let result = validate_trade_plan(
            plan,
            reference,
            atr,
            adr_pct,
            collar_bps,
            &self.stop_protection,
        );
        result.map_err(|r| self.refuse(r, RefCtx::new(None, None, Some(now))))
    }

    /// Synchronously validate a trailing-stop update (no-widening TSL rule).
    ///
    /// Long stops must tighten upward (`new >= current`); short stops must
    /// tighten downward (`new <= current`). Any widening request is refused.
    pub fn check_stop_update(
        &mut self,
        side: OrderSide,
        current_stop: Price,
        new_stop: Price,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        let result = validate_stop_update(side, current_stop, new_stop);
        result.map_err(|r| self.refuse(r, RefCtx::new(None, None, Some(now))))
    }

    /// Non-bypassable options suitability check shared by agent research tools
    /// (`options_feasibility_check`) and pre-trade F&O order staging (gap 0016).
    ///
    /// Global halt maps to `GlobalHalted`; reduce-only maps to `ReduceOnlyViolation`
    /// (options candidates open exposure); malformed input maps to `InvalidOrder`;
    /// a Refused verdict maps to `OptionsSuitabilityRefused`. Suitable and
    /// Conditional return the full check. Every refusal is recorded.
    pub fn check_options_suitability(
        &mut self,
        input: &OptionsSuitabilityInput,
        limits: &OptionsSuitabilityLimits,
        now: DateTime<Utc>,
    ) -> Result<OptionsCapitalCheck, RiskRefusal> {
        let outcome = if let GlobalState::Halted { reason, .. } = &self.global_state {
            Err(RiskRefusal::GlobalHalted {
                reason: reason.clone(),
            })
        } else if self.global_state == GlobalState::ReduceOnly {
            Err(RiskRefusal::ReduceOnlyViolation {
                details: "options candidate opens new exposure while reduce-only".to_string(),
            })
        } else {
            match evaluate_options_suitability(input, limits) {
                Err(OptionsSuitabilityError::InvalidInput(error))
                | Err(OptionsSuitabilityError::InvalidLimits(error)) => {
                    Err(RiskRefusal::InvalidOrder { error })
                }
                Ok(check) => match check.verdict() {
                    tantra_core::SuitabilityVerdict::Refused { reasons } => {
                        Err(RiskRefusal::OptionsSuitabilityRefused {
                            reasons: reasons.clone(),
                        })
                    }
                    _ => Ok(check),
                },
            }
        };
        outcome.map_err(|r| self.refuse(r, RefCtx::new(None, None, Some(now))))
    }

    /// Portfolio accumulation gate shared by research proposals and pre-trade staging (gap 0017).
    ///
    /// Halt maps to `GlobalHalted`. Reduce-only is NOT applied here: the gate
    /// itself exempts risk-reducing orders. Every refusal is recorded.
    pub fn check_portfolio_concentration(
        &mut self,
        input: &ConcentrationInput,
        limits: &ConcentrationLimits,
        now: DateTime<Utc>,
    ) -> Result<ConcentrationReport, RiskRefusal> {
        let outcome = if let GlobalState::Halted { reason, .. } = &self.global_state {
            Err(RiskRefusal::GlobalHalted {
                reason: reason.clone(),
            })
        } else {
            evaluate_concentration(input, limits)
        };
        outcome.map_err(|r| self.refuse(r, RefCtx::new(None, None, Some(now))))
    }
}

impl crate::audit::RiskGate for RiskEngine {
    fn check_order(&mut self, order: &OrderRequest, now: DateTime<Utc>) -> Result<(), RiskRefusal> {
        RiskEngine::check_order(self, order, now)
    }

    fn check_order_fast(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        side: OrderSide,
        quantity: Quantity,
        limit_price: Option<Price>,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        RiskEngine::check_order_fast(self, algo_id, instrument, side, quantity, limit_price, now)
    }

    fn check_modify(
        &mut self,
        resting: &RestingOrderSnapshot,
        req: &ModifyRequest,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        RiskEngine::check_modify(self, resting, req, now)
    }

    fn check_decision(
        &mut self,
        decision: &Decision,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal> {
        RiskEngine::check_decision(self, decision, now)
    }
}

impl crate::audit::RiskControl for RiskEngine {
    fn resume_global_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        now: DateTime<Utc>,
    ) -> Result<crate::audit::StateChange, crate::audit::ResumeError> {
        RiskEngine::resume_global_by(self, operator, now)
    }

    fn resume_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> Result<crate::audit::StateChange, crate::audit::ResumeError> {
        RiskEngine::resume_algo_by(self, operator, algo_id, now)
    }

    fn resume_limit_halts_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        now: DateTime<Utc>,
    ) -> Vec<crate::audit::StateChange> {
        RiskEngine::resume_limit_halts_by(self, operator, now)
    }

    fn register_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &AlgoId,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        RiskEngine::register_algo_by(self, operator, algo_id, now)
    }

    fn suspend_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        reason: &str,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        RiskEngine::suspend_algo_by(self, operator, algo_id, reason, now)
    }

    fn reactivate_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        RiskEngine::reactivate_algo_by(self, operator, algo_id, now)
    }

    fn unregister_algo_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        RiskEngine::unregister_algo_by(self, operator, algo_id, now)
    }

    fn engage_kill_switch_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        scope: KillSwitchScope,
        reason: String,
        now: DateTime<Utc>,
    ) -> crate::audit::StateChange {
        RiskEngine::engage_kill_switch_by(self, operator, scope, reason, now)
    }

    fn release_kill_switch_by(
        &mut self,
        operator: &crate::audit::OperatorId,
        scope: KillSwitchScope,
        now: DateTime<Utc>,
    ) -> Result<crate::audit::StateChange, crate::audit::ResumeError> {
        RiskEngine::release_kill_switch_by(self, operator, scope, now)
    }
}
