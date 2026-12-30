//! Gap 0021: `check_modify` closes the price-only-modify notional bypass.

mod support;

use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::{
    AlgoId, Exchange, InstrumentId, ModifyRequest, OrderSide, OrderType, Price, Quantity,
    VenueOrderId,
};
use tantra_risk::{OtrConfig, RestingOrderSnapshot, RiskEngine, RiskLimits, RiskRefusal};

const ALGO: &str = "algo-1";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inst(sym: &str) -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, sym).unwrap()
}

fn p(s: &str) -> Price {
    Price::from_rupees(s).unwrap()
}

fn engine() -> RiskEngine {
    let limits = RiskLimits {
        max_notional_per_order: Some(Decimal::from(100_000)),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, ALGO);
    e
}

fn resting(i: &InstrumentId) -> RestingOrderSnapshot {
    RestingOrderSnapshot {
        instrument: i.clone(),
        side: OrderSide::Buy,
        open_qty: Quantity::from_u64(1000),
        order_type: OrderType::Limit(p("10.00")),
        algo_id: AlgoId::new(ALGO),
    }
}

fn req(i: &InstrumentId) -> ModifyRequest {
    let mut r = ModifyRequest::new(i.clone(), AlgoId::new(ALGO));
    r.order_id = Some(VenueOrderId("V1".to_string()));
    r
}

fn scrip_ops(e: &RiskEngine, i: &InstrumentId) -> u64 {
    let snap = e.snapshot(Utc::now());
    snap.scrip_trackers
        .iter()
        .find(|(k, _)| k == i)
        .map(|(_, t)| t.day_order_operations())
        .unwrap_or(0)
}

#[test]
fn price_only_modify_is_notional_checked_against_open_qty() {
    let i = inst("INFY");
    let mut e = engine();
    let mut r = req(&i);
    r.new_price = Some(p("5000.00"));
    let res = e.check_modify(&resting(&i), &r, now());
    assert!(
        matches!(res, Err(RiskRefusal::MaxNotionalExceeded { .. })),
        "{res:?}"
    );
}

#[test]
fn qty_only_modify_inside_limits_passes_and_outside_refuses() {
    let i = inst("INFY");
    let mut e = engine();
    let mut r = req(&i);
    r.new_qty = Some(Quantity::from_u64(5000));
    assert!(e.check_modify(&resting(&i), &r, now()).is_ok());
    r.new_qty = Some(Quantity::from_u64(20_000));
    let res = e.check_modify(&resting(&i), &r, now());
    assert!(matches!(res, Err(RiskRefusal::MaxNotionalExceeded { .. })));
}

#[test]
fn trigger_on_limit_order_is_invalid() {
    let i = inst("INFY");
    let mut e = engine();
    let mut r = req(&i);
    r.new_trigger_price = Some(p("9.00"));
    let res = e.check_modify(&resting(&i), &r, now());
    assert!(
        matches!(res, Err(RiskRefusal::InvalidOrder { .. })),
        "{res:?}"
    );
}

#[test]
fn modify_without_ids_is_invalid() {
    let i = inst("INFY");
    let mut e = engine();
    let mut r = ModifyRequest::new(i.clone(), AlgoId::new(ALGO));
    r.new_price = Some(p("11.00"));
    let res = e.check_modify(&resting(&i), &r, now());
    assert!(
        matches!(res, Err(RiskRefusal::InvalidOrder { .. })),
        "{res:?}"
    );
}

#[test]
fn instrument_mismatch_is_refused() {
    let i = inst("INFY");
    let other = inst("TCS");
    let mut e = engine();
    let mut r = req(&other);
    r.new_price = Some(p("11.00"));
    let res = e.check_modify(&resting(&i), &r, now());
    assert!(
        matches!(res, Err(RiskRefusal::InvalidOrder { .. })),
        "{res:?}"
    );
}

#[test]
fn foreign_algo_cannot_modify_resting_order() {
    let i = inst("INFY");
    let mut e = engine();
    let mut r = req(&i);
    r.algo_id = AlgoId::new("algo-2");
    r.new_price = Some(p("11.00"));
    let res = e.check_modify(&resting(&i), &r, now());
    assert!(
        matches!(res, Err(RiskRefusal::InvalidOrder { .. })),
        "{res:?}"
    );
}

#[test]
fn otr_is_counted_only_on_approval() {
    let i = inst("INFY");
    let mut e = engine();
    let mut bad = req(&i);
    bad.new_price = Some(p("5000.00"));
    assert!(e.check_modify(&resting(&i), &bad, now()).is_err());
    assert_eq!(scrip_ops(&e, &i), 0);
    let mut ok = req(&i);
    ok.new_price = Some(p("11.00"));
    assert!(e.check_modify(&resting(&i), &ok, now()).is_ok());
    assert_eq!(scrip_ops(&e, &i), 1);
}
