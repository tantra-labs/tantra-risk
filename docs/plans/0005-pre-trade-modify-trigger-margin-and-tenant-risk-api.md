# 0005 — Pre-Trade Modify, Stop-Trigger, Margin, Scoped Kill-Switch, and Multi-Tenant Risk API

**Status**: Proposed (2026-12-30)  
**Master Plan**: root [`0037`](../../../docs/plans/0037-systematic-categorized-api-architecture.md)  
**Target Scope**: `tantra-risk` (`src/engine.rs`, `src/audit.rs`, `src/concentration_gate.rs`, `src/sizing_gate.rs`, `src/shared.rs`)

---

## 0. Executive Summary & Objective

Close critical pre-trade safety bypasses and API gaps in `tantra-risk` (L1 zero-I/O, zero-clock, exact-`Decimal` gate) covering Category `C6`: enforce notional/band/tick/lot validation on order modifications and stop triggers, unify concentration units, wire real ATR/ADR% bounds into `check_trade_plan`, add a pure pre-trade margin/collateral sufficiency check, and partition risk state and kill switches by `(Caller, AccountId, AlgoId, Scope)`.

---

## 1. Context & Gaps Covered

| Gap | Summary |
|---|---|
| [`0021`](../gaps/0021-modify-notional-bypass-and-stop-trigger-price-band-gap.md) | Close price-only `ModifyOrder` notional bypass (`check_modify`), validate `StopLoss`/`StopLimit` triggers against `PriceBand` & side ordering, check lot/tick alignment, pass real `atr`/`adr_pct` in `check_trade_plan`, and unify 0..1 vs 0..100 concentration units |
| [`0022`](../gaps/0022-margin-budget-port-scoped-kill-switch-and-tenant-isolation.md) | Add pure `MarginSnapshot` pre-trade check, `% ADV` participation cap & restricted-scrip list, scoped kill switches (`Global`, `Account`, `Algo`, `Mcp`), and per-`(Caller, AccountId)` state isolation |

---

## 2. Component Specifications & Phases

### Phase 1 — Modify, Trigger, Microstructure & Unit Correctness (`0021`)
1. **First-Class `RiskGate::check_modify(&mut self, resting: &RestingOrderSnapshot, req: &ModifyRequest, now: DateTime<Utc>)`**:
   - Compute `effective_qty = req.new_qty.unwrap_or(resting.open_qty)` and `effective_price = req.new_price.or(resting.limit_price).or(reference_price)` so price-only modifications (`new_qty: None`) cannot bypass `max_notional_per_order` (`src/engine.rs:1477-1480`).
2. **Stop Trigger & Microstructure Checks**:
   - Validate `trigger_price()` against scrip `PriceBand` for both `OrderType::StopLoss(trigger)` and `OrderType::StopLimit { trigger, limit }` (`src/engine.rs:1599`); enforce Buy `limit >= trigger` and Sell `limit <= trigger`; enforce instrument `lot_size` multiple and `tick_size` alignment inside `check_order` and `check_modify`.
3. **Concentration Scale Unification & `check_trade_plan` Inputs**:
   - Standardize all concentration gates (`engine.rs:2409`, `concentration_gate.rs:113`, `sizing_gate.rs:416`) on canonical `[0, 1]` `Decimal` fractions (rejecting values `> 1` in `RiskLimits::validate`), and accept explicit `atr: Option<Decimal>` and `adr_pct: Option<Decimal>` in `check_trade_plan` instead of passing `None, None` (`src/engine.rs:2507-2514`).

### Phase 2 — Margin Sufficiency, Scoped Kill Switches & Tenant Isolation (`0022`)
1. **Pure Margin & Liquidity Guards**:
   - Accept optional `MarginCheckContext { required: MarginBreakdown, available_cash: Money, pledged_collateral: Money, min_cash_ratio: Decimal, adv20_qty: Option<Quantity> }` in `RiskEngine` (enforcing SEBI 50:50 cash-to-collateral minimum, shortfall rejection, `% ADV` cap, and `RestrictedScripSet`).
2. **Scoped Kill Switches & Multi-Account Partitioning**:
   - Partition `daily_loss`, `order_history`, and OTR counters by `AccountId` while preserving global emergency halt; add `KillSwitchScope::{Global, Account(AccountId), Algo(AlgoId), Mcp}` to `RiskControl`.

### Verification
- Negative security/bypass tests + property tests in `tests/` (zero inline `#[cfg(test)]`), sub-15 µs latency benchmark preserved, `cargo fmt --check`, `cargo clippy --workspace --all-targets --profile prod -- -D warnings`, `make prod`.
