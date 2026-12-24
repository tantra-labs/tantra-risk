mod support;

use chrono::{TimeZone, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use tantra_risk::{OtrConfig, RestoreScope, RiskEngine, RiskLimits};

fn ts(s: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(1_700_000_000 + s, 0).unwrap()
}
fn engine() -> RiskEngine {
    RiskEngine::new(RiskLimits::default(), OtrConfig::default())
}

proptest! {
    #[test]
    fn restore_is_idempotent(
        g in 0u8..3,
        algos in proptest::collection::vec("[a-c]{1,2}", 0..4),
        cents in 0i64..10_000_000,
        hist in proptest::collection::vec(0i64..1000, 0..10),
        cur_cents in 0i64..10_000_000,
        full in any::<bool>(),
    ) {
        let mut src = engine();
        match g { 1 => { let _ = src.set_reduce_only_by(&support::op(), ts(1)); } 2 => src.halt_global("p", ts(1)), _ => {} }
        for a in &algos { src.halt_algo(&tantra_core::AlgoId::new(a.as_str()), "r", ts(2)); }
        support::seed(&mut src, ts(5000), |s| {
            s.daily_loss = Decimal::new(cents, 2);
            s.order_history.extend(hist.iter().map(|h| ts(*h)));
        });
        let snap = src.snapshot(ts(5000));
        let scope = if full { RestoreScope::Full } else { RestoreScope::HaltsOnly };

        let mut once = engine();
        support::seed(&mut once, ts(5000), |s| s.daily_loss = Decimal::new(cur_cents, 2));
        let mut twice = once.clone();
        once.restore_restrictive(&snap, scope).unwrap();
        twice.restore_restrictive(&snap, scope).unwrap();
        twice.restore_restrictive(&snap, scope).unwrap();
        prop_assert_eq!(once.snapshot(ts(9000)), twice.snapshot(ts(9000)));
    }
}
