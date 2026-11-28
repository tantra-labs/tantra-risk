# 0017 — Missing portfolio-level single-scrip and sector accumulation gate

**Status**: open
**Severity**: High
**Plan**: [`0004`](../plans/0004-options-small-capital-suitability-and-concentration-gates.md) (root [`0024`](../../../docs/plans/0024-autonomous-portfolio-aware-verifiable-research-platform.md), root gap [`0030`](../../../docs/gaps/0030-portfolio-state-fragmentation-across-ui-runtime-ledger.md))

## What's missing

`tantra-risk/src/sizing_gate.rs` validates `max_weight` for a single standalone `PositionSizeResult` against scalar `total_equity`, **but never inspects existing held positions or sector/underlying groupings**. If a caller already holds `22%` in `NSE:INFY-EQ` (or `48%` in `Sector::InformationTechnology`), proposing another IT stock or NIFTY IT call option passes `sizing_gate` while worsening single-point accumulation.

## Why

`sizing_gate.rs` (`T12.6`) accepted scalar `RiskBudget` inputs before unified caller portfolio holdings and `Sector` classifications were wired into pre-proposal/pre-trade checks.

## How to close it

1. Add `src/concentration_gate.rs` (`PortfolioConcentrationGate`) accepting held positions (`BTreeMap<InstrumentId, Money>`), underlying mappings (so F&O deltas/notionals aggregate with cash equity of the same underlying), `Sector` classifications, and proposed orders.
2. Emit typed `RiskRefusal::{SingleScripConcentrationExceeded, SectorConcentrationExceeded, UnderlyingExposureExceeded}` when post-trade weights breach configured caps unless the order is strictly risk-reducing.
3. Add `tests/concentration_gate_tests.rs` + `proptest` invariants.
