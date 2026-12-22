//! Shared, in-process handle to one [`RiskEngine`] (ADR 0008).
//!
//! One `SharedRiskEngine` exists per composition root; every order path clones
//! the handle so a halt applied anywhere is observed everywhere. Simulation and
//! backtests own separate `RiskEngine`s and never share this handle.
//!
//! The closure-based API guarantees the lock is never held across `.await`.
//! The lock is not re-entrant: do not call `with`/`read`/`status`/`snapshot` on a
//! handle from inside a closure running on the same engine.
//!
//! A poisoned lock (a closure panicked mid-update) fails closed: the engine is
//! globally halted before any further use, since its state may be half-applied.

use crate::engine::RiskEngine;
use crate::snapshot::{RiskSnapshot, RiskStatus};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

/// Reason recorded on the global halt applied after lock poisoning.
pub const POISONED_HALT_REASON: &str =
    "risk engine lock poisoned: a check panicked mid-update; operator review required";

/// Cloneable shared handle to a single [`RiskEngine`].
#[derive(Clone)]
pub struct SharedRiskEngine(Arc<Mutex<RiskEngine>>);

impl SharedRiskEngine {
    /// Wrap an engine in a shared handle.
    pub fn new(engine: RiskEngine) -> Self {
        Self(Arc::new(Mutex::new(engine)))
    }

    /// Lock the engine; on poisoning, halt it globally and clear the poison.
    fn lock(&self) -> MutexGuard<'_, RiskEngine> {
        match self.0.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                // No clock in this crate: the epoch marks a synthetic halt, as in
                // `RiskEngine::unconfigured`.
                guard.halt_global(POISONED_HALT_REASON, DateTime::<Utc>::UNIX_EPOCH);
                self.0.clear_poison();
                guard
            }
        }
    }

    /// Run `f` with exclusive access to the engine.
    pub fn with<R>(&self, f: impl FnOnce(&mut RiskEngine) -> R) -> R {
        let mut guard = self.lock();
        f(&mut guard)
    }

    /// Run `f` with read access to the engine.
    pub fn read<R>(&self, f: impl FnOnce(&RiskEngine) -> R) -> R {
        let guard = self.lock();
        f(&guard)
    }

    /// Snapshot the engine state at `taken_at`.
    pub fn snapshot(&self, taken_at: DateTime<Utc>) -> RiskSnapshot {
        self.read(|e| e.snapshot(taken_at))
    }

    /// Current operational status.
    pub fn status(&self) -> RiskStatus {
        self.read(|e| e.status())
    }

    /// IST trading day for `now` (see [`RiskEngine::trading_day`]).
    pub fn trading_day(now: DateTime<Utc>) -> NaiveDate {
        RiskEngine::trading_day(now)
    }

    /// The trading day the engine last rolled to, if any.
    pub fn session_day(&self) -> Option<NaiveDate> {
        self.read(|e| e.session_day())
    }

    /// Roll day-scoped state to `day`; idempotent (see [`RiskEngine::roll_session`]).
    /// Returns false when already on `day` or a later one.
    pub fn roll_session(&self, day: NaiveDate) -> bool {
        self.with(|e| e.roll_session(day))
    }

    /// Roll to the trading day of `now` by itself (see [`RiskEngine::roll_to`]).
    pub fn roll_to(&self, now: DateTime<Utc>) -> bool {
        self.with(|e| e.roll_to(now))
    }

    /// Raise stored daily losses at boot (see [`RiskEngine::restore_daily_loss`]).
    pub fn restore_daily_loss(&self, losses: &BTreeMap<String, Decimal>, now: DateTime<Utc>) {
        self.with(|e| e.restore_daily_loss(losses, now))
    }

    /// True when both handles point at the same engine.
    pub fn same_engine(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for SharedRiskEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `try_lock` so formatting the handle inside a `with` closure cannot deadlock.
        let mut d = f.debug_struct("SharedRiskEngine");
        match self.0.try_lock() {
            Ok(guard) => d.field("status", &guard.status()),
            Err(TryLockError::Poisoned(_)) => d.field("status", &"<poisoned>"),
            Err(TryLockError::WouldBlock) => d.field("status", &"<locked>"),
        };
        d.finish()
    }
}
