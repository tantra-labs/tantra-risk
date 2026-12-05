//! Operator audit records, observer hook and gate/control trait split (gap 0011).
//!
//! Zero-I/O and clock-free: callers pass `now`; the observer is optional so the
//! hot path pays one `Option` branch when none is installed.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use tantra_core::{Decision, InstrumentId, OrderRequest, OrderSide, Price, Quantity};

use crate::error::RiskError;
use crate::refusal::RiskRefusal;

/// Non-empty identity of the human/service performing a privileged action.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct OperatorId(String);

impl OperatorId {
    /// Build an operator id; empty or whitespace-only ids are rejected.
    pub fn new(id: impl Into<String>) -> Result<Self, RiskError> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(RiskError::InvalidConfiguration(
                "operator id must not be empty".to_string(),
            ));
        }
        Ok(Self(id))
    }

    /// The id as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a [`StateChange`] applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StateScope {
    /// Platform-wide trading state.
    Global,
    /// Per-algo trading state.
    Algo(String),
    /// SEBI algo registry entry.
    Registry(String),
}

/// Audit record of one state transition (who, when, from, to, why).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StateChange {
    /// Time supplied by the caller.
    pub at: DateTime<Utc>,
    /// Acting operator; `None` for automatic transitions.
    pub operator: Option<OperatorId>,
    /// Affected scope.
    pub scope: StateScope,
    /// Previous state label.
    pub from: String,
    /// New state label.
    pub to: String,
    /// Reason / action label.
    pub reason: String,
}

/// Sink for audit events; every method defaults to a no-op.
pub trait RiskObserver: Send + Sync + std::fmt::Debug {
    /// Called after an audited (`*_by`) state transition.
    fn on_state_change(&self, _c: &StateChange) {}
    /// Called for a refusal (reserved; not yet wired, see gap 0011).
    fn on_refusal(&self, _rule: &'static str, _at: DateTime<Utc>) {}
}

/// Check-only handle for strategies: no resume/halt/registry methods.
pub trait RiskGate {
    /// See [`crate::RiskEngine::check_order`].
    fn check_order(&mut self, order: &OrderRequest, now: DateTime<Utc>) -> Result<(), RiskRefusal>;
    /// See [`crate::RiskEngine::check_order_fast`].
    fn check_order_fast(
        &mut self,
        algo_id: &str,
        instrument: &InstrumentId,
        side: OrderSide,
        quantity: Quantity,
        limit_price: Option<Price>,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal>;
    /// See [`crate::RiskEngine::check_decision`].
    fn check_decision(
        &mut self,
        decision: &Decision,
        now: DateTime<Utc>,
    ) -> Result<(), RiskRefusal>;
}

/// Privileged, audited control surface.
pub trait RiskControl: RiskGate {
    /// Audited global resume.
    fn resume_global_by(&mut self, operator: &OperatorId, now: DateTime<Utc>) -> StateChange;
    /// Audited per-algo resume.
    fn resume_algo_by(
        &mut self,
        operator: &OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> StateChange;
    /// Audited resume of limit-breach halts only.
    fn resume_limit_halts_by(
        &mut self,
        operator: &OperatorId,
        now: DateTime<Utc>,
    ) -> Vec<StateChange>;
    /// Audited registry registration.
    fn register_algo_by(
        &mut self,
        operator: &OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> StateChange;
    /// Audited registry suspension.
    fn suspend_algo_by(
        &mut self,
        operator: &OperatorId,
        algo_id: &str,
        reason: &str,
        now: DateTime<Utc>,
    ) -> StateChange;
    /// Audited registry reactivation.
    fn reactivate_algo_by(
        &mut self,
        operator: &OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> StateChange;
    /// Audited registry removal.
    fn unregister_algo_by(
        &mut self,
        operator: &OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> StateChange;
}

/// Shared observer handle type.
pub type SharedObserver = Arc<dyn RiskObserver>;
