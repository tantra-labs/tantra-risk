//! Gap 0022 item 3: per-account daily loss and order-rate partitioning.

mod support;

use chrono::{DateTime, Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::{
    AccountId, Exchange, InstrumentId, OrderRequest, OrderSide, OrderType, Quantity,
};
use tantra_risk::{
    OrderRateLimit, OtrConfig, RestoreScope, RiskEngine, RiskLimits, RiskRefusal, RiskSnapshot,
};

const ALGO: &str = "algo-1";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn order(client: Option<&str>) -> OrderRequest {
    let mut o = OrderRequest::with_id(
        uuid::Uuid::from_u128(1),
        InstrumentId::try_new(Exchange::Nse, "INFY").unwrap(),
        OrderSide::Buy,
        OrderType::Market,
        Quantity::from_u64(1),
        ALGO,
    );
    o.client_id = client.map(str::to_string);
    o
}

fn engine(limits: RiskLimits) -> RiskEngine {
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, ALGO);
    e
}

fn loss_limits() -> RiskLimits {
    RiskLimits {
        max_daily_loss_per_account: Some(Decimal::from(100)),
        ..RiskLimits::default()
    }
}

fn acc(s: &str) -> AccountId {
    AccountId::new(s)
}

#[test]
fn account_loss_cap_isolates_accounts() {
    let mut e = engine(loss_limits());
    e.record_account_pnl(&acc("A"), ALGO, Decimal::from(-150), now());
    assert_eq!(e.daily_loss_for_account(&acc("A")), Decimal::from(150));
    assert_eq!(e.daily_loss_for_account(&acc("B")), Decimal::ZERO);

    let err = e.check_order(&order(Some("A")), now()).unwrap_err();
    assert!(matches!(err, RiskRefusal::AccountDailyLossExceeded { .. }));
    assert_eq!(err.rule(), "account_daily_loss");
    assert!(err.to_string().contains("'A'"));
    assert!(e.check_order(&order(Some("B")), now()).is_ok());
    assert!(e.check_order(&order(None), now()).is_ok());
    assert!(e.check_order_reducing(&order(Some("A")), now()).is_ok());
}

#[test]
fn profits_do_not_count_and_day_roll_clears() {
    let mut e = engine(loss_limits());
    e.record_account_pnl(&acc("A"), ALGO, Decimal::from(500), now());
    assert_eq!(e.daily_loss_for_account(&acc("A")), Decimal::ZERO);
    e.record_account_pnl(&acc("A"), ALGO, Decimal::from(-150), now());
    assert!(e.check_order(&order(Some("A")), now()).is_err());
    let next = now() + Duration::days(1);
    assert!(e.check_order(&order(Some("A")), next).is_ok());
    assert_eq!(e.daily_loss_for_account(&acc("A")), Decimal::ZERO);
}

#[test]
fn global_daily_loss_still_blocks_everyone() {
    let mut e = engine(RiskLimits {
        max_daily_loss: Some(Decimal::from(100)),
        ..loss_limits()
    });
    e.record_account_pnl(&acc("A"), ALGO, Decimal::from(-150), now());
    let err = e.check_order(&order(Some("B")), now()).unwrap_err();
    assert!(matches!(err, RiskRefusal::DailyLossExceeded { .. }));
    // The first breach tripped the global halt; it blocks unscoped orders too.
    let err = e.check_order(&order(None), now()).unwrap_err();
    assert!(matches!(err, RiskRefusal::GlobalHalted { .. }));
}

#[test]
fn account_rate_isolates_and_refusals_do_not_consume() {
    let mut e = engine(RiskLimits {
        order_rate_limit_per_account: Some(OrderRateLimit {
            max_orders: 2,
            window_ms: 1000,
        }),
        ..RiskLimits::default()
    });
    assert!(e.check_order(&order(Some("A")), now()).is_ok());
    assert!(e.check_order(&order(Some("A")), now()).is_ok());
    let err = e.check_order(&order(Some("A")), now()).unwrap_err();
    assert!(matches!(
        err,
        RiskRefusal::AccountOrderRateExceeded { limit: 2, .. }
    ));
    assert_eq!(err.rule(), "account_order_rate");
    // Refused attempts did not extend A's window: it frees after the window.
    let later = now() + Duration::milliseconds(1001);
    assert!(e.check_order(&order(Some("A")), later).is_ok());
    // B and unscoped orders are unaffected.
    assert!(e.check_order(&order(Some("B")), now()).is_ok());
    for _ in 0..5 {
        assert!(e.check_order(&order(None), now()).is_ok());
    }
}

#[test]
fn snapshot_round_trip_keeps_account_loss_and_old_json_restores() {
    let mut e = engine(loss_limits());
    e.record_account_pnl(&acc("A"), ALGO, Decimal::from(-150), now());
    let snap = e.snapshot(now());
    let json = serde_json::to_string(&snap).unwrap();
    let back: RiskSnapshot = serde_json::from_str(&json).unwrap();
    let mut e2 = engine(loss_limits());
    e2.restore_restrictive(&back, RestoreScope::Full).unwrap();
    assert_eq!(e2.daily_loss_for_account(&acc("A")), Decimal::from(150));
    assert!(e2.check_order(&order(Some("A")), now()).is_err());

    let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
    v.as_object_mut().unwrap().remove("daily_loss_by_account");
    let old: RiskSnapshot = serde_json::from_value(v).unwrap();
    let mut e3 = engine(loss_limits());
    e3.restore_restrictive(&old, RestoreScope::Full).unwrap();
    assert_eq!(e3.daily_loss_for_account(&acc("A")), Decimal::ZERO);
}

#[test]
fn restore_account_daily_loss_max_merges() {
    let mut e = engine(loss_limits());
    e.record_account_pnl(&acc("A"), ALGO, Decimal::from(-150), now());
    let m = [
        ("A".to_string(), Decimal::from(10)),
        ("B".to_string(), Decimal::from(7)),
    ]
    .into();
    e.restore_account_daily_loss(&m, now());
    assert_eq!(e.daily_loss_for_account(&acc("A")), Decimal::from(150));
    assert_eq!(e.daily_loss_for_account(&acc("B")), Decimal::from(7));
}

#[test]
fn limits_validation_rejects_non_positive() {
    let bad = RiskLimits {
        max_daily_loss_per_account: Some(Decimal::ZERO),
        ..RiskLimits::default()
    };
    assert!(!bad.is_valid());
    let bad = RiskLimits {
        order_rate_limit_per_account: Some(OrderRateLimit {
            max_orders: 0,
            window_ms: 10,
        }),
        ..RiskLimits::default()
    };
    assert!(!bad.is_valid());
}

#[test]
fn untracked_account_at_cap_fails_closed_when_loss_cap_set() {
    let mut e = engine(RiskLimits {
        max_tracked_algos: Some(1),
        ..loss_limits()
    });
    e.record_account_pnl(&acc("A"), ALGO, Decimal::from(-10), now());
    // Tracked account still passes; an untracked one is refused; reducing is exempt.
    assert!(e.check_order(&order(Some("A")), now()).is_ok());
    let err = e.check_order(&order(Some("B")), now()).unwrap_err();
    assert!(matches!(err, RiskRefusal::CapacityExceeded { .. }));
    assert!(e.check_order_reducing(&order(Some("B")), now()).is_ok());
    assert!(e.check_order(&order(None), now()).is_ok());
    // Loss cap unset: unchanged behaviour.
    let mut e2 = engine(RiskLimits {
        max_tracked_algos: Some(1),
        ..RiskLimits::default()
    });
    e2.record_account_pnl(&acc("A"), ALGO, Decimal::from(-10), now());
    assert!(e2.check_order(&order(Some("B")), now()).is_ok());
}
