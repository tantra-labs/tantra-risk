//! SEBI Order-to-Trade Ratio (OTR) tracker and per-algo circuit breaker.
//!
//! Under SEBI regulatory framework (and Retail Algo Circular effective August 1, 2025),
//! algorithmic orders must maintain acceptable OTR levels to avoid exchange penalties
//! and regulatory intervention.
//!
//! The tracker supports both cumulative totals (for backward compatibility) and
//! sliding-window OTR computation over 1-minute, 5-minute, and session windows
//! using a circular ring buffer of event timestamps.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Default grace period (orders) before OTR limits are strictly enforced.
///
/// The single source for every OTR grace threshold in the workspace.
pub const DEFAULT_MIN_ORDERS_BEFORE_ENFORCEMENT: u64 = 20;

/// Configuration for OTR enforcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OtrConfig {
    /// Maximum allowed Order-to-Trade Ratio (e.g., 50.0).
    pub max_otr: Decimal,
    /// Minimum order operations before OTR limits are strictly enforced.
    /// Prevents premature halting on the very first few orders.
    pub min_orders_before_enforcement: u64,
    /// Soft warning threshold ratio. When OTR exceeds this but is below
    /// `max_otr`, a warning is emitted but the algo is not halted.
    pub warning_threshold: Decimal,
    /// Sliding window duration in milliseconds for short-term OTR (default 1 minute).
    pub window_1min_ms: u64,
    /// Sliding window duration in milliseconds for medium-term OTR (default 5 minutes).
    pub window_5min_ms: u64,

    /// Cooling-off period in milliseconds after an OTR breach halt before
    /// automatic resumption is attempted. `0` means no auto-resume.
    pub halt_cooldown_ms: u64,
}

impl Default for OtrConfig {
    fn default() -> Self {
        Self {
            // Default 50:1 ratio
            max_otr: Decimal::from(50),
            // Grace period of first 20 orders before hard clamping
            min_orders_before_enforcement: DEFAULT_MIN_ORDERS_BEFORE_ENFORCEMENT,
            // Soft warning at 80% of the max ratio
            warning_threshold: Decimal::from(40),
            // 1 minute window
            window_1min_ms: 60_000,
            // 5 minute window
            window_5min_ms: 300_000,
            // No auto-resume by default
            halt_cooldown_ms: 0,
        }
    }
}

/// A timestamped order event for sliding-window OTR computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderEvent {
    /// Event timestamp.
    pub ts: DateTime<Utc>,
    /// Event type: placement, modification/cancellation, or fill.
    pub kind: OrderEventKind,
}

/// Type of order event tracked for OTR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderEventKind {
    /// New order placed.
    Placement,
    /// Order modified or cancelled.
    ModOrCancel,
    /// Trade executed / fill received.
    Fill,
}

/// Statistics and real-time state for an algorithm's OTR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
pub struct OtrTracker {
    /// Total new orders placed by this algo (cumulative).
    pub orders_placed: u64,
    /// Total order modifications requested (cumulative).
    pub orders_modified: u64,
    /// Total cancellations requested (cumulative).
    pub orders_cancelled: u64,
    /// Total executed trades / fills (cumulative).
    pub trades_executed: u64,
    /// Ring buffer of recent order events for sliding-window computation.
    #[serde(skip)]
    events: VecDeque<OrderEvent>,
    /// Placements + mod/cancels currently in `events` (kept in lockstep).
    #[serde(skip)]
    #[schemars(skip)]
    ops_in_window: u64,
    /// Fills currently in `events` (kept in lockstep).
    #[serde(skip)]
    #[schemars(skip)]
    fills_in_window: u64,
}

impl OtrTracker {
    /// Create a new OTR tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear all counters and windowed events (session rollover).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Record a newly placed order.
    pub fn record_order_placement(&mut self, ts: DateTime<Utc>) {
        self.orders_placed += 1;
        self.ops_in_window += 1;
        self.events.push_back(OrderEvent {
            ts,
            kind: OrderEventKind::Placement,
        });
    }

    /// Record a modification of a resting order (counts as a mod/cancel event
    /// in the sliding-window OTR).
    pub fn record_order_modification(&mut self, ts: DateTime<Utc>) {
        self.orders_modified += 1;
        self.ops_in_window += 1;
        self.events.push_back(OrderEvent {
            ts,
            kind: OrderEventKind::ModOrCancel,
        });
    }

    /// Record an order cancellation (name kept for API compatibility; use
    /// [`record_order_modification`](Self::record_order_modification) for modifies).
    pub fn record_order_mod_or_cancel(&mut self, ts: DateTime<Utc>) {
        self.orders_cancelled += 1;
        self.ops_in_window += 1;
        self.events.push_back(OrderEvent {
            ts,
            kind: OrderEventKind::ModOrCancel,
        });
    }

    /// Record an executed trade / fill.
    pub fn record_fill(&mut self, ts: DateTime<Utc>) {
        self.trades_executed += 1;
        self.fills_in_window += 1;
        self.events.push_back(OrderEvent {
            ts,
            kind: OrderEventKind::Fill,
        });
    }

    /// Total order operations (placements + modifications + cancellations).
    pub fn total_order_operations(&self) -> u64 {
        self.orders_placed + self.orders_modified + self.orders_cancelled
    }

    /// Current real-time OTR ratio as Decimal (cumulative).
    pub fn current_otr(&self) -> Decimal {
        let ops = Decimal::from(self.total_order_operations());
        let trades = Decimal::from(self.trades_executed.max(1));
        ops / trades
    }

    /// Compute sliding-window OTR over the given window duration.
    ///
    /// Evicts events older than `window_ms` from the ring buffer and computes
    /// the OTR ratio over events within the window.
    pub fn window_otr(&mut self, now: DateTime<Utc>, window_ms: u64) -> Decimal {
        self.evict_expired(now, window_ms);
        let ops = Decimal::from(self.ops_in_window);
        let trades = Decimal::from(self.fills_in_window.max(1));
        ops / trades
    }

    /// Sliding-window OTR as it would be if one more placement/modification were
    /// recorded at `now`, plus the cumulative operation count after that event.
    /// Does not record anything (only evicts expired events), so a refused order
    /// never counts toward OTR (gap 0014).
    pub fn prospective_window_otr(&mut self, now: DateTime<Utc>, window_ms: u64) -> (u64, Decimal) {
        self.evict_expired(now, window_ms);
        let ops = Decimal::from(self.ops_in_window + 1);
        let trades = Decimal::from(self.fills_in_window.max(1));
        (self.total_order_operations() + 1, ops / trades)
    }

    fn evict_expired(&mut self, now: DateTime<Utc>, window_ms: u64) {
        let cutoff = now - chrono::Duration::milliseconds(window_ms as i64);
        while let Some(front) = self.events.front() {
            if front.ts < cutoff {
                match front.kind {
                    OrderEventKind::Fill => self.fills_in_window -= 1,
                    _ => self.ops_in_window -= 1,
                }
                self.events.pop_front();
            } else {
                break;
            }
        }
    }

    /// OTR over the short-term sliding window configured by
    /// [`OtrConfig::window_1min_ms`]. This is the window the risk engine enforces.
    pub fn window_otr_1min(&mut self, now: DateTime<Utc>, config: &OtrConfig) -> Decimal {
        self.window_otr(now, config.window_1min_ms)
    }

    /// OTR over the medium-term sliding window configured by
    /// [`OtrConfig::window_5min_ms`].
    ///
    /// Analysis-only: no enforcement path currently consults the 5-minute tier
    /// (`RiskEngine` enforces only the short-term window). Kept so configuring
    /// `window_5min_ms` has a real observable effect instead of being dead config.
    pub fn window_otr_5min(&mut self, now: DateTime<Utc>, config: &OtrConfig) -> Decimal {
        self.window_otr(now, config.window_5min_ms)
    }

    /// Check if this algo has breached the OTR threshold (cumulative).
    pub fn is_breached(&self, config: &OtrConfig) -> bool {
        if self.total_order_operations() < config.min_orders_before_enforcement {
            return false;
        }
        self.current_otr() > config.max_otr
    }

    /// Check if this algo is in the warning zone (OTR above warning threshold
    /// but below max). Returns `Some(warning_ratio)` if in warning zone.
    pub fn warning_ratio(&self, config: &OtrConfig) -> Option<Decimal> {
        let otr = self.current_otr();
        if otr > config.warning_threshold && otr <= config.max_otr {
            Some(otr)
        } else {
            None
        }
    }

    /// Returns the number of events currently in the ring buffer.
    pub fn event_count(&self) -> usize {
        self.events.len()
    }
}
