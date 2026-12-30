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

    /// Fixed system marker for automatic transitions (never empty).
    pub(crate) fn system(marker: &'static str) -> Self {
        Self(marker.to_string())
    }

    /// Identity for composition roots, background services and tests
    /// (`service:{name}`, never empty).
    pub fn service(name: &'static str) -> Self {
        Self(format!("service:{name}"))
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
    /// Per-scrip halt (instrument display form).
    Scrip(String),
    /// Runtime configuration change (`limits`, `freeze_limit:<instrument>`, `otr_config`).
    Config(String),
    /// Per-account kill switch (account id).
    Account(String),
    /// MCP tool-surface kill switch.
    Mcp,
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

/// Structured record of one refusal, handed to [`RiskObserver::on_refusal`].
///
/// `now` is the caller-supplied time. Every engine path fills it; the field
/// stays an `Option` only for serde compatibility with older records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefusalRecord {
    /// Algo the check ran for, when known.
    pub algo_id: Option<String>,
    /// Instrument the check ran for (display form), when known.
    pub instrument: Option<String>,
    /// Rule name, see [`RiskRefusal::rule`].
    pub rule: &'static str,
    /// Caller-supplied evaluation time, when the API carries one.
    pub now: Option<DateTime<Utc>>,
}

/// Why an audited resume was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResumeError {
    /// Limit-breach halts clear only through `resume_limit_halts_by`.
    #[error("limit-breach halt on {scope:?} requires the privileged resume_limit_halts_by")]
    LimitBreachRequiresPrivilegedResume {
        /// Scope whose halt was refused.
        scope: StateScope,
    },
}

/// Sink for audit events; every method defaults to a no-op.
pub trait RiskObserver: Send + Sync + std::fmt::Debug {
    /// Called after an audited (`*_by`) state transition and for every halt.
    fn on_state_change(&self, _c: &StateChange) {}
    /// Called for every refusal recorded by the engine.
    fn on_refusal(&self, _r: &RefusalRecord) {}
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
    /// See [`crate::RiskEngine::check_modify`].
    fn check_modify(
        &mut self,
        resting: &crate::modify::RestingOrderSnapshot,
        req: &tantra_core::ModifyRequest,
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
    fn resume_global_by(
        &mut self,
        operator: &OperatorId,
        now: DateTime<Utc>,
    ) -> Result<StateChange, ResumeError>;
    /// Audited per-algo resume.
    fn resume_algo_by(
        &mut self,
        operator: &OperatorId,
        algo_id: &str,
        now: DateTime<Utc>,
    ) -> Result<StateChange, ResumeError>;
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
        algo_id: &tantra_core::AlgoId,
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
    /// Audited kill-switch engage for a scope.
    fn engage_kill_switch_by(
        &mut self,
        operator: &OperatorId,
        scope: crate::context::KillSwitchScope,
        reason: String,
        now: DateTime<Utc>,
    ) -> StateChange;
    /// Audited kill-switch release for a scope.
    fn release_kill_switch_by(
        &mut self,
        operator: &OperatorId,
        scope: crate::context::KillSwitchScope,
        now: DateTime<Utc>,
    ) -> Result<StateChange, ResumeError>;
}

/// Shared observer handle type.
pub type SharedObserver = Arc<dyn RiskObserver>;
