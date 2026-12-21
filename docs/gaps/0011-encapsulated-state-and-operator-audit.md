# 0011 — All `RiskEngine` state is `pub` and mutable; resume has no authorisation or audit record

**Status**: open
**Filed**: 2026-11-23 — workspace design review (root plan 0021) · **Kind**: design-flaw · **Severity**: medium
**Plan**: [0003](../plans/0003-design-review-2026-11.md)

## What's stubbed or hardcoded

- `src/engine.rs:~32-60`: every field (`global_state`, `algo_states`, `limits`, `price_bands`, `refusal_counts`, `order_history`, `daily_loss`) is `pub`.
- `resume_global(&mut self)` (`src/engine.rs:~124`) and `resume_algo` take no actor identity and emit only a `tracing::info!`.
- `src/algo_registry.rs:~38-62`: `register` / `reactivate` / `unregister` are likewise unauthenticated.
- Only `halt_*` carry a timestamp; `resume_*` cannot be audited with a time.
- `src/engine.rs:~237` `record_refusal` only increments `refusal_counts: HashMap<String, u64>`; the refusal reason is not stored, returned to a sink or timestamped, and hot-path refusals do not log the algo id or instrument.
- The mapping from `RiskRefusal` to a structured breach record is done outside the gate and only on some paths (REST `orders.rs` `check_risk`, `RiskActor`; `tantra-runtime-persistence/src/messages.rs:12`). Callers of `check_order_fast` or the FFI leave no audit record.

## Why

Any holder of `&mut RiskEngine` (including strategy-adjacent code such as `tantra-agent-mcp/src/tools.rs:1102` and the FFI Python `resume_global`) can clear a daily-loss kill switch or zero `daily_loss`. SEBI requires kill-switch actions and refusals to be auditable and retained; in-memory counters die with the process.

## How to close it

1. Make engine fields private with read accessors.
2. Change to `resume_global(operator: OperatorId, now) -> StateChange` and equivalents for algo resume and registry mutation; `StateChange` is an audit record (who, when, from, to, reason).
3. Split a privileged `RiskControl` trait from a check-only `RiskGate` trait so strategies are handed only `&dyn RiskGate`.
4. Require a stricter resume path for states auto-halted by a limit breach.
5. Emit a structured verdict record (`decision_id`, `algo_id`, `instrument`, `rule`, `inputs_digest`, `now`) and state-transition events to the injected observer (plan R1); the runtime appends them to the hash-chained audit WAL. Observer calls must be zero-cost with the no-op observer to protect the sub-15 µs path.

**Verification**: negative tests in `tests/` (strategy-facing handle cannot resume; resume without operator is a compile error); golden JSON vectors for verdict and `StateChange` records; `cargo clippy --all-targets -- -D warnings`, `cargo test -p tantra-risk --profile prod`.

## Progress (additive part landed; status stays open)

**Done** (`src/audit.rs`, `src/engine.rs`, `tests/audit_and_gate_tests.rs`):
- Item 1 (partial): read accessors `global_state()`, `algo_state()`, `limits()`, `daily_loss()`, `order_history_len()`, `refusal_counts()`. Fields remain `pub`.
- Item 2 (additive): `OperatorId`, `StateChange`, `StateScope`; `resume_global_by`, `resume_algo_by`, `resume_limit_halts_by`, `register_algo_by`, `suspend_algo_by`, `reactivate_algo_by`, `unregister_algo_by`, each `(operator, ..., now) -> StateChange`. Unaudited originals kept and documented as deprecated in spirit.
- Item 3: `RiskGate` (check_order / check_order_fast / check_decision) and `RiskControl: RiskGate`, both implemented for `RiskEngine`, object-safe.
- Item 5 (partial): `RiskObserver` + `RiskEngine::with_observer`. Wired: `on_state_change` for every `*_by` method only (not for unaudited methods or `halt_*`). `on_refusal` is declared but NOT wired: `record_refusal` has no `now` and there is no single choke point carrying one.
- Tracker caps: `record_fill`, `record_cancellation(_for_scrip)` no longer create trackers beyond `max_tracked_algos/scrips` (record dropped, `tracing::warn!`).

**Done 2026-12-07**: item 4 (`resume_global_by`/`resume_algo_by` return `Result<StateChange, ResumeError>` and refuse LimitBreach halts; `resume_limit_halts_by` is the privileged path), item 5 rest (`RiskObserver::on_refusal(&RefusalRecord)` wired through the single `refuse()` choke point, zero-cost without an observer; `halt_*`/auto-halts emit `StateChange` with `system:*` operator). Tests `tests/refusal_observer_tests.rs`, `tests/audit_and_gate_tests.rs`.

**Remaining**:
- Make fields private and remove the unaudited `resume_*`/registry methods (breaking; migrate tantra-runtime, tantra-agent-mcp `tools.rs`, tantra-ffi first).
- Verdict record fields `decision_id`, `inputs_digest` (need upstream decision ids, tantra-core). `RefusalRecord.now` is `None` for clock-less checks (`check_position_concentration`, `check_mis_leverage`, `check_stop_update`, options/concentration gates).

- `set_reduce_only` replaces an operator halt without a record; the trading-state route of `tantra-runtime` (`state.rs`) uses it. Needs an audited `set_reduce_only_by`.
- Found 2026-12-21: `scrip_halts` (per-scrip order-to-trade halts) are not in `RiskSnapshot`, so a restart drops them. The scrip trackers are restored, so a scrip still over the ratio halts again on its next order.

## Related

- Root gap 0023 (tamper-evident audit trail unification); `tantra-exec/docs/gaps/0009-audit-wal-integrity.md`.
- Closed 0007 (`3408d9d`), 0010 (closed).
