# 0016 — Missing small-capital options lot, margin, and fee-drag suitability gate

**Status**: open
**Severity**: High
**Plan**: [`0004`](../plans/0004-options-small-capital-suitability-and-concentration-gates.md) (root [`0024`](../../../docs/plans/0024-autonomous-portfolio-aware-verifiable-research-platform.md), root gap [`0032`](../../../docs/gaps/0032-missing-cashflow-sip-simulation-and-options-capital-suitability.md))

## What's missing

`tantra-risk` enforces OTR, price collars, freeze limits, and stop-loss bands (`trade_plan_gate.rs`), **but has no capital-feasibility or fee-drag suitability gate for options trades** (such as *"I have ₹10,000 — is that a good Options trade I can take?"*):
1. `lot_size × ask_price` (long option) or `SPAN + exposure` margin (short/spread) is not checked against the user's stated budget (`₹10,000`).
2. Round-trip Indian F&O statutory charges + flat ₹20/order brokerage (`₹40` on 1-leg round trip, `₹80` on 2-leg vertical spread + `0.15%` sell STT + GST) can consume `4%–12%` of small option premiums without triggering any `ExcessiveFeeDragBps` warning or refusal.
3. Naked short options (unlimited/tail loss exceeding `₹10,000`) and deep-OTM lottery contracts whose break-even move exceeds `2×` the ATM IV `1σ` expected move are not gated at proposal time.

## Why

`RiskEngine` was initially scoped for exchange-level order compliance (SEBI OTR/collars/freeze) rather than account-capital suitability and derivative friction gating.

## How to close it

1. Implement pure `Decimal` `OptionsSuitabilityGate` (`src/options_suitability_gate.rs`) producing L0 `OptionsCapitalCheck` and `SuitabilityVerdict::{Suitable, Conditional, Refused}`.
2. Wire into `RiskEngine` so both agent research tools (`options_feasibility_check`) and pre-trade F&O order checks share one non-bypassable gate.
3. Cover with unit + `proptest` suites in `tests/options_suitability_gate_tests.rs`.
