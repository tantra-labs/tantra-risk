//! Risk-state snapshot, restrictive restore and status view (ADR 0008).

use crate::algo_registry::AlgoRegistrationStatus;
use crate::engine::RiskEngine;
use crate::limits::RiskStrictness;
use crate::otr::OtrTracker;
use crate::state::{AlgoState, GlobalState, HaltCause, MarketCircuitHalt};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tantra_core::InstrumentId;
use tantra_core::{AccountId, AlgoId};

/// Oldest snapshot version restore still accepts (no scrip halts).
pub const RISK_SNAPSHOT_MIN_VERSION: u32 = 1;

/// Current snapshot schema version.
pub const RISK_SNAPSHOT_VERSION: u32 = 2;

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
    /// Realised daily loss per account (`client_id`).
    #[serde(default)]
    pub daily_loss_by_account: BTreeMap<String, Decimal>,
    /// Trading day the day-scoped counters belong to.
    #[serde(default)]
    pub session_day: Option<chrono::NaiveDate>,
    /// Cause of the global halt, if halted (a halt with no cause counts as operator).
    #[serde(default)]
    pub global_halt_cause: Option<HaltCause>,
    /// Cause of each per-algo halt (a halt with no cause counts as operator).
    #[serde(default)]
    pub algo_halt_causes: BTreeMap<String, HaltCause>,
    /// Whether a limit halt landed on top of an operator reduce-only setting.
    #[serde(default)]
    pub reduce_only_before_halt: bool,
    /// Per-scrip OTR halts with their halt time (sorted by instrument; v2).
    #[serde(default)]
    pub scrip_halts: Vec<(InstrumentId, DateTime<Utc>)>,
    /// Account kill switches (account id to reason).
    #[serde(default)]
    pub account_halts: BTreeMap<String, String>,
    /// MCP kill switch reason, when engaged.
    #[serde(default)]
    pub mcp_halt: Option<String>,
}

impl RiskSnapshot {
    /// Pick the restore scope for restoring this snapshot at time `now`.
    ///
    /// The snapshot's day is its `session_day`, or the trading day of `taken_at`
    /// when it has none. `Full` when that day is today or later (a day ahead of
    /// the clock is treated as today: the strict side), else `HaltsOnly`.
    pub fn scope_at(&self, now: DateTime<Utc>) -> RestoreScope {
        let day = self
            .session_day
            .unwrap_or_else(|| RiskEngine::trading_day(self.taken_at));
        if day >= RiskEngine::trading_day(now) {
            RestoreScope::Full
        } else {
            RestoreScope::HaltsOnly
        }
    }
}

/// How much of a snapshot to apply on restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RestoreScope {
    /// Only operator halts, reduce-only, circuit, registry and suspensions: for
    /// a snapshot from an earlier trading day. Limit-breach halts, scrip halts
    /// included, are dropped (a new day lifts them); a global one counts as reduce-only when its
    /// reduce-only-before-halt flag is set, else as active.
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
        Some(c) => c.day_order_operations() < snap.day_order_operations(),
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
        let mut scrip_halts: Vec<(InstrumentId, DateTime<Utc>)> = self
            .scrip_halts
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        scrip_halts.sort_by(|a, b| a.0.cmp(&b.0));
        RiskSnapshot {
            version: RISK_SNAPSHOT_VERSION,
            taken_at,
            global_state: self.global_state.clone(),
            market_circuit: self.market_circuit.clone(),
            algo_states: self
                .algo_states
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), v.clone()))
                .collect(),
            algo_registry: self.algo_registry.entries().into_iter().collect(),
            algo_trackers: self
                .algo_trackers
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), v.clone()))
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
                .map(|(k, v)| (k.as_str().to_string(), *v))
                .collect(),
            cumulative_pnl: self
                .cumulative_pnl
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), *v))
                .collect(),
            order_history: self.order_history.iter().copied().collect(),
            daily_loss: self.daily_loss,
            daily_loss_by_algo: self
                .daily_loss_by_algo
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), *v))
                .collect(),
            daily_loss_by_account: self
                .daily_loss_by_account
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), *v))
                .collect(),
            session_day: self.session_day,
            global_halt_cause: self.global_halt_cause,
            algo_halt_causes: self
                .algo_halt_causes
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), *v))
                .collect(),
            reduce_only_before_halt: self.reduce_only_before_halt,
            scrip_halts,
            account_halts: self
                .account_halts
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), v.clone()))
                .collect(),
            mcp_halt: self.mcp_halt.clone(),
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
        if !(RISK_SNAPSHOT_MIN_VERSION..=RISK_SNAPSHOT_VERSION).contains(&snapshot.version) {
            return Err(SnapshotError::UnsupportedVersion {
                found: snapshot.version,
                expected: RISK_SNAPSHOT_VERSION,
            });
        }

        self.merge_global(snapshot, scope);
        // Scrip halts are order-to-trade limit halts: a new trading day lifts them
        // (`roll_to_day` clears them), so only a same-day restore keeps them.
        if scope == RestoreScope::Full {
            for (inst, at) in &snapshot.scrip_halts {
                let e = self.scrip_halts.entry(inst.clone()).or_insert(*at);
                *e = (*e).min(*at);
            }
        }
        // Operator kill switches persist across days and are never relaxed by restore.
        for (id, reason) in &snapshot.account_halts {
            self.account_halts
                .entry(AccountId::new(id.as_str()))
                .or_insert_with(|| reason.clone());
        }
        if self.mcp_halt.is_none() {
            self.mcp_halt = snapshot.mcp_halt.clone();
        }
        if self.market_circuit.is_none() {
            self.market_circuit = snapshot.market_circuit.clone();
        }
        for (id, st) in &snapshot.algo_states {
            if st.is_halted() {
                let snap_cause = snapshot
                    .algo_halt_causes
                    .get(id.as_str())
                    .copied()
                    .unwrap_or(HaltCause::Operator);
                if snap_cause.is_limit() && scope == RestoreScope::HaltsOnly {
                    continue;
                }
                // Keep the current halt when it is the stricter one: operator, then
                // order-to-trade, then daily loss (which lets closing orders through).
                let cur_cause = self
                    .algo_states
                    .get(id.as_str())
                    .is_some_and(AlgoState::is_halted)
                    .then(|| {
                        self.algo_halt_causes
                            .get(id.as_str())
                            .copied()
                            .unwrap_or(HaltCause::Operator)
                    });
                let keep = match cur_cause {
                    Some(HaltCause::Operator) => snap_cause.is_limit(),
                    Some(HaltCause::LimitBreach) => snap_cause == HaltCause::DailyLoss,
                    Some(HaltCause::DailyLoss) | None => false,
                };
                if keep {
                    continue;
                }
                self.algo_states
                    .insert(AlgoId::new(id.as_str()), st.clone());
                self.algo_halt_causes
                    .insert(AlgoId::new(id.as_str()), snap_cause);
            } else if !self.algo_states.contains_key(id.as_str()) {
                self.algo_states
                    .insert(AlgoId::new(id.as_str()), st.clone());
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
            self.algo_registry.set_status(id.as_str(), merged);
        }

        if scope == RestoreScope::Full {
            self.daily_loss = self.daily_loss.max(snapshot.daily_loss);
            for (k, v) in &snapshot.daily_loss_by_algo {
                let e = self
                    .daily_loss_by_algo
                    .entry(AlgoId::new(k.as_str()))
                    .or_insert(*v);
                *e = (*e).max(*v);
            }
            let max = self.max_tracked_accounts();
            for (k, v) in &snapshot.daily_loss_by_account {
                let id = AccountId::new(k.as_str());
                if !self.daily_loss_by_account.contains_key(&id)
                    && self.daily_loss_by_account.len() >= max
                {
                    continue;
                }
                let e = self.daily_loss_by_account.entry(id).or_insert(*v);
                *e = (*e).max(*v);
            }
            if self.session_day.is_none() {
                self.session_day = snapshot
                    .session_day
                    .or_else(|| Some(RiskEngine::trading_day(snapshot.taken_at)));
            }
            for (k, v) in &snapshot.cumulative_turnover {
                let e = self
                    .cumulative_turnover
                    .entry(AlgoId::new(k.as_str()))
                    .or_insert(*v);
                *e = (*e).max(*v);
            }
            for (k, v) in &snapshot.cumulative_pnl {
                let e = self
                    .cumulative_pnl
                    .entry(AlgoId::new(k.as_str()))
                    .or_insert(*v);
                *e = (*e).min(*v);
            }
            for (k, v) in &snapshot.refusal_counts {
                let e = self.refusal_counts.entry(k.clone()).or_insert(*v);
                *e = (*e).max(*v);
            }
            for (k, t) in &snapshot.algo_trackers {
                let cur = self.algo_trackers.get(k.as_str()).cloned();
                merge_tracker(cur.as_ref(), t, k, |k, t| {
                    self.algo_trackers.insert(AlgoId::new(k), t);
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

    /// Merge the snapshot's global state without relaxing the current one.
    ///
    /// Halt causes travel with the states. When both sides are halted the result
    /// is an operator halt if either is one (a missing cause counts as operator),
    /// and that halt's reason is kept. Under `HaltsOnly` a limit-breach halt is
    /// dropped: it counts as reduce-only when its flag is set, else as active.
    fn merge_global(&mut self, snapshot: &RiskSnapshot, scope: RestoreScope) {
        let snap_cause = snapshot
            .global_state
            .is_halted()
            .then(|| snapshot.global_halt_cause.unwrap_or(HaltCause::Operator));
        let (state, cause, flag) =
            if snap_cause.is_some_and(HaltCause::is_limit) && scope == RestoreScope::HaltsOnly {
                let state = if snapshot.reduce_only_before_halt {
                    GlobalState::ReduceOnly
                } else {
                    GlobalState::Active
                };
                (state, None, false)
            } else {
                (
                    snapshot.global_state.clone(),
                    snap_cause,
                    snapshot.reduce_only_before_halt,
                )
            };
        let snap_rank = global_rank(&state);
        let cur_rank = global_rank(&self.global_state);
        if snap_rank > cur_rank {
            let was_reduce_only = matches!(self.global_state, GlobalState::ReduceOnly);
            self.global_state = state;
            self.global_halt_cause = cause;
            match cause {
                Some(HaltCause::LimitBreach | HaltCause::DailyLoss) => {
                    self.reduce_only_before_halt = flag || was_reduce_only;
                }
                Some(HaltCause::Operator) => self.reduce_only_before_halt = false,
                None => {}
            }
        } else if snap_rank == 2 && cur_rank == 2 {
            let cur_cause = self.global_halt_cause.unwrap_or(HaltCause::Operator);
            match (cur_cause, cause.unwrap_or(HaltCause::Operator)) {
                (cur, snap) if cur.is_limit() && snap.is_limit() => {
                    // A daily-loss halt lets closing orders through, so it never replaces
                    // the stricter limit halt.
                    if !(cur == HaltCause::LimitBreach && snap == HaltCause::DailyLoss) {
                        self.global_state = state;
                        self.global_halt_cause = Some(snap);
                    }
                    self.reduce_only_before_halt |= flag;
                }
                (HaltCause::Operator, snap) if snap.is_limit() => {
                    self.global_halt_cause = Some(HaltCause::Operator);
                }
                _ => {
                    self.global_state = state;
                    self.global_halt_cause = Some(HaltCause::Operator);
                    self.reduce_only_before_halt = false;
                }
            }
        }
    }

    /// Operational status view.
    pub fn status(&self) -> RiskStatus {
        let mut halted: BTreeSet<String> = self
            .algo_states
            .iter()
            .filter(|(_, s)| s.is_halted())
            .map(|(k, _)| k.as_str().to_string())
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
