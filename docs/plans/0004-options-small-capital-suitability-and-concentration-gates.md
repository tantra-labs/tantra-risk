# Plan 0004: Small-Capital Options Suitability & Portfolio Concentration Gates

**Status**: Proposed (Planning-Only — No Code Landed)
**Date**: 2026-11-28
**Target Scope**: `tantra-risk` (`src/options_suitability_gate.rs`, `src/concentration_gate.rs`, `src/sizing_gate.rs`, `src/tool_hints.rs`)
**Master Plan**: [`docs/plans/0024-autonomous-portfolio-aware-verifiable-research-platform.md`](../../../docs/plans/0024-autonomous-portfolio-aware-verifiable-research-platform.md)

## 0. Executive Summary & Objective

Extend Tier-L1 `tantra-risk` (pure `Decimal`, zero-I/O, zero-clock, fail-closed) with deterministic pre-proposal and pre-trade suitability gates for small-capital options (`₹10,000` use case) and portfolio-aware anti-accumulation (`₹1,00,000` lump-sum & `₹10,000/mo` SIP use cases), plus `ToolRiskHint` annotations for unified MCP/ACP research tools.

## 1. Context & Gaps Covered

- [`docs/gaps/0016-options-capital-lot-and-fee-drag-suitability-gate.md`](../gaps/0016-options-capital-lot-and-fee-drag-suitability-gate.md) — `OptionsSuitabilityGate` enforcing minimum lot cost vs budget, naked-short margin prohibition, round-trip fee-drag bps cap, max-loss % of capital, and break-even vs IV `1σ` expected move warnings.
- [`docs/gaps/0017-portfolio-accumulation-and-sector-concentration-gate.md`](../gaps/0017-portfolio-accumulation-and-sector-concentration-gate.md) — `PortfolioConcentrationGate` checking incremental orders/baskets against existing held `Portfolio` positions and sector weights to block unintended single-point accumulation.

## 2. Component Specifications & Phases

### Phase A — `OptionsSuitabilityGate` (`gap 0016`)
1. `src/options_suitability_gate.rs`:
   - `OptionsSuitabilityLimits`: `max_fee_drag_bps_of_capital` (default `150` bps), `max_fee_drag_bps_of_premium` (default `500` bps), `max_single_trade_loss_pct` (default `25%` for small options budgets, configurable), `allow_undefined_risk_shorts: bool` (default `false`), `max_breakeven_to_1sigma_ratio` (default `1.25` for conditional warning, `2.0` for refusal).
   - Pure `evaluate_options_suitability(&OptionsSuitabilityInput, &OptionsSuitabilityLimits) -> OptionsCapitalCheck` producing `SuitabilityVerdict::{Suitable, Conditional, Refused}` with typed `RiskRefusal` parity on `RiskEngine`.

### Phase B — `PortfolioConcentrationGate` & Tool Hints (`gap 0017`)
1. `src/concentration_gate.rs`:
   - `ConcentrationLimits`: `max_single_instrument_weight`, `max_sector_weight`, `max_underlying_derivative_exposure`, `min_effective_holdings_for_diversified_plan`.
   - Pure check over `(existing_holdings, proposed_orders, mark_prices, classifications)` returning exact post-trade weights and `RiskRefusal::SingleScripConcentrationExceeded` / `SectorConcentrationExceeded`.
2. `src/tool_hints.rs`:
   - Register risk classifications (`ReadOnly`, `LocalWrite` for `publish_research_dossier`, `ExternalSideEffect` for order staging) across the unified MCP/ACP catalog.
