# HANDOFF — tantra-risk

**Status** (2026-12-30): plan 0005 closed; two open gaps (`0015` latency CI gate, `0019` data-driven `RiskPolicy` + `RiskLimits::validate`). Engine state is private, keyed on `AlgoId`, and every resume names an operator.
**Repo**: `tantra-risk` · **Branch**: `main`

## Phase / Slice Status

- **Open**: `0015` (confirm `p99.99 < 15 µs` on an isolated `isolcpus` host and gate it in CI), `0019` (data-driven `RiskPolicy`, `RiskLimits::validate`).
- **Done 2026-12-30 (plan 0005, root plan 0037)**: `check_modify` on a `RestingOrderSnapshot` (price-only modifies are notional-checked; foreign algo refused), stop-trigger band/side checks, collar only on `Market`, `TradingSpec` lot/tick gate, fraction `max_position_concentration` (legacy `_pct` read as pct/100), ATR/ADR `check_trade_plan` inputs (`a5112fe`, gap 0021); `check_order_with_context` margin (SEBI 50:50) + ADV, restricted scrips, `KillSwitchScope::{Global, Account, Algo, Mcp}` persisted in the snapshot (`0d47093`); per-account daily loss + order rate, fail closed past the tracked-account cap (`c6d1693`, gap 0022). Runtime wiring is tantra-runtime gap 0080 item 3. Account halts do not reach modifies (`RestingOrderSnapshot`/`ModifyRequest` carry no account). Account kill switch also blocks reducing orders (operator-halt semantics).
- Done (git history): `AlgoId` keying (`f96fa95`, gap 0012), private state + audited resume (`13804f3`, gap 0011), gaps 0013/0014/0016/0018.

## Decisions & Discoveries

- **Engine API**: fields are private; change limits with `set_limits` / `set_freeze_limit` / `set_otr_config`. Resume and registry changes exist only as `*_by(&OperatorId, .., now)` returning a `StateChange`. `resume_global_by` / `resume_algo_by` refuse limit halts; `resume_limit_halts_by` lifts them. `OperatorId::service("name")` for composition roots and tests. Tests seed state through `RiskSnapshot` + `restore_restrictive` (`tests/support`).
- **Clock**: every check and `record_pnl(algo, pnl, now)` call `roll_to(now)` first, so `now` must be the host's clock, never a quote's or broker's time (a future time clears today's losses).
- **Halt causes**: `Operator` survives the day change; `LimitBreach` (OTR) and `DailyLoss` do not. Only `DailyLoss` lets `check_order_reducing` through. After restart: `RiskSnapshot::scope_at(now)`, `restore_restrictive`, then `restore_daily_loss` with today's losses from the fill log.
- **FailClosed is scoped** (user decision 2026-11-27): only rules that need data demand it (collar/notional market orders need a band, NFO/MCX/CDS need a freeze entry, stale bands refused when `max_reference_age_ms` is set, concentration/leverage need `total_equity > 0`). A `--risk-config` TOML without `strictness` means FailClosed. Reference-data loader verification against real NSE data is `tantra-runtime` gap 0054.
- `check_decision`: qualified `EXCH:SYM` symbols use their own exchange; bare symbols configured under a non-NSE exchange are refused (`AmbiguousExchange`).
- Modify limits: price-only modifies are not notional-checked; exposure increase vs the resting order is the OMS's job; modifies don't count toward `order_rate_limit`. Reduce-only is position-free by design (`docs/design/code-reduce-only.md`).
- Plan 0004 gates are caller-fed (margin, fees, marks, classification, equity come from the L3 composition layer). Concentration weights are fractions of `total_equity`; breaches refuse only when the order raises that weight.
- `check_order_fast` stays zero-allocation (`tests/alloc_free_fast_path_tests.rs`); Criterion mean ~4 µs, `taskset -c 0` p99 `7.613 µs`, p99.99 `31.918 µs` (not yet under the SLO: gap 0015).

## Immediate Next Step

- `0015` needs an isolated host (operator); `0019` can go ahead any time.

## Operating Invariants

- Canonical profile `prod`: `cargo build/check/test --profile prod`.
- Tests live in `tests/` parallel to `src/`; no in-file `#[test]` blocks.
- Zero-I/O domain purity: no `tokio`, no network/file I/O, no `Utc::now()` in `src/`.
- Zero floats: all notional, price-band, collar, loss, OTR calculations use `rust_decimal::Decimal`.
- Latency SLO: `p99.99 < 15µs` via zero-allocation `RiskEngine::check_order_fast`.
- `cargo fmt --check`, `make clippy`, `make test`, `make prod` green.
