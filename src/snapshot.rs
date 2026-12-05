//! Risk-state snapshot, restrictive restore and status view (ADR 0008).

use crate::algo_registry::AlgoRegistrationStatus;
use crate::engine::RiskEngine;
use crate::limits::RiskStrictness;
use crate::otr::OtrTracker;
use crate::state::{AlgoState, GlobalState, MarketCircuitHalt};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tantra_core::InstrumentId;

/// Current snapshot schema version.
pub const RISK_SNAPSHOT_VERSION: u32 = 1;

/// Serializable, deterministic image of the restart-relevant risk state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RiskSnapshot {
    /// Schema version ([`RISK_SNAPSHOT_VERSION`]).
    pub version: u32,
    /// When the snapshot was taken (caller supplied).
    pub taken_at: DateTime<Utc>,
    /// Global state.
    pub global_state: GlobalState,
    /// Market-wide circuit halt, if any.
    pub market_circuit: Option<MarketCircuitHalt>,
    /// Per-algo halt state.
    pub algo_states: BTreeMap<String, AlgoState>,
    /// Algo registry entries.
    pub algo_registry: BTreeMap<String, AlgoRegistrationStatus>,
    /// Per-algo OTR trackers.
    pub algo_trackers: BTreeMap<String, OtrTracker>,
    /// Per-instrument OTR trackers (sorted; instrument ids cannot be JSON keys).
    pub scrip_trackers: Vec<(InstrumentId, OtrTracker)>,
    /// Refusal counters.
    pub refusal_counts: BTreeMap<String, u64>,
    /// Cumulative turnover per key.
    pub cumulative_turnover: BTreeMap<String, Decimal>,
    /// Cumulative PnL per key.
    pub cumulative_pnl: BTreeMap<String, Decimal>,
    /// Recent order timestamps (rate limiter).
    pub order_history: Vec<DateTime<Utc>>,
    /// Realised daily loss.
    pub daily_loss: Decimal,
    /// Realised daily loss per algo.
    #[serde(default)]
    pub daily_loss_by_algo: BTreeMap<String, Decimal>,
    /// Trading day the day-scoped counters belong to.
    #[serde(default)]
    pub session_day: Option<chrono::NaiveDate>,
}

/// How much of a snapshot to apply on restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RestoreScope {
    /// Only halts/suspensions: for a snapshot from an earlier trading day
    /// (until gap 0009 rollover exists).
    HaltsOnly,
    /// Halts plus counters, loss, trackers and history: same trading day.
    Full,
}

/// Snapshot restore failure.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SnapshotError {
    /// Snapshot schema version mismatch.
    #[error("unsupported risk snapshot version {found} (expected {expected})")]
    UnsupportedVersion {
        /// Version found in the snapshot.
        found: u32,
        /// Version this build supports.
        expected: u32,
    },
}

/// Operational status view of the risk gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RiskStatus {
    /// Global state.
    pub global_state: GlobalState,
    /// Market circuit halt, if any.
    pub market_circuit: Option<MarketCircuitHalt>,
    /// Sorted algo ids halted or suspended.
    pub halted_algos: Vec<String>,
    /// Active strictness.
    pub strictness: RiskStrictness,
    /// Number of price bands loaded.
    pub price_bands_loaded: usize,
    /// Number of freeze limits loaded.
    pub freeze_limits_loaded: usize,
    /// Current daily loss.
    pub daily_loss: Decimal,
    /// Configured max daily loss.
    pub max_daily_loss: Option<Decimal>,
    /// False when globally halted or market-circuit halted.
    pub accepting_orders: bool,
}

fn global_rank(s: &GlobalState) -> u8 {
    match s {
        GlobalState::Active => 0,
        GlobalState::ReduceOnly => 1,
        GlobalState::Halted { .. } => 2,
    }
}

fn merge_tracker<K: Clone>(
    current: Option<&OtrTracker>,
    snap: &OtrTracker,
    key: &K,
    mut put: impl FnMut(K, OtrTracker),
) {
    let replace = match current {
        None => true,
        Some(c) => c.total_order_operations() < snap.total_order_operations(),
    };
    if replace {
        put(key.clone(), snap.clone());
    }
}

impl RiskEngine {
    /// Capture the restart-relevant state with deterministic ordering.
    pub fn snapshot(&self, taken_at: DateTime<Utc>) -> RiskSnapshot {
        let mut scrip_trackers: Vec<(InstrumentId, OtrTracker)> = self
            .scrip_trackers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        scrip_trackers.sort_by(|a, b| a.0.cmp(&b.0));
        RiskSnapshot {
            version: RISK_SNAPSHOT_VERSION,
            taken_at,
            global_state: self.global_state.clone(),
            market_circuit: self.market_circuit.clone(),
            algo_states: self
                .algo_states
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            algo_registry: self.algo_registry.entries().into_iter().collect(),
            algo_trackers: self
                .algo_trackers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            scrip_trackers,
            refusal_counts: self
                .refusal_counts
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            cumulative_turnover: self
                .cumulative_turnover
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            cumulative_pnl: self
                .cumulative_pnl
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            order_history: self.order_history.iter().copied().collect(),
            daily_loss: self.daily_loss,
            daily_loss_by_algo: self
                .daily_loss_by_algo
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            session_day: self.session_day,
        }
    }

    /// Merge a snapshot into this engine without ever relaxing current state.
    /// Idempotent. On version mismatch the engine is left unchanged.
    ///
    /// Meant for boot, before the engine serves orders: the registry is a union, so
    /// an algo deregistered in this process after the snapshot was taken comes back.
    pub fn restore_restrictive(
        &mut self,
        snapshot: &RiskSnapshot,
        scope: RestoreScope,
    ) -> Result<(), SnapshotError> {
        if snapshot.version != RISK_SNAPSHOT_VERSION {
            return Err(SnapshotError::UnsupportedVersion {
                found: snapshot.version,
                expected: RISK_SNAPSHOT_VERSION,
            });
        }

        if global_rank(&snapshot.global_state) >= global_rank(&self.global_state) {
            self.global_state = snapshot.global_state.clone();
        }
        if self.market_circuit.is_none() {
            self.market_circuit = snapshot.market_circuit.clone();
        }
        for (id, st) in &snapshot.algo_states {
            if st.is_halted() || !self.algo_states.contains_key(id) {
                self.algo_states.insert(id.clone(), st.clone());
            }
        }
        for (id, st) in &snapshot.algo_registry {
            let cur = self.algo_registry.status(id);
            let merged = match (&cur, st) {
                (_, AlgoRegistrationStatus::NotRegistered) => continue,
                (AlgoRegistrationStatus::Suspended { .. }, AlgoRegistrationStatus::Active) => {
                    continue;
                }
                _ => st.clone(),
            };
            self.algo_registry.set_status(id.clone(), merged);
        }

        if scope == RestoreScope::Full {
            self.daily_loss = self.daily_loss.max(snapshot.daily_loss);
            for (k, v) in &snapshot.daily_loss_by_algo {
                let e = self.daily_loss_by_algo.entry(k.clone()).or_insert(*v);
                *e = (*e).max(*v);
            }
            if self.session_day.is_none() {
                self.session_day = snapshot.session_day;
            }
            for (k, v) in &snapshot.cumulative_turnover {
                let e = self.cumulative_turnover.entry(k.clone()).or_insert(*v);
                *e = (*e).max(*v);
            }
            for (k, v) in &snapshot.cumulative_pnl {
                let e = self.cumulative_pnl.entry(k.clone()).or_insert(*v);
                *e = (*e).min(*v);
            }
            for (k, v) in &snapshot.refusal_counts {
                let e = self.refusal_counts.entry(k.clone()).or_insert(*v);
                *e = (*e).max(*v);
            }
            for (k, t) in &snapshot.algo_trackers {
                let cur = self.algo_trackers.get(k).cloned();
                merge_tracker(cur.as_ref(), t, k, |k, t| {
                    self.algo_trackers.insert(k, t);
                });
            }
            for (k, t) in &snapshot.scrip_trackers {
                let cur = self.scrip_trackers.get(k).cloned();
                merge_tracker(cur.as_ref(), t, k, |k, t| {
                    self.scrip_trackers.insert(k, t);
                });
            }
            // Multiset merge: per timestamp keep the larger count, so same-instant
            // orders already in this engine are never collapsed (that would relax
            // the order-rate limit).
            let mut counts: BTreeMap<DateTime<Utc>, (usize, usize)> = BTreeMap::new();
            for ts in &self.order_history {
                counts.entry(*ts).or_default().0 += 1;
            }
            for ts in &snapshot.order_history {
                counts.entry(*ts).or_default().1 += 1;
            }
            self.order_history = counts
                .into_iter()
                .flat_map(|(ts, (cur, snap))| std::iter::repeat_n(ts, cur.max(snap)))
                .collect();
        }
        Ok(())
    }

    /// Operational status view.
    pub fn status(&self) -> RiskStatus {
        let mut halted: BTreeSet<String> = self
            .algo_states
            .iter()
            .filter(|(_, s)| s.is_halted())
            .map(|(k, _)| k.clone())
            .collect();
        for (id, st) in self.algo_registry.entries() {
            if matches!(st, AlgoRegistrationStatus::Suspended { .. }) {
                halted.insert(id);
            }
        }
        RiskStatus {
            global_state: self.global_state.clone(),
            market_circuit: self.market_circuit.clone(),
            halted_algos: halted.into_iter().collect(),
            strictness: self.limits.strictness,
            price_bands_loaded: self.price_bands.len(),
            freeze_limits_loaded: self.limits.freeze_limits.len(),
            daily_loss: self.daily_loss,
            max_daily_loss: self.limits.max_daily_loss,
            accepting_orders: !matches!(self.global_state, GlobalState::Halted { .. })
                && self.market_circuit.is_none(),
        }
    }
}
