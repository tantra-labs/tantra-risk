//! Gap 0007 — `Decision::ModifyOrder` must pass the same gate state, OTR and
//! reference-data rules as a placement; cancels are always allowed.

mod support;

use chrono::{DateTime, TimeZone, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use tantra_core::{Decision, Exchange, InstrumentId, Price, PriceBand, Quantity};
use tantra_risk::{OtrConfig, ReferenceField, RiskEngine, RiskLimits, RiskRefusal, RiskStrictness};

const ALGO: &str = "algo-1";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 5, 10, 0, 0).unwrap()
}

fn inst(ex: Exchange, sym: &str) -> InstrumentId {
    InstrumentId::try_new(ex, sym).unwrap()
}

fn p(s: &str) -> Price {
    Price::from_rupees(s).unwrap()
}

fn band(reference: &str) -> PriceBand {
    PriceBand::try_new(p("90.00"), p("110.00"), p(reference)).unwrap()
}

fn engine(limits: RiskLimits) -> RiskEngine {
    let mut e = RiskEngine::new(limits, OtrConfig::default());
    support::register(&mut e, ALGO);
    e
}

fn modify(i: &InstrumentId, qty: Option<u64>, price: Option<&str>, algo: &str) -> Decision {
    Decision::ModifyOrder {
        instrument: i.clone(),
        new_qty: qty.map(Quantity::from_u64),
        new_price: price.map(p),
        algo_id: tantra_core::AlgoId::new(algo),
        rationale: None,
    }
}

fn banded_engine(limits: RiskLimits) -> (RiskEngine, InstrumentId) {
    let i = inst(Exchange::Nse, "INFY");
    let mut e = engine(limits);
    e.set_price_band(i.clone(), band("100.00"));
    (e, i)
}

#[test]
fn modify_refused_under_global_halt() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    e.halt_global("kill", now());
    let r = e.check_decision(&modify(&i, Some(5), Some("100.00"), ALGO), now());
    assert!(matches!(r, Err(RiskRefusal::GlobalHalted { .. })), "{r:?}");
}

#[test]
fn modify_refused_over_the_daily_loss_limit() {
    let (mut e, i) = banded_engine(RiskLimits {
        max_daily_loss: Some(Decimal::from(100)),
        ..RiskLimits::default()
    });
    e.record_pnl(ALGO, Decimal::from(-100), now());
    let d = modify(&i, Some(5), Some("100.00"), ALGO);
    let first = e.check_decision(&d, now());
    assert!(
        matches!(first, Err(RiskRefusal::DailyLossExceeded { .. })),
        "{first:?}"
    );
    let second = e.check_decision(&d, now());
    assert!(
        matches!(second, Err(RiskRefusal::GlobalHalted { .. })),
        "{second:?}"
    );
}

#[test]
fn modify_refused_when_algo_halted() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    e.halt_algo(&tantra_core::AlgoId::new(ALGO), "manual", now());
    let r = e.check_decision(&modify(&i, Some(5), None, ALGO), now());
    assert!(matches!(r, Err(RiskRefusal::AlgoHalted { .. })), "{r:?}");
}

#[test]
fn modify_refused_for_unregistered_algo() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    let r = e.check_decision(&modify(&i, Some(5), None, "ghost-1"), now());
    assert!(
        matches!(r, Err(RiskRefusal::AlgoNotRegistered { .. })),
        "{r:?}"
    );
}

#[test]
fn modify_refused_during_market_circuit() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    e.trigger_market_circuit("NIFTY", 10, None, now());
    let r = e.check_decision(&modify(&i, Some(5), None, ALGO), now());
    assert!(
        matches!(r, Err(RiskRefusal::MarketCircuitHalt { .. })),
        "{r:?}"
    );
}

#[test]
fn modify_refused_outside_price_band() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    let r = e.check_decision(&modify(&i, None, Some("150.00"), ALGO), now());
    assert!(
        matches!(r, Err(RiskRefusal::PriceBandViolation { .. })),
        "{r:?}"
    );
}

#[test]
fn modify_refused_above_freeze_limit() {
    let i = inst(Exchange::Nse, "INFY");
    let mut l = RiskLimits::default();
    l.freeze_limits.insert(i.clone(), Quantity::from_u64(100));
    let mut e = engine(l);
    e.set_price_band(i.clone(), band("100.00"));
    let r = e.check_decision(&modify(&i, Some(101), None, ALGO), now());
    assert!(
        matches!(r, Err(RiskRefusal::FreezeLimitExceeded { .. })),
        "{r:?}"
    );
}

#[test]
fn modify_refused_above_max_notional() {
    let l = RiskLimits {
        max_notional_per_order: Some(Decimal::from(1000)),
        ..RiskLimits::default()
    };
    let (mut e, i) = banded_engine(l);
    let r = e.check_decision(&modify(&i, Some(11), Some("100.00"), ALGO), now());
    assert!(
        matches!(r, Err(RiskRefusal::MaxNotionalExceeded { .. })),
        "{r:?}"
    );
}

#[test]
fn modify_refused_above_max_quantity() {
    let l = RiskLimits {
        max_quantity_per_order: Some(Quantity::from_u64(10)),
        ..RiskLimits::default()
    };
    let (mut e, i) = banded_engine(l);
    let r = e.check_decision(&modify(&i, Some(11), None, ALGO), now());
    assert!(
        matches!(r, Err(RiskRefusal::MaxQuantityExceeded { .. })),
        "{r:?}"
    );
}

#[test]
fn nfo_modify_without_freeze_entry_fail_closed_vs_permissive() {
    let i = inst(Exchange::Nfo, "NIFTY26JANFUT");
    let mut e = engine(RiskLimits::default());
    let r = e.check_decision(&modify(&i, Some(5), None, ALGO), now());
    assert!(
        matches!(
            r,
            Err(RiskRefusal::MissingReferenceData {
                field: ReferenceField::FreezeLimit,
                ..
            })
        ),
        "{r:?}"
    );

    let l = RiskLimits {
        strictness: RiskStrictness::Permissive,
        ..RiskLimits::default()
    };
    let mut e = engine(l);
    assert!(
        e.check_decision(&modify(&i, Some(5), None, ALGO), now())
            .is_ok()
    );
}

#[test]
fn qty_only_modify_with_notional_and_no_band_fails_closed() {
    let l = RiskLimits {
        max_notional_per_order: Some(Decimal::from(1000)),
        ..RiskLimits::default()
    };
    let mut e = engine(l);
    let i = inst(Exchange::Nse, "INFY");
    let r = e.check_decision(&modify(&i, Some(5), None, ALGO), now());
    assert!(
        matches!(
            r,
            Err(RiskRefusal::MissingReferenceData {
                field: ReferenceField::ReferencePrice,
                ..
            })
        ),
        "{r:?}"
    );
}

#[test]
fn noop_modify_is_invalid() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    let r = e.check_decision(&modify(&i, None, None, ALGO), now());
    assert!(matches!(r, Err(RiskRefusal::InvalidOrder { .. })), "{r:?}");
}

#[test]
fn modify_still_refused_under_reduce_only() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    let _ = e.set_reduce_only_by(&support::op(), Utc::now());
    let r = e.check_decision(&modify(&i, Some(5), None, ALGO), now());
    assert!(
        matches!(r, Err(RiskRefusal::ReduceOnlyViolation { .. })),
        "{r:?}"
    );
}

#[test]
fn reducing_in_band_modify_passes_and_counts_as_modification() {
    let l = RiskLimits {
        max_notional_per_order: Some(Decimal::from(100_000)),
        max_quantity_per_order: Some(Quantity::from_u64(100)),
        ..RiskLimits::default()
    };
    let (mut e, i) = banded_engine(l);
    assert!(
        e.check_decision(&modify(&i, Some(5), Some("99.00"), ALGO), now())
            .is_ok()
    );
    let snap = e.snapshot(now());
    let algo = &snap.algo_trackers[ALGO];
    assert_eq!(algo.orders_modified, 1);
    assert_eq!(algo.orders_cancelled, 0);
    let scrip = snap
        .scrip_trackers
        .iter()
        .find(|(k, _)| *k == i)
        .map(|(_, t)| t)
        .unwrap();
    assert_eq!(scrip.orders_modified, 1);
    assert_eq!(scrip.orders_cancelled, 0);
}

fn cancels(i: &InstrumentId) -> [Decision; 2] {
    [
        Decision::CancelOrder {
            instrument: i.clone(),
            algo_id: Some(tantra_core::AlgoId::new(ALGO)),
            rationale: None,
        },
        Decision::CancelAll {
            algo_id: Some(tantra_core::AlgoId::new(ALGO)),
            reason: None,
        },
    ]
}

#[test]
fn cancels_allowed_under_halt_circuit_and_algo_halt() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    e.halt_global("kill", now());
    e.trigger_market_circuit("NIFTY", 10, None, now());
    e.halt_algo(&tantra_core::AlgoId::new(ALGO), "manual", now());
    for d in cancels(&i) {
        assert!(e.check_decision(&d, now()).is_ok(), "{d:?}");
    }
}

#[test]
fn cancel_order_records_scrip_cancellation() {
    let (mut e, i) = banded_engine(RiskLimits::default());
    let [cancel, _] = cancels(&i);
    assert!(e.check_decision(&cancel, now()).is_ok());
    let snap = e.snapshot(now());
    let scrip = snap.scrip_trackers.iter().find(|(k, _)| *k == i).unwrap();
    assert_eq!(scrip.1.orders_cancelled, 1);
    assert_eq!(snap.algo_trackers[ALGO].orders_cancelled, 1);
}

proptest! {
    #[test]
    fn modify_under_global_halt_always_refused(
        qty in proptest::option::of(1u64..1_000_000),
        price in proptest::option::of(1u32..1_000_000),
    ) {
        let (mut e, i) = banded_engine(RiskLimits::default());
        e.halt_global("kill", now());
        let ps = price.map(|v| format!("{}.{:02}", v / 100, v % 100));
        let d = modify(&i, qty, ps.as_deref(), ALGO);
        let r = e.check_decision(&d, now());
        // A no-op modify (both None) is rejected as invalid before gate state.
        if qty.is_none() && price.is_none() {
            let invalid = matches!(r, Err(RiskRefusal::InvalidOrder { .. }));
            prop_assert!(invalid);
        } else {
            let halted = matches!(r, Err(RiskRefusal::GlobalHalted { .. }));
            prop_assert!(halted);
        }
    }
}
