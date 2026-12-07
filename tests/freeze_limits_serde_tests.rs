//! Gap 0016: `RiskLimits.freeze_limits` round-trips through string keys ("EXCHANGE:SYMBOL").

use tantra_core::{Exchange, InstrumentId, Quantity};
use tantra_risk::RiskLimits;

fn id(ex: Exchange, sym: &str) -> InstrumentId {
    InstrumentId::try_new(ex, sym).unwrap()
}

#[test]
fn string_keys_deserialize() {
    let limits: RiskLimits =
        serde_json::from_str(r#"{"freeze_limits":{"NFO:NIFTY":"1800","nse:reliance":"500"}}"#)
            .unwrap();
    assert_eq!(
        limits.freeze_limits.get(&id(Exchange::Nfo, "NIFTY")),
        Some(&Quantity::from_u64(1800))
    );
    assert!(
        limits
            .freeze_limits
            .contains_key(&id(Exchange::Nse, "RELIANCE"))
    );
}

#[test]
fn round_trips_through_json() {
    let mut limits = RiskLimits::default();
    limits
        .freeze_limits
        .insert(id(Exchange::Nfo, "BANKNIFTY"), Quantity::from_u64(900));
    let json = serde_json::to_string(&limits).unwrap();
    assert!(json.contains("\"NFO:BANKNIFTY\""), "{json}");
    let back: RiskLimits = serde_json::from_str(&json).unwrap();
    assert_eq!(back, limits);
}

#[test]
fn malformed_keys_are_rejected() {
    for bad in ["RELIANCE", "XXX:RELIANCE", "NSE:", ":X", "NSE:A:B"] {
        let json = format!(r#"{{"freeze_limits":{{"{bad}":"10"}}}}"#);
        assert!(serde_json::from_str::<RiskLimits>(&json).is_err(), "{bad}");
    }
}
