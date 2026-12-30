//! Gap 0022 items 1-2: margin and liquidity pre-trade context.

mod support;

use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use tantra_core::{
    Exchange, InstrumentId, MarginBreakdown, Money, OrderRequest, OrderSide, OrderType, Quantity,
};
use tantra_risk::{
    LiquidityCheckContext, MarginCheckContext, OrderRateLimit, OtrConfig, PreTradeContext,
    ReferenceField, RiskEngine, RiskLimits, RiskRefusal, RiskStrictness,
};

const ALGO: &str = "algo-1";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inr(s: &str) -> Money {
    Money::inr(s.parse::<Decimal>().unwrap())
}

fn engine(limits: RiskLimits) -> RiskEngine {
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, ALGO);
    e
}

fn order(qty: u64) -> OrderRequest {
    OrderRequest::with_id(
        uuid::Uuid::from_u128(1),
        InstrumentId::try_new(Exchange::Nse, "INFY").unwrap(),
        OrderSide::Buy,
        OrderType::Market,
        Quantity::from_u64(qty),
        ALGO,
    )
}

fn margin(required: &str, cash: &str, collateral: &str, ratio: &str) -> PreTradeContext {
    let z = Money::zero_inr();
    PreTradeContext {
        margin: Some(MarginCheckContext {
            required: MarginBreakdown {
                initial: z,
                span: z,
                exposure: z,
                option_premium: z,
                hedge_benefit: z,
                final_required: inr(required),
            },
            available_cash: inr(cash),
            pledged_collateral: inr(collateral),
            min_cash_ratio: ratio.parse().unwrap(),
        }),
        liquidity: None,
    }
}

fn liquidity(adv: Option<u64>) -> PreTradeContext {
    PreTradeContext {
        margin: None,
        liquidity: Some(LiquidityCheckContext {
            adv20_qty: adv.map(Quantity::from_u64),
        }),
    }
}

#[test]
fn sufficient_margin_passes_and_shortfall_refused() {
    let mut e = engine(RiskLimits::default());
    assert!(
        e.check_order_with_context(&order(1), &margin("100", "60", "50", "0.5"), now())
            .is_ok()
    );
    let r = e
        .check_order_with_context(&order(1), &margin("100", "40", "50", "0.4"), now())
        .unwrap_err();
    assert!(matches!(r, RiskRefusal::InsufficientMargin { .. }), "{r}");
    assert_eq!(r.rule(), "insufficient_margin");
}

#[test]
fn sebi_50_50_boundary() {
    let mut e = engine(RiskLimits::default());
    assert!(
        e.check_order_with_context(&order(1), &margin("100", "50", "50", "0.5"), now())
            .is_ok()
    );
    let r = e
        .check_order_with_context(&order(1), &margin("100", "49.99", "60", "0.5"), now())
        .unwrap_err();
    assert!(
        matches!(r, RiskRefusal::CashCollateralRatioBreached { .. }),
        "{r}"
    );
}

#[test]
fn invalid_cash_ratio_is_invalid_order() {
    let mut e = engine(RiskLimits::default());
    let r = e
        .check_order_with_context(&order(1), &margin("100", "100", "0", "1.5"), now())
        .unwrap_err();
    assert!(matches!(r, RiskRefusal::InvalidOrder { .. }), "{r}");
}

#[test]
fn adv_cap_pass_fail() {
    let limits = RiskLimits {
        max_adv_participation: Some("0.1".parse().unwrap()),
        ..Default::default()
    };
    let mut e = engine(limits);
    assert!(
        e.check_order_with_context(&order(100), &liquidity(Some(1000)), now())
            .is_ok()
    );
    let r = e
        .check_order_with_context(&order(101), &liquidity(Some(1000)), now())
        .unwrap_err();
    assert!(
        matches!(r, RiskRefusal::AdvParticipationExceeded { .. }),
        "{r}"
    );
}

#[test]
fn missing_adv_strict_refuses_lenient_skips() {
    let mut limits = RiskLimits {
        max_adv_participation: Some("0.1".parse().unwrap()),
        ..Default::default()
    };
    let mut e = engine(limits.clone());
    let r = e
        .check_order_with_context(&order(100), &liquidity(None), now())
        .unwrap_err();
    assert!(matches!(
        r,
        RiskRefusal::MissingReferenceData {
            field: ReferenceField::Adv20,
            ..
        }
    ));
    limits.strictness = RiskStrictness::Permissive;
    let mut e = engine(limits);
    assert!(
        e.check_order_with_context(&order(100), &liquidity(None), now())
            .is_ok()
    );
}

#[test]
fn adv_participation_validated() {
    let mut l = RiskLimits {
        max_adv_participation: Some(Decimal::ZERO),
        ..Default::default()
    };
    assert!(!l.is_valid());
    l.max_adv_participation = Some(Decimal::new(11, 1));
    assert!(!l.is_valid());
    l.max_adv_participation = Some(Decimal::ONE);
    assert!(l.is_valid());
}

#[test]
fn context_refusal_does_not_count_otr_or_rate() {
    let limits = RiskLimits {
        order_rate_limit: Some(OrderRateLimit {
            max_orders: 1,
            window_ms: 60_000,
        }),
        ..Default::default()
    };
    let mut e = engine(limits);
    let before = e.otr_for_algo(ALGO, now());
    assert!(
        e.check_order_with_context(&order(1), &margin("100", "10", "10", "0.5"), now())
            .is_err()
    );
    assert_eq!(e.otr_for_algo(ALGO, now()), before);
    assert_eq!(e.order_history_len(), 0);
    // The rate window is still free for the next good order.
    assert!(
        e.check_order_with_context(&order(1), &PreTradeContext::default(), now())
            .is_ok()
    );
    assert_eq!(e.order_history_len(), 1);
}
