//! Gap 0014 — OTR / rate accounting happens only on approval; scrip OTR breaches
//! halt only the scrip; `suggest_freeze_slices` rounds up for fractional quantities.

mod support;

use chrono::{DateTime, TimeZone, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use std::str::FromStr;
use tantra_core::{Exchange, InstrumentId, OrderSide, Price, PriceBand, Quantity};
use tantra_risk::{AlgoState, OrderRateLimit, OtrConfig, RiskEngine, RiskLimits, RiskRefusal};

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

fn frac_qty(s: &str) -> Quantity {
    Quantity::try_new(Decimal::from_str(s).unwrap()).unwrap()
}

#[allow(clippy::result_large_err)]
fn fast(
    e: &mut RiskEngine,
    algo: &str,
    i: &InstrumentId,
    qty: u64,
    price: Option<Price>,
) -> Result<(), RiskRefusal> {
    e.check_order_fast(
        algo,
        i,
        OrderSide::Sell,
        Quantity::from_u64(qty),
        price,
        now(),
    )
}

#[test]
fn repeated_freeze_refusals_do_not_halt_algo_or_inflate_otr() {
    let nifty = inst("NIFTY");
    let mut limits = RiskLimits::default();
    limits
        .freeze_limits
        .insert(nifty.clone(), Quantity::from_u64(1800));
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, ALGO);

    for _ in 0..200 {
        let r = fast(&mut e, ALGO, &nifty, 2000, None);
        assert!(matches!(r, Err(RiskRefusal::FreezeLimitExceeded { .. })));
    }
    assert!(!matches!(
        e.algo_state(ALGO),
        Some(AlgoState::Halted { .. })
    ));
    assert!(fast(&mut e, ALGO, &nifty, 10, None).is_ok());
    let snap = e.snapshot(Utc::now());
    assert_eq!(snap.algo_trackers[ALGO].day_order_operations(), 1);
    let scrip = snap
        .scrip_trackers
        .iter()
        .find(|(i, _)| *i == nifty)
        .map(|(_, t)| t)
        .unwrap();
    assert_eq!(scrip.day_order_operations(), 1);
}

#[test]
fn scrip_otr_breach_refuses_only_that_scrip() {
    let cfg = OtrConfig {
        max_otr: Decimal::from(3),
        min_orders_before_enforcement: 1,
        warning_threshold: Decimal::from(1000),
        ..OtrConfig::default()
    };
    let mut e = RiskEngine::new(RiskLimits::default(), cfg);
    support::register(&mut e, "x");
    support::register(&mut e, "y");
    let a = inst("AAA");
    let b = inst("BBB");

    // Algo y fills scrip A's window to the limit (ratio 3, not > 3).
    for _ in 0..3 {
        assert!(fast(&mut e, "y", &a, 1, None).is_ok());
    }
    // Algo x trips scrip A only (x's own OTR is 1).
    assert!(matches!(
        fast(&mut e, "x", &a, 1, None),
        Err(RiskRefusal::ScripOtrBreached { .. })
    ));
    assert!(!matches!(e.algo_state("x"), Some(AlgoState::Halted { .. })));
    // Algo x still trades other scrips, and scrip A stays refused.
    assert!(fast(&mut e, "x", &b, 1, None).is_ok());
    assert!(matches!(
        fast(&mut e, "x", &a, 1, None),
        Err(RiskRefusal::ScripOtrBreached { .. })
    ));
    // Session rollover clears the per-scrip halt.
    e.roll_session(chrono::NaiveDate::from_ymd_opt(2026, 1, 6).unwrap());
    assert!(fast(&mut e, "x", &a, 1, None).is_ok());
}

#[test]
fn refusals_route_through_uniform_refusal_counts() {
    let limits = RiskLimits {
        max_position_concentration_pct: Some(Decimal::from(10)),
        max_mis_leverage: Some(Decimal::from(2)),
        ..RiskLimits::default()
    };
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    let i = inst("AAA");
    assert!(
        e.check_position_concentration(
            &i,
            Decimal::from(500),
            Decimal::from(1000),
            chrono::Utc::now()
        )
        .is_err()
    );
    assert!(
        e.check_mis_leverage(Decimal::from(5000), Decimal::from(1000), chrono::Utc::now())
            .is_err()
    );
    assert_eq!(e.total_refusals(), 2);
}

#[test]
fn suggest_freeze_slices_rounds_up_fractional() {
    let nifty = inst("NIFTY");
    let mut e = RiskEngine::default();
    e.set_freeze_limit(nifty.clone(), Quantity::from_u64(1800));
    assert_eq!(e.suggest_freeze_slices(&nifty, frac_qty("1800.5")), 2);
    assert_eq!(e.suggest_freeze_slices(&nifty, frac_qty("1800")), 1);
    assert_eq!(e.suggest_freeze_slices(&nifty, frac_qty("3600.1")), 3);
}

proptest! {
    #[test]
    fn slices_cover_fractional_quantity(units in 1u64..10_000_000, frac in 0u32..100, f in 1u64..5000) {
        let i = inst("NIFTY");
        let mut e = RiskEngine::default();
        e.set_freeze_limit(i.clone(), Quantity::from_u64(f));
        let q = frac_qty(&format!("{units}.{frac:02}"));
        let n = e.suggest_freeze_slices(&i, q);
        prop_assert!(n >= 1);
        prop_assert!(Decimal::from(n) * Decimal::from(f) >= q.value());
        if n > 1 {
            prop_assert!(Decimal::from(n - 1) * Decimal::from(f) < q.value());
        }
    }

    /// A refused order leaves OTR trackers and the rate window byte-equal.
    #[test]
    fn refused_order_leaves_counters_unchanged(prior in 1usize..5, kind in 0usize..5) {
        let i = inst("AAA");
        let limits = RiskLimits {
            max_quantity_per_order: Some(Quantity::from_u64(100)),
            max_notional_per_order: Some(Decimal::from(1000)),
            max_daily_loss: Some(Decimal::from(10)),
            order_rate_limit: Some(OrderRateLimit {
                max_orders: if kind == 4 { prior as u32 } else { 1000 },
                window_ms: 60_000,
            }),
            ..RiskLimits::default()
        };
        let mut e = RiskEngine::new(limits, OtrConfig::default());
        support::register(&mut e, ALGO);
        e.set_price_band(i.clone(), PriceBand::try_new(p("90.00"), p("110.00"), p("100.00")).unwrap());
        for _ in 0..prior {
            prop_assert!(fast(&mut e, ALGO, &i, 1, Some(p("100.00"))).is_ok());
        }
        let before = e.snapshot(Utc::now());

        let res = match kind {
            0 => fast(&mut e, ALGO, &i, 1, Some(p("200.00"))),
            1 => fast(&mut e, ALGO, &i, 101, Some(p("100.00"))),
            2 => fast(&mut e, ALGO, &i, 50, Some(p("100.00"))),
            3 => {
                e.record_realized_loss(Decimal::from(50));
                fast(&mut e, ALGO, &i, 1, Some(p("100.00")))
            }
            _ => fast(&mut e, ALGO, &i, 1, Some(p("100.00"))),
        };
        prop_assert!(res.is_err());
        let after = e.snapshot(Utc::now());
        prop_assert_eq!(&after.algo_trackers, &before.algo_trackers);
        prop_assert_eq!(&after.scrip_trackers, &before.scrip_trackers);
        prop_assert_eq!(&after.order_history, &before.order_history);
    }
}
