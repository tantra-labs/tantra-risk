//! Tests for the portfolio concentration gate and MCP tool hints (gap 0017).

use std::collections::BTreeMap;

use proptest::prelude::*;
use rust_decimal::Decimal;
use tantra_core::{Currency, Exchange, InstrumentId, Money, Sector};
use tantra_risk::{
    ConcentrationInput, ConcentrationLimits, InstrumentClassification, ProposedExposure,
    ReferenceField, RiskEngine, RiskRefusal, ToolRiskHint, evaluate_concentration,
};

fn inr(n: i64) -> Money {
    Money::inr(Decimal::new(n, 0))
}
fn d(n: i64, scale: u32) -> Decimal {
    Decimal::new(n, scale)
}
fn id(sym: &str) -> InstrumentId {
    InstrumentId::try_new(Exchange::Nse, sym).unwrap()
}
fn sector(s: &str) -> Sector {
    Sector::try_new(s).unwrap()
}
fn class(sec: Option<&str>, und: Option<InstrumentId>) -> InstrumentClassification {
    InstrumentClassification {
        sector: sec.map(sector),
        underlying: und,
    }
}
fn prop(i: &InstrumentId, v: i64) -> ProposedExposure {
    ProposedExposure {
        instrument: i.clone(),
        delta_value: inr(v),
    }
}
fn input(
    holdings: &[(&InstrumentId, i64)],
    proposed: Vec<ProposedExposure>,
    classes: Vec<(&InstrumentId, InstrumentClassification)>,
) -> ConcentrationInput {
    ConcentrationInput {
        holdings: holdings
            .iter()
            .map(|(k, v)| ((*k).clone(), inr(*v)))
            .collect(),
        proposed,
        classifications: classes.into_iter().map(|(k, v)| (k.clone(), v)).collect(),
        total_equity: inr(100_000),
    }
}

fn it_book() -> (InstrumentId, InstrumentId, InstrumentId, InstrumentId) {
    (id("INFY"), id("TCS"), id("WIPRO"), id("HDFCBANK"))
}

#[test]
fn sector_gap_example() {
    let (infy, tcs, wipro, hdfc) = it_book();
    let classes = || {
        vec![
            (&infy, class(Some("Information Technology"), None)),
            (&tcs, class(Some("Information Technology"), None)),
            (&wipro, class(Some("Information Technology"), None)),
            (&hdfc, class(Some("Financials"), None)),
        ]
    };
    let limits = ConcentrationLimits {
        max_sector_weight: Some(d(40, 2)),
        ..Default::default()
    };
    let hold = [(&infy, 22_000), (&tcs, 26_000)];
    let err = evaluate_concentration(
        &input(&hold, vec![prop(&wipro, 10_000)], classes()),
        &limits,
    )
    .unwrap_err();
    match err {
        RiskRefusal::SectorConcentrationExceeded {
            pre_weight,
            post_weight,
            ..
        } => {
            assert_eq!(pre_weight, d(48, 2));
            assert_eq!(post_weight, d(58, 2));
        }
        other => panic!("unexpected {other:?}"),
    }
    let ok = evaluate_concentration(&input(&hold, vec![prop(&hdfc, 10_000)], classes()), &limits)
        .unwrap();
    let fin = &ok.sectors[&sector("Financials")];
    assert_eq!(fin.pre_weight, Decimal::ZERO);
    assert_eq!(fin.post_weight, d(10, 2));
}

#[test]
fn single_scrip_cap_and_risk_reducing_exemption() {
    let infy = id("INFY");
    let limits = ConcentrationLimits {
        max_single_instrument_weight: Some(d(25, 2)),
        ..Default::default()
    };
    let err = evaluate_concentration(
        &input(&[(&infy, 22_000)], vec![prop(&infy, 5_000)], vec![]),
        &limits,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        RiskRefusal::SingleScripConcentrationExceeded { post_weight, .. } if post_weight == d(27, 2)
    ));
    let ok = evaluate_concentration(
        &input(&[(&infy, 30_000)], vec![prop(&infy, -5_000)], vec![]),
        &limits,
    )
    .unwrap();
    let c = &ok.instruments[&infy];
    assert_eq!((c.pre_weight, c.post_weight), (d(30, 2), d(25, 2)));
}

#[test]
fn underlying_aggregation() {
    let infy = id("INFY");
    let opt = InstrumentId::try_new(Exchange::Nfo, "INFY26DEC1800CE").unwrap();
    let limits = ConcentrationLimits {
        max_underlying_derivative_exposure: Some(d(25, 2)),
        ..Default::default()
    };
    let classes = || vec![(&opt, class(None, Some(id("INFY"))))];
    let err = evaluate_concentration(
        &input(&[(&infy, 22_000)], vec![prop(&opt, 6_000)], classes()),
        &limits,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        RiskRefusal::UnderlyingExposureExceeded { post_weight, .. } if post_weight == d(28, 2)
    ));
    let ok = evaluate_concentration(
        &input(&[(&infy, 22_000)], vec![prop(&opt, -6_000)], classes()),
        &limits,
    )
    .unwrap();
    let c = &ok.underlyings[&infy];
    assert_eq!((c.pre_weight, c.post_weight), (d(22, 2), d(16, 2)));
}

#[test]
fn fail_closed_paths() {
    let infy = id("INFY");
    let sec_limits = ConcentrationLimits {
        max_sector_weight: Some(d(40, 2)),
        ..Default::default()
    };
    let err = evaluate_concentration(
        &input(&[(&infy, 10_000)], vec![], vec![(&infy, class(None, None))]),
        &sec_limits,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        RiskRefusal::MissingReferenceData {
            field: ReferenceField::SectorClassification,
            ..
        }
    ));
    let mut zero = input(&[], vec![prop(&infy, 1)], vec![]);
    zero.total_equity = inr(0);
    assert!(matches!(
        evaluate_concentration(&zero, &ConcentrationLimits::default()).unwrap_err(),
        RiskRefusal::MissingReferenceData {
            field: ReferenceField::TotalEquity,
            ..
        }
    ));
    let mut mismatch = input(&[], vec![prop(&infy, 1)], vec![]);
    mismatch.proposed[0].delta_value = Money::new(Decimal::ONE, Currency::Usd);
    assert!(matches!(
        evaluate_concentration(&mismatch, &ConcentrationLimits::default()).unwrap_err(),
        RiskRefusal::InvalidOrder { .. }
    ));
}

#[test]
fn diversification() {
    let limits = ConcentrationLimits {
        min_effective_holdings_for_diversified_plan: Some(Decimal::from(4)),
        ..Default::default()
    };
    let syms: Vec<InstrumentId> = ["A", "B", "C", "D", "E"].iter().map(|s| id(s)).collect();
    let two: Vec<_> = syms[..2].iter().map(|s| prop(s, 10_000)).collect();
    let err = evaluate_concentration(&input(&[], two, vec![]), &limits).unwrap_err();
    assert!(matches!(
        err,
        RiskRefusal::InsufficientDiversification { post_effective_holdings, .. }
            if post_effective_holdings == Decimal::from(2)
    ));
    let five: Vec<_> = syms.iter().map(|s| prop(s, 10_000)).collect();
    let ok = evaluate_concentration(&input(&[], five, vec![]), &limits).unwrap();
    assert_eq!(ok.post_effective_holdings, Decimal::from(5));

    // Full exit to cash is risk-reducing: never refused for diversification.
    let (a, b) = (&syms[0], &syms[1]);
    let exit = vec![prop(a, -10_000), prop(b, -10_000)];
    let ok =
        evaluate_concentration(&input(&[(a, 10_000), (b, 10_000)], exit, vec![]), &limits).unwrap();
    assert_eq!(ok.post_effective_holdings, Decimal::ZERO);
}

#[test]
fn no_limits_always_ok_with_exact_weights() {
    let infy = id("INFY");
    let ok = evaluate_concentration(
        &input(&[(&infy, 22_000)], vec![prop(&infy, 33_000)], vec![]),
        &ConcentrationLimits::default(),
    )
    .unwrap();
    let c = &ok.instruments[&infy];
    assert_eq!((c.pre_weight, c.post_weight), (d(22, 2), d(55, 2)));
}

#[test]
fn engine_records_and_halts() {
    let infy = id("INFY");
    let limits = ConcentrationLimits {
        max_single_instrument_weight: Some(d(25, 2)),
        ..Default::default()
    };
    let inp = input(&[(&infy, 22_000)], vec![prop(&infy, 5_000)], vec![]);
    let mut engine = RiskEngine::default();
    let before = engine.total_refusals();
    assert!(
        engine
            .check_portfolio_concentration(&inp, &limits, chrono::Utc::now())
            .is_err()
    );
    assert_eq!(engine.total_refusals(), before + 1);
    let ts = "2026-11-28T00:00:00Z"
        .parse::<chrono::DateTime<chrono::Utc>>()
        .unwrap();
    engine.halt_global("x", ts);
    assert!(matches!(
        engine
            .check_portfolio_concentration(&inp, &limits, chrono::Utc::now())
            .unwrap_err(),
        RiskRefusal::GlobalHalted { .. }
    ));
}

#[test]
fn refusal_serde_and_rules() {
    let i = id("INFY");
    let cases = vec![
        (
            RiskRefusal::SingleScripConcentrationExceeded {
                instrument: i.clone(),
                pre_weight: d(2, 1),
                post_weight: d(3, 1),
                max_weight: d(25, 2),
            },
            "single_scrip_concentration_exceeded",
        ),
        (
            RiskRefusal::UnderlyingExposureExceeded {
                underlying: i.clone(),
                pre_weight: d(2, 1),
                post_weight: d(3, 1),
                max_weight: d(25, 2),
            },
            "underlying_exposure_exceeded",
        ),
        (
            RiskRefusal::SectorConcentrationExceeded {
                sector: sector("Financials"),
                pre_weight: d(2, 1),
                post_weight: d(3, 1),
                max_weight: d(25, 2),
            },
            "sector_concentration_exceeded",
        ),
        (
            RiskRefusal::InsufficientDiversification {
                pre_effective_holdings: Decimal::from(5),
                post_effective_holdings: Decimal::from(2),
                min_effective_holdings: Decimal::from(4),
            },
            "insufficient_diversification",
        ),
    ];
    for (r, rule) in cases {
        assert_eq!(r.rule(), rule);
        assert!(!r.to_string().is_empty());
        let back: RiskRefusal = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }
}

#[test]
fn tool_hint_annotations() {
    let a = ToolRiskHint::LocalWrite.annotations();
    assert!(!a.read_only_hint && !a.destructive_hint && !a.idempotent_hint && !a.open_world_hint);
    let a = ToolRiskHint::ExternalSideEffect.annotations();
    assert!(!a.read_only_hint && !a.destructive_hint && !a.idempotent_hint && a.open_world_hint);
    let a = ToolRiskHint::Destructive.annotations();
    assert!(!a.read_only_hint && a.destructive_hint && !a.idempotent_hint && a.open_world_hint);
    assert_eq!(ToolRiskHint::LocalWrite.mcp_key(), "readOnlyHint");
    assert_eq!(ToolRiskHint::ExternalSideEffect.mcp_key(), "openWorldHint");
    assert_eq!(
        serde_json::to_string(&ToolRiskHint::LocalWrite).unwrap(),
        "\"local_write\""
    );
    assert_eq!(
        serde_json::to_string(&ToolRiskHint::ExternalSideEffect).unwrap(),
        "\"external_side_effect\""
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn post_weight_is_exact(
        vals in proptest::collection::vec(0i64..50_000, 1..=5),
        delta in -50_000i64..50_000,
        pick in 0usize..5,
    ) {
        let ids: Vec<InstrumentId> = (0..vals.len()).map(|n| id(&format!("S{n}"))).collect();
        let target = ids[pick % ids.len()].clone();
        let holdings: BTreeMap<InstrumentId, Money> =
            ids.iter().cloned().zip(vals.iter().map(|v| inr(*v))).collect();
        let pre_e = holdings[&target].amount();
        let inp = ConcentrationInput {
            holdings,
            proposed: vec![prop(&target, delta)],
            classifications: BTreeMap::new(),
            total_equity: inr(100_000),
        };
        let r = evaluate_concentration(&inp, &ConcentrationLimits::default()).unwrap();
        let c = &r.instruments[&target];
        prop_assert_eq!(c.post_weight, (pre_e + Decimal::from(delta)).abs() / Decimal::from(100_000));
    }

    #[test]
    fn risk_reducing_never_refused(
        pos in 1i64..50_000,
        frac in 1i64..=100,
        cap in 1i64..50,
    ) {
        let infy = id("INFY");
        let reduce = -(pos * frac / 100);
        let limits = ConcentrationLimits {
            max_single_instrument_weight: Some(d(cap, 2)),
            max_underlying_derivative_exposure: Some(d(cap, 2)),
            max_sector_weight: Some(d(cap, 2)),
            ..Default::default()
        };
        let inp = input(
            &[(&infy, pos)],
            vec![prop(&infy, reduce)],
            vec![(&infy, class(Some("Information Technology"), None))],
        );
        let res = evaluate_concentration(&inp, &limits);
        let refused = matches!(
            res,
            Err(RiskRefusal::SingleScripConcentrationExceeded { .. }
                | RiskRefusal::UnderlyingExposureExceeded { .. }
                | RiskRefusal::SectorConcentrationExceeded { .. })
        );
        prop_assert!(!refused);
    }
}

/// InstrumentId-keyed maps cross JSON as `[{"instrument": .., "value": ..}]`
/// entry lists (a struct key is not a JSON object key), so the gate's input
/// and report round-trip for FFI / REST callers (tantra-ffi plan 0006).
#[test]
fn input_and_report_round_trip_through_json() {
    let (infy, tcs, _, hdfc) = it_book();
    let classes = vec![
        (&infy, class(Some("Information Technology"), None)),
        (&hdfc, class(Some("Financials"), None)),
    ];
    let inp = input(
        &[(&infy, 22_000), (&tcs, 26_000)],
        vec![prop(&hdfc, 10_000)],
        classes,
    );
    let json = serde_json::to_string(&inp).unwrap();
    let back: ConcentrationInput = serde_json::from_str(&json).unwrap();
    assert_eq!(back, inp);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["holdings"][0]["instrument"]["symbol"], "INFY");
    assert_eq!(v["holdings"][0]["value"]["amount"], "22000");

    let report = evaluate_concentration(&inp, &ConcentrationLimits::default()).unwrap();
    assert!(!report.instruments.is_empty());
    let rjson = serde_json::to_string(&report).unwrap();
    let rback: tantra_risk::ConcentrationReport = serde_json::from_str(&rjson).unwrap();
    assert_eq!(rback, report);
}

#[test]
fn duplicate_instrument_entries_are_rejected() {
    let infy = id("INFY");
    let inp = input(&[(&infy, 1_000)], vec![], vec![]);
    let mut v: serde_json::Value = serde_json::to_value(&inp).unwrap();
    let entry = v["holdings"][0].clone();
    v["holdings"].as_array_mut().unwrap().push(entry);
    let err = serde_json::from_value::<ConcentrationInput>(v).unwrap_err();
    assert!(err.to_string().contains("duplicate"), "{err}");
}
