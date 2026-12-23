# 0018 — Leftovers of the operator-audit work (gap 0011)

**Status**: open
**Filed**: 2026-12-22 — closing gap 0011 (root plan 0027 step 6) · **Kind**: design-flaw · **Severity**: low
**Plan**: root [`0027`](../../../docs/plans/0027-backlog-burn-down.md) step 6

## What's missing

- `scrip_halts` (per-scrip order-to-trade halts) are not in `RiskSnapshot`, so a restart drops them. The scrip trackers are restored, so a scrip still over the ratio halts again on its next order. Needs a `RISK_SNAPSHOT_VERSION` bump.
- `RefusalRecord.now` is `None` for the gate methods that take no clock (`check_position_concentration`, `check_mis_leverage`, `check_stop_update`, `check_options_suitability`, `check_portfolio_concentration`).
- Configuration setters `set_limits`, `set_freeze_limit` and `set_otr_config` leave no audit record, yet `set_limits` can remove `max_daily_loss`. They are configuration, not halt state, so gap 0011 left them out; an operator-attributed form would close it.
- No test shows `resume_limit_halts_by` clearing scrip halts or `resume_scrip_by` on a halted scrip: the only way to create a scrip halt is the order-to-trade path (`src/engine.rs`, OTR evaluation), which the test would have to drive.
- Found in review (2026-12-23): `roll_session(day)` (also on `SharedRiskEngine`) lifts limit halts through the internal `resume_limit_halts` with no `StateChange`, even with an observer installed; `roll_to(now)` should be checked the same way. `clear_market_circuit` lifts the index-circuit halt unaudited (an exchange event, not an operator one). No caller outside `tantra-risk` today.
- No compile-fail test that a strategy-facing `&mut dyn RiskGate` cannot resume (true by construction: the trait has no such method). Would need `trybuild` as a dev-dependency.

## Already tracked elsewhere

- `decision_id` and `inputs_digest` on refusal records: gap 0012 (typed decisions, root plan 0027 steps 9–10).
- `StateChange` records reach only `tracing` in `tantra-runtime`; the hash-chained audit sink is root plan 0027 step 19 (`tantra-runtime` 0033, root 0023).

**Verification**: tests in `tests/`; `cargo clippy --workspace --all-targets --profile prod -- -D warnings`; `cargo test --workspace --profile prod`.
