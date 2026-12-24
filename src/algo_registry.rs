//! SEBI Algo ID Registry for pre-trade risk validation.
//!
//! Under SEBI's Retail Algo Circular (effective August 1, 2025), every
//! algorithmic order must carry a registered `algo_id` that identifies the
//! strategy to the broker and exchange. This registry tracks registered algo
//! IDs and their active/halted status, and is consulted synchronously during
//! pre-trade risk evaluation.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tantra_core::AlgoId;

/// Why an algo ID failed the registry check.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AlgoRegistryError {
    /// The algo ID is unknown to the registry or explicitly not registered.
    #[error("algo_id '{0}' is not registered with the broker")]
    NotRegistered(String),
    /// The algo ID is registered but currently suspended.
    #[error("algo_id '{algo_id}' is suspended: {reason}")]
    Suspended {
        /// Suspended algo ID
        algo_id: String,
        /// Suspension reason
        reason: String,
    },
}

/// Registration status of an algorithm ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AlgoRegistrationStatus {
    /// Algo ID is registered and active; orders may be placed.
    Active,
    /// Algo ID is registered but suspended; orders are rejected.
    Suspended {
        /// Reason for suspension
        reason: String,
    },
    /// Algo ID is not registered at all; any order is rejected.
    NotRegistered,
}

/// SEBI Algo ID Registry.
///
/// Tracks which algo IDs are registered with the broker/exchange and their
/// operational status. Consulted synchronously during pre-trade risk checks.
#[derive(Debug, Clone, Default)]
pub struct AlgoIdRegistry {
    /// Map of algo ID to registration status.
    registry: HashMap<AlgoId, AlgoRegistrationStatus>,
}

impl AlgoIdRegistry {
    /// Create a new empty registry.
    pub fn new() -> Self {
        Self {
            registry: HashMap::new(),
        }
    }

    /// Register a new algo ID as active.
    pub fn register(&mut self, algo_id: AlgoId) {
        self.registry
            .insert(algo_id, AlgoRegistrationStatus::Active);
    }

    /// Suspend a registered algo ID.
    pub fn suspend(&mut self, algo_id: &str, reason: impl Into<String>) {
        self.registry.insert(
            AlgoId::new(algo_id),
            AlgoRegistrationStatus::Suspended {
                reason: reason.into(),
            },
        );
    }

    /// Reactivate a suspended algo ID.
    pub fn reactivate(&mut self, algo_id: &str) {
        self.registry
            .insert(AlgoId::new(algo_id), AlgoRegistrationStatus::Active);
    }

    /// Remove an algo ID from the registry.
    pub fn unregister(&mut self, algo_id: &str) {
        self.registry.remove(algo_id);
    }

    /// Check whether an algo ID is registered and active.
    ///
    /// Returns `Ok(())` if the algo is registered and active, or a typed
    /// [`AlgoRegistryError`] if not.
    pub fn is_registered_and_active(&self, algo_id: &str) -> Result<(), AlgoRegistryError> {
        match self.registry.get(algo_id) {
            Some(AlgoRegistrationStatus::Active) => Ok(()),
            Some(AlgoRegistrationStatus::Suspended { reason }) => {
                Err(AlgoRegistryError::Suspended {
                    algo_id: algo_id.to_string(),
                    reason: reason.clone(),
                })
            }
            Some(AlgoRegistrationStatus::NotRegistered) | None => {
                Err(AlgoRegistryError::NotRegistered(algo_id.to_string()))
            }
        }
    }

    /// Whether `algo_id` is known to the registry in any registered state
    /// (active or suspended). Constant-time, allocation-free.
    pub fn is_known(&self, algo_id: &str) -> bool {
        matches!(
            self.registry.get(algo_id),
            Some(AlgoRegistrationStatus::Active | AlgoRegistrationStatus::Suspended { .. })
        )
    }

    /// Returns the number of registered algo IDs.
    pub fn len(&self) -> usize {
        self.registry.len()
    }

    /// Returns true if the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.registry.is_empty()
    }

    /// Returns all registered algo IDs.
    pub fn registered_ids(&self) -> Vec<String> {
        self.registry
            .keys()
            .map(|k| k.as_str().to_string())
            .collect()
    }

    /// All entries, sorted by algo id (deterministic).
    pub fn entries(&self) -> Vec<(String, AlgoRegistrationStatus)> {
        let mut v: Vec<_> = self
            .registry
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// Status of an algo id (`NotRegistered` if absent).
    pub fn status(&self, algo_id: &str) -> AlgoRegistrationStatus {
        self.registry
            .get(algo_id)
            .cloned()
            .unwrap_or(AlgoRegistrationStatus::NotRegistered)
    }

    /// Set an algo id's status; `NotRegistered` removes the entry.
    pub fn set_status(&mut self, algo_id: impl Into<String>, status: AlgoRegistrationStatus) {
        let id = AlgoId::new(algo_id.into());
        if status == AlgoRegistrationStatus::NotRegistered {
            self.registry.remove(&id);
        } else {
            self.registry.insert(id, status);
        }
    }
}
