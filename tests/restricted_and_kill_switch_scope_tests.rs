//! Gap 0022 items 1-2: restricted scrips and scoped kill switches.

mod support;

use chrono::{DateTime, TimeZone, Utc};
use tantra_core::{
    AccountId, AlgoId, Exchange, InstrumentId, ModifyRequest, OrderRequest, OrderSide, OrderType,
    Price, Quantity, VenueOrderId,
};
use tantra_risk::{
    KillSwitchScope, OtrConfig, RestingOrderSnapshot, RestoreScope, RiskEngine, RiskLimits,
    RiskRefusal, RiskSnapshot, StateScope,
};

const ALGO: &str = "algo-1";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inst(sym: &str) -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, sym).unwrap()
}

fn engine() -> RiskEngine {
    let mut e = RiskEngine::new(RiskLimits::default(), OtrConfig::default());
    support::register(&mut e, ALGO);
    e
}

fn order(sym: &str, client: Option<&str>) -> OrderRequest {
    let mut o = OrderRequest::with_id(
        uuid::Uuid::from_u128(1),
        inst(sym),
        OrderSide::Buy,
        OrderType::Market,
        Quantity::from_u64(1),
        ALGO,
    );
    o.client_id = client.map(str::to_string);
    o
}

#[test]
fn restricted_refused_on_place_fast_modify_but_reducing_allowed() {
    let mut e = engine();
    let r = inst("YESBANK");
    let change = e.set_restricted_scrips_by(&support::op(), [r.clone()], now());
    assert_eq!(change.scope, StateScope::Config("restricted_scrips".into()));

    let err = e.check_order(&order("YESBANK", None), now()).unwrap_err();
    assert!(matches!(err, RiskRefusal::RestrictedScrip { .. }));
    assert_eq!(err.rule(), "restricted_scrip");
    let err = e
        .check_order_fast(ALGO, &r, OrderSide::Buy, Quantity::from_u64(1), None, now())
        .unwrap_err();
    assert!(matches!(err, RiskRefusal::RestrictedScrip { .. }));

    let resting = RestingOrderSnapshot {
        instrument: r.clone(),
        side: OrderSide::Buy,
        open_qty: Quantity::from_u64(1),
        order_type: OrderType::Limit(Price::from_rupees("10.00").unwrap()),
        algo_id: AlgoId::new(ALGO),
    };
    let mut req = ModifyRequest::new(r.clone(), AlgoId::new(ALGO));
    req.order_id = Some(VenueOrderId("V1".to_string()));
    req.new_price = Some(Price::from_rupees("11.00").unwrap());
    let err = e.check_modify(&resting, &req, now()).unwrap_err();
    assert!(matches!(err, RiskRefusal::RestrictedScrip { .. }));

    assert!(
        e.check_order_reducing(&order("YESBANK", None), now())
            .is_ok()
    );
    assert!(e.check_order(&order("INFY", None), now()).is_ok());
}

#[test]
fn account_halt_blocks_only_that_account() {
    let mut e = engine();
    let acc = AccountId::new("ACC1");
    e.engage_kill_switch_by(
        &support::op(),
        KillSwitchScope::Account(acc.clone()),
        "fraud".into(),
        now(),
    );
    let err = e
        .check_order(&order("INFY", Some("ACC1")), now())
        .unwrap_err();
    assert!(matches!(err, RiskRefusal::AccountHalted { .. }));
    assert_eq!(err.rule(), "account_halted");
    assert!(e.check_order(&order("INFY", Some("ACC2")), now()).is_ok());
    assert!(e.check_order(&order("INFY", None), now()).is_ok());

    let c = e
        .release_kill_switch_by(&support::op(), KillSwitchScope::Account(acc), now())
        .unwrap();
    assert_eq!(c.scope, StateScope::Account("ACC1".into()));
    assert!(e.check_order(&order("INFY", Some("ACC1")), now()).is_ok());
}

#[test]
fn mcp_gate_engage_release() {
    let mut e = engine();
    assert!(e.check_mcp_gate().is_ok());
    let c = e.engage_kill_switch_by(&support::op(), KillSwitchScope::Mcp, "rogue".into(), now());
    assert_eq!(c.scope, StateScope::Mcp);
    assert!(matches!(
        e.check_mcp_gate(),
        Err(RiskRefusal::McpHalted { .. })
    ));
    // Orders themselves are unaffected: the engine cannot see order origin.
    assert!(e.check_order(&order("INFY", None), now()).is_ok());
    e.release_kill_switch_by(&support::op(), KillSwitchScope::Mcp, now())
        .unwrap();
    assert!(e.check_mcp_gate().is_ok());
}

#[test]
fn global_and_algo_scopes_delegate_and_global_wins() {
    let mut e = engine();
    e.engage_kill_switch_by(
        &support::op(),
        KillSwitchScope::Algo(AlgoId::new(ALGO)),
        "algo".into(),
        now(),
    );
    assert!(matches!(
        e.check_order(&order("INFY", None), now()),
        Err(RiskRefusal::AlgoHalted { .. })
    ));
    e.release_kill_switch_by(
        &support::op(),
        KillSwitchScope::Algo(AlgoId::new(ALGO)),
        now(),
    )
    .unwrap();
    assert!(e.check_order(&order("INFY", None), now()).is_ok());

    e.engage_kill_switch_by(
        &support::op(),
        KillSwitchScope::Account(AccountId::new("ACC1")),
        "acc".into(),
        now(),
    );
    e.set_restricted_scrips([inst("YESBANK")]);
    e.engage_kill_switch_by(&support::op(), KillSwitchScope::Global, "all".into(), now());
    assert!(matches!(
        e.check_order(&order("YESBANK", Some("ACC1")), now()),
        Err(RiskRefusal::GlobalHalted { .. })
    ));
    assert!(matches!(
        e.check_mcp_gate(),
        Err(RiskRefusal::GlobalHalted { .. })
    ));
    e.release_kill_switch_by(&support::op(), KillSwitchScope::Global, now())
        .unwrap();
    assert!(matches!(
        e.check_order(&order("YESBANK", Some("ACC1")), now()),
        Err(RiskRefusal::AccountHalted { .. })
    ));
}

#[test]
fn snapshot_round_trip_keeps_account_and_mcp_halts() {
    let mut e = engine();
    e.engage_kill_switch_by(
        &support::op(),
        KillSwitchScope::Account(AccountId::new("ACC1")),
        "acc".into(),
        now(),
    );
    e.engage_kill_switch_by(&support::op(), KillSwitchScope::Mcp, "mcp".into(), now());
    let json = serde_json::to_string(&e.snapshot(now())).unwrap();
    let snap: RiskSnapshot = serde_json::from_str(&json).unwrap();
    let mut fresh = engine();
    fresh
        .restore_restrictive(&snap, RestoreScope::Full)
        .unwrap();
    assert!(matches!(
        fresh.check_order(&order("INFY", Some("ACC1")), now()),
        Err(RiskRefusal::AccountHalted { .. })
    ));
    assert!(fresh.check_mcp_gate().is_err());
}

#[test]
fn old_snapshot_without_new_fields_restores() {
    let e = engine();
    let mut v: serde_json::Value = serde_json::to_value(e.snapshot(now())).unwrap();
    let obj = v.as_object_mut().unwrap();
    assert!(obj.remove("account_halts").is_some());
    assert!(obj.remove("mcp_halt").is_some());
    let snap: RiskSnapshot = serde_json::from_value(v).unwrap();
    let mut fresh = engine();
    fresh
        .restore_restrictive(&snap, RestoreScope::Full)
        .unwrap();
    assert!(fresh.check_mcp_gate().is_ok());
}
