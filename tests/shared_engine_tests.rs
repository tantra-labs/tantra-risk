use chrono::{TimeZone, Utc};
use tantra_risk::{
    DEFAULT_MIN_ORDERS_BEFORE_ENFORCEMENT, OtrConfig, RiskEngine, RiskLimits, SharedRiskEngine,
};

fn mk() -> SharedRiskEngine {
    SharedRiskEngine::new(RiskEngine::new(RiskLimits::default(), OtrConfig::default()))
}

#[test]
fn clones_share_state() {
    let a = mk();
    let b = a.clone();
    assert!(a.status().accepting_orders);
    a.with(|e| e.halt_global("kill", Utc.timestamp_opt(1_700_000_000, 0).unwrap()));
    assert!(!b.status().accepting_orders);
    assert!(a.same_engine(&b));
    assert!(!a.same_engine(&mk()));
    assert!(format!("{a:?}").contains("SharedRiskEngine"));
}

#[test]
fn send_sync() {
    fn assert_ss<T: Send + Sync>() {}
    assert_ss::<SharedRiskEngine>();
}

#[test]
fn otr_default_constant() {
    assert_eq!(
        OtrConfig::default().min_orders_before_enforcement,
        DEFAULT_MIN_ORDERS_BEFORE_ENFORCEMENT
    );
}

#[test]
fn poisoned_lock_fails_closed() {
    let a = mk();
    let b = a.clone();
    let panicked = std::thread::spawn(move || {
        b.with(|_| panic!("check panicked mid-update"));
    })
    .join();
    assert!(panicked.is_err());
    let status = a.status();
    assert!(!status.accepting_orders);
    assert!(matches!(
        status.global_state,
        tantra_risk::GlobalState::Halted { ref reason, .. } if reason == tantra_risk::POISONED_HALT_REASON
    ));
}

#[test]
fn debug_inside_closure_does_not_deadlock() {
    let a = mk();
    let rendered = a.with(|_| format!("{a:?}"));
    assert!(rendered.contains("<locked>"));
}
