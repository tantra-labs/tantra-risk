# Gap 0020 — Opt-In `NoAveragingDown` Tactical Pre-Trade Risk Guard

- **Status**: Open (2026-12-28)
- **Plan**: root [`0034`](../../../docs/plans/0034-livermore-market-key-and-pivotal-trading.md) (`0027` §4)
- **Target Scope**: `tantra-risk`

## Problem

Livermore's pyramiding discipline (and Qullamaggie swing rules) strictly forbid averaging down on a losing position. `tantra-risk` currently has no pre-trade check rejecting position-increasing orders when the existing position is underwater or the new entry price is worse than the prior tranche.

## Required Changes

1. Add an opt-in `NoAveragingDown` policy flag/rule in `tantra-risk` (scoped per strategy/book policy so passive SIP/rebalancers such as `EqualWeightLotSipRebalancer` are never blocked).
2. When enabled, reject orders that increase net position size while unrealized PnL is negative (or `price <= last_entry` for longs / `price >= last_entry` for shorts).
3. Add negative security/risk tests in `tests/`.

## Verification

- `make prod` and `cargo clippy --workspace --all-targets --profile prod -- -D warnings` pass.
