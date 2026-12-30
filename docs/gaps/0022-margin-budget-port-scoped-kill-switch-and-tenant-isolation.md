# Gap 0022 — Pre-trade margin/collateral gate, `% ADV`/restricted-list checks, scoped kill switches, and tenant isolation

- **Status**: open (2026-12-30)
- **Plan**: [`0005`](../plans/0005-pre-trade-modify-trigger-margin-and-tenant-risk-api.md) (root [`0037`](../../../docs/plans/0037-systematic-categorized-api-architecture.md))
- **Target Scope**: `tantra-risk/src/{engine,audit,shared}.rs`

## What's stubbed or hardcoded

1. `RiskEngine::check_order` has no pre-trade margin/cash/collateral sufficiency check (SPAN + exposure + option premium vs free cash + haircutted collateral under SEBI's 50:50 cash-collateral rule), no `% ADV` participation cap, and no restricted-scrip blocklist check.
2. Kill-switch control on `RiskControl` (`src/audit.rs:130-165`) supports only `Global` and `AlgoId`, lacking `Account(AccountId)` and `Mcp` scopes needed for multi-account and external agent isolation (`OpenAlgo` / `OpenTerminalUI` pattern).
3. `daily_loss`, `order_history`, and `scrip_halts` on `RiskEngine` are global single-tenant maps rather than partitioned by `AccountId`.

## Why

`tantra-risk` initially targeted a single operator account with notional/qty caps before multi-portfolio `/api/v2` tenancy and broker pre-trade margin calculators (`C6`) were designed.

## How to close it

1. Add pure zero-I/O `MarginCheckContext` and `LiquidityCheckContext` (`adv20_qty`, `RestrictedScripSet`) inputs to `RiskEngine::check_order_with_context`.
2. Extend `RiskControl` with `KillSwitchScope::{Global, Account(AccountId), Algo(AlgoId), Mcp}` and partition per-account loss/OTR accumulators by `AccountId` while keeping global kill-switch precedence.
3. Add multi-tenant isolation and SEBI 50:50 cash-collateral boundary tests in `tests/` (`make prod`).
