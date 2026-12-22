//! Gap 0012 item 2/3: `PlaceOrder` exchange resolution and typed algo-registry errors.

mod support;

use chrono::{DateTime, Utc};
use proptest::prelude::*;
use tantra_core::{Decision, Exchange, InstrumentId, OrderSide, Price, PriceBand, Quantity};
use tantra_risk::{
    AlgoIdRegistry, AlgoRegistryError, OtrConfig, RiskEngine, RiskLimits, RiskRefusal,
};

const ALGO: &str = "algo-1";

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).expect("valid ts")
}

fn id(ex: Exchange, sym: &str) -> InstrumentId {
    InstrumentId::try_new(ex, sym).expect("valid instrument")
}

fn engine_with_freeze(entries: &[(Exchange, &str, u64)]) -> RiskEngine {
    let mut l = RiskLimits::default();
    for (ex, s, q) in entries {
        l.freeze_limits.insert(id(*ex, s), Quantity::from_u64(*q));
    }
    let mut e = RiskEngine::new(l, OtrConfig::default());
    support::register(&mut e, ALGO);
    e
}

fn place(symbol: &str, qty: u64, limit: Option<Price>) -> Decision {
    Decision::PlaceOrder {
        symbol: symbol.to_string(),
        side: OrderSide::Buy,
        qty: Quantity::from_u64(qty),
        price_limit: limit,
        algo_id: ALGO.to_string(),
        rationale: None,
    }
}

#[test]
fn qualified_nfo_uses_nfo_freeze_limit() {
    let mut e = engine_with_freeze(&[(Exchange::Nfo, "NIFTY", 100)]);
    match e.check_decision(&place("NFO:NIFTY", 500, None), now()) {
        Err(RiskRefusal::FreezeLimitExceeded { instrument, .. }) => {
            assert_eq!(instrument.exchange(), Exchange::Nfo);
        }
        other => panic!("expected freeze refusal, got {other:?}"),
    }
    assert!(
        e.check_decision(&place("NFO:NIFTY", 50, None), now())
            .is_ok()
    );
}

#[test]
fn qualified_mcx_and_bse_use_own_freeze_limits() {
    let mut e = engine_with_freeze(&[
        (Exchange::Mcx, "GOLD", 10),
        (Exchange::Bse, "TCS", 20),
        (Exchange::Nse, "TCS", 1000),
    ]);
    assert!(matches!(
        e.check_decision(&place("MCX:GOLD", 11, None), now()),
        Err(RiskRefusal::FreezeLimitExceeded { .. })
    ));
    assert!(matches!(
        e.check_decision(&place("bse:tcs", 21, None), now()),
        Err(RiskRefusal::FreezeLimitExceeded { .. })
    ));
    // Qualified NSE is unaffected by the BSE entry.
    assert!(
        e.check_decision(&place("NSE:TCS", 500, None), now())
            .is_ok()
    );
}

#[test]
fn qualified_bse_uses_own_price_band() {
    let mut e = engine_with_freeze(&[]);
    let band = PriceBand::try_new(
        Price::from_rupees("2000.00").expect("p"),
        Price::from_rupees("3000.00").expect("p"),
        Price::from_rupees("2500.00").expect("p"),
    )
    .expect("band");
    e.set_price_band(id(Exchange::Bse, "TCS"), band);
    let high = Price::from_rupees("3050.00").expect("p");
    assert!(matches!(
        e.check_decision(&place("BSE:TCS", 1, Some(high)), now()),
        Err(RiskRefusal::PriceBandViolation { .. })
    ));
}

#[test]
fn bare_symbol_only_under_nfo_is_ambiguous() {
    let mut e = engine_with_freeze(&[(Exchange::Nfo, "NIFTY", 100)]);
    let r = e.check_decision(&place("NIFTY", 1, None), now());
    assert!(matches!(r, Err(RiskRefusal::AmbiguousExchange { ref symbol }) if symbol == "NIFTY"));
    assert_eq!(r.expect_err("refused").rule(), "ambiguous_exchange");
}

#[test]
fn bare_symbol_under_band_only_non_nse_is_ambiguous() {
    let mut e = engine_with_freeze(&[]);
    let band = PriceBand::try_new(
        Price::from_rupees("1.00").expect("p"),
        Price::from_rupees("9.00").expect("p"),
        Price::from_rupees("5.00").expect("p"),
    )
    .expect("band");
    e.set_price_band(id(Exchange::Mcx, "GOLD"), band);
    assert!(matches!(
        e.check_decision(&place("gold", 1, None), now()),
        Err(RiskRefusal::AmbiguousExchange { .. })
    ));
}

#[test]
fn bare_symbol_under_two_exchanges_is_ambiguous() {
    let mut e = engine_with_freeze(&[(Exchange::Nse, "TCS", 1000), (Exchange::Bse, "TCS", 20)]);
    assert!(matches!(
        e.check_decision(&place("TCS", 1, None), now()),
        Err(RiskRefusal::AmbiguousExchange { .. })
    ));
}

#[test]
fn bare_symbol_under_nse_only_or_unconfigured_resolves_to_nse() {
    let mut e = engine_with_freeze(&[(Exchange::Nse, "INFY", 100)]);
    assert!(matches!(
        e.check_decision(&place("INFY", 101, None), now()),
        Err(RiskRefusal::FreezeLimitExceeded { .. })
    ));
    assert!(e.check_decision(&place("RELIANCE", 5, None), now()).is_ok());
}

#[test]
fn malformed_qualifier_is_invalid_order() {
    let mut e = engine_with_freeze(&[]);
    for s in ["XXX:TCS", "NSE:BSE:TCS", ":TCS", "NSE:"] {
        assert!(
            matches!(
                e.check_decision(&place(s, 1, None), now()),
                Err(RiskRefusal::InvalidOrder { .. })
            ),
            "{s}"
        );
    }
}

#[test]
fn registry_errors_are_typed() {
    let mut r = AlgoIdRegistry::new();
    assert_eq!(
        r.is_registered_and_active("ghost-1"),
        Err(AlgoRegistryError::NotRegistered("ghost-1".to_string()))
    );
    r.register("algo-1");
    r.suspend("algo-1", "query");
    match r.is_registered_and_active("algo-1") {
        Err(AlgoRegistryError::Suspended { algo_id, reason }) => {
            assert_eq!(algo_id, "algo-1");
            assert_eq!(reason, "query");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        AlgoRegistryError::NotRegistered("a".into()).to_string(),
        "algo_id 'a' is not registered with the broker"
    );
}

proptest! {
    #[test]
    fn qualified_parsing_never_panics(s in ".{0,40}") {
        let mut e = engine_with_freeze(&[]);
        let _ = e.check_decision(&place(&s, 1, None), now());
    }

    #[test]
    fn qualified_round_trips_exchange(
        ex in prop::sample::select(vec![Exchange::Nse, Exchange::Bse, Exchange::Nfo, Exchange::Mcx, Exchange::Cds]),
        sym in "[A-Z][A-Z0-9]{0,11}",
        qty in 101u64..10_000,
    ) {
        let mut e = engine_with_freeze(&[(ex, &sym, 100)]);
        let d = place(&format!("{ex}:{sym}"), qty, None);
        match e.check_decision(&d, now()) {
            Err(RiskRefusal::FreezeLimitExceeded { instrument, .. }) => {
                prop_assert_eq!(instrument.exchange(), ex);
                prop_assert_eq!(instrument.symbol(), sym.as_str());
            }
            other => prop_assert!(false, "unexpected {:?}", other),
        }
    }
}
