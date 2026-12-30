# Gap 0021 — Price-only `ModifyOrder` notional bypass, `StopLoss` trigger `PriceBand` gap, and concentration unit mismatch

- **Status**: open (2026-12-30)
- **Plan**: [`0005`](../plans/0005-pre-trade-modify-trigger-margin-and-tenant-risk-api.md) (root [`0037`](../../../docs/plans/0037-systematic-categorized-api-architecture.md))
- **Target Scope**: `tantra-risk/src/{engine,audit,concentration_gate,sizing_gate}.rs`

## What's stubbed or hardcoded

1. **Notional Bypass on Price-Only Modification**: `RiskEngine::check_modify_reference` (`src/engine.rs:1435-1482`) runs `check_notional` only when `if let Some(qty) = new_qty` (`line 1477`). Submitting `1,000 @ ₹10` (₹10,000 notional) and modifying `new_price: Some(5000), new_qty: None` skips the notional check entirely (₹5,000,000 exposure). `RiskGate` also lacks a `check_modify(&ModifyRequest)` method outside AI `Decision`.
2. **Unchecked Stop Trigger Prices**: `check_order_attested` (`src/engine.rs:1599`) reads only `order.order_type.limit_price()`. `OrderType::StopLoss(trigger)` yields `None`, skipping `PriceBand` checks and falsely applying market-order `price_collar_bps`; `OrderType::StopLimit { trigger, limit }` never validates `trigger` against `PriceBand` or Buy/Sell trigger-vs-limit ordering.
3. **100x Concentration Scale Mismatch**: `RiskEngine::check_position_concentration` (`src/engine.rs:2409`) compares `0..100` percentages (`10.0` = 10%), whereas `check_portfolio_concentration` (`src/concentration_gate.rs:113`) and `sizing_gate` (`src/sizing_gate.rs:416`) compare `0..1` fractions (`0.10` = 10%).
4. **Hardcoded `None` ATR/ADR% in `check_trade_plan` & Missing Lot/Tick Gate**: `check_trade_plan` (`src/engine.rs:2507-2514`) passes hardcoded `None, None` for `atr` and `adr_pct` into `validate_trade_plan`, and `check_order` does not check instrument `lot_size` multiples or `tick_size` alignment.

## Why

`check_modify_reference` lacked the resting order's current open quantity, stop-order checks predated `StopLimit` trigger helpers, and concentration gates were authored in separate phases without a unified `[0, 1]` fraction invariant.

## How to close it

1. Add `RestingOrderSnapshot` + `RiskGate::check_modify` validating `effective_qty * effective_price` against `max_notional_per_order`, OTR, `PriceBand`, `lot_size`, and `tick_size`.
2. Validate `trigger_price()` against `PriceBand` and side ordering for `StopLoss` and `StopLimit` in `check_order` and `check_modify`.
3. Normalize all concentration limits to `[0, 1]` `Decimal` fractions, pass caller-supplied `atr`/`adr_pct` in `check_trade_plan`, and add negative regression tests in `tests/` (`make prod`).
