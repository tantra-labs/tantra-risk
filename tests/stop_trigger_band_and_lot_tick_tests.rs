//! Gap 0021: stop triggers are band-checked, stops are not collar-refused, stop-limit
//! ordering is enforced, and lot/tick alignment applies when a `TradingSpec` is set.

mod support;

use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::{
    Exchange, InstrumentId, OrderRequest, OrderSide, OrderType, Price, PriceBand, Quantity,
};
use tantra_risk::{OtrConfig, RiskEngine, RiskLimits, RiskRefusal, TradingSpec};

const ALGO: &str = "algo-1";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inst() -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, "INFY").unwrap()
}

fn p(s: &str) -> Price {
    Price::from_rupees(s).unwrap()
}

fn engine() -> RiskEngine {
    let limits = RiskLimits {
        price_collar_bps: Some(100),
        ..Default::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, ALGO);
    e.set_price_band(
        inst(),
        PriceBand::try_new(p("90.00"), p("110.00"), p("100.00")).unwrap(),
    );
    e
}

fn order(side: OrderSide, t: OrderType, qty: u64) -> OrderRequest {
    OrderRequest::with_id(
        uuid::Uuid::from_u128(7),
        inst(),
        side,
        t,
        Quantity::from_u64(qty),
        ALGO,
    )
}

#[test]
fn stop_loss_trigger_outside_band_is_refused() {
    let mut e = engine();
    let o = order(OrderSide::Sell, OrderType::StopLoss(p("150.00")), 10);
    let res = e.check_order(&o, now());
    assert!(
        matches!(res, Err(RiskRefusal::PriceBandViolation { .. })),
        "{res:?}"
    );
}

#[test]
fn stop_loss_is_not_collar_refused_but_market_is() {
    let mut e = engine();
    let sl = order(OrderSide::Sell, OrderType::StopLoss(p("95.00")), 10);
    assert!(e.check_order(&sl, now()).is_ok());
    let mkt = order(OrderSide::Sell, OrderType::Market, 10);
    assert!(matches!(
        e.check_order(&mkt, now()),
        Err(RiskRefusal::PriceCollarViolation { .. })
    ));
}

#[test]
fn stop_limit_ordering_is_enforced() {
    let mut e = engine();
    let buy_bad = order(
        OrderSide::Buy,
        OrderType::StopLimit {
            trigger: p("100.00"),
            limit: p("99.00"),
        },
        10,
    );
    assert!(matches!(
        e.check_order(&buy_bad, now()),
        Err(RiskRefusal::InvalidOrder { .. })
    ));
    let sell_bad = order(
        OrderSide::Sell,
        OrderType::StopLimit {
            trigger: p("100.00"),
            limit: p("101.00"),
        },
        10,
    );
    assert!(matches!(
        e.check_order(&sell_bad, now()),
        Err(RiskRefusal::InvalidOrder { .. })
    ));
    let buy_ok = order(
        OrderSide::Buy,
        OrderType::StopLimit {
            trigger: p("100.00"),
            limit: p("101.00"),
        },
        10,
    );
    assert!(e.check_order(&buy_ok, now()).is_ok());
}

fn spec() -> TradingSpec {
    TradingSpec::try_new(Quantity::from_u64(50), Decimal::new(5, 2)).unwrap()
}

#[test]
fn trading_spec_rejects_non_positive_values() {
    assert!(TradingSpec::try_new(Quantity::ZERO, Decimal::new(5, 2)).is_err());
    assert!(TradingSpec::try_new(Quantity::from_u64(1), Decimal::ZERO).is_err());
}

#[test]
fn lot_and_tick_violations_refused_with_spec() {
    let mut e = engine();
    e.set_trading_spec(inst(), spec());
    let bad_lot = order(OrderSide::Buy, OrderType::Limit(p("100.05")), 75);
    assert!(matches!(
        e.check_order(&bad_lot, now()),
        Err(RiskRefusal::LotSizeViolation { .. })
    ));
    let bad_tick = order(OrderSide::Buy, OrderType::Limit(p("100.03")), 100);
    assert!(matches!(
        e.check_order(&bad_tick, now()),
        Err(RiskRefusal::TickSizeViolation { .. })
    ));
    let bad_trigger = order(OrderSide::Sell, OrderType::StopLoss(p("99.97")), 100);
    assert!(matches!(
        e.check_order(&bad_trigger, now()),
        Err(RiskRefusal::TickSizeViolation { .. })
    ));
    let ok = order(OrderSide::Buy, OrderType::Limit(p("100.05")), 100);
    assert!(e.check_order(&ok, now()).is_ok());
}

#[test]
fn lot_and_tick_not_applied_without_spec() {
    let mut e = engine();
    let o = order(OrderSide::Buy, OrderType::Limit(p("100.03")), 75);
    assert!(e.check_order(&o, now()).is_ok());
}
