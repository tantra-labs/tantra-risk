#![allow(dead_code)]
use chrono::Utc;
use tantra_risk::{OperatorId, RiskEngine};

pub fn op() -> OperatorId {
    OperatorId::service("test")
}

pub fn register(e: &mut RiskEngine, algo_id: &str) {
    let _ = e.register_algo_by(&op(), &tantra_core::AlgoId::new(algo_id), Utc::now());
}

/// Seeds engine state that has no public operation: snapshot, edit, restore (Full).
pub fn seed(
    e: &mut RiskEngine,
    at: chrono::DateTime<Utc>,
    f: impl FnOnce(&mut tantra_risk::RiskSnapshot),
) {
    let mut s = e.snapshot(at);
    f(&mut s);
    e.restore_restrictive(&s, tantra_risk::RestoreScope::Full)
        .unwrap();
}
