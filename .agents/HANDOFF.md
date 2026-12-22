# HANDOFF — tantra-risk

**Status**: engine state is private and every resume or registry change names an operator (`13804f3`, gap `0011` closed). Open: `0012` (waits for typed decisions), `0015` (latency, needs an isolated host), `0018` (leftovers of 0011).
**Date**: 2026-12-22 · Repo: `tantra-risk` · Branch: `main`

## Private engine state, audited resume (2026-12-22)

- `RiskEngine` fields are private (`pub(crate)` where `snapshot.rs` reads them); read through accessors, change limits with `set_limits` / `set_freeze_limit` / `set_otr_config`.
- Resume and registry changes exist only as `*_by(&OperatorId, .., now)` and return a `StateChange`. `resume_global_by` / `resume_algo_by` refuse limit halts; `resume_limit_halts_by` lifts them (and scrip halts). `set_reduce_only_by` under a limit halt keeps the halt and records reduce-only for when it lifts. `OperatorId::service("name")` for composition roots and tests.
- Tests seed state through `RiskSnapshot` + `restore_restrictive` (`tests/support`).

## Day rollover and halt causes (2026-12-21)

- Every check and `record_pnl(algo, pnl, now)` call `roll_to(now)` first, so `now` must be the host's clock, never a quote's or a broker's time: a future time would clear today's losses.
- `HaltCause`: `Operator` survives the day change; `LimitBreach` (order-to-trade ratio) and `DailyLoss` do not. Only `DailyLoss` lets `check_order_reducing` through.
- After a restart: `RiskSnapshot::scope_at(now)`, `restore_restrictive`, then `restore_daily_loss` with today's losses from the fill log.
- Hosts report losses under `tantra-runtime` plan 0017 phase B (open).

## Phase / Slice Status

- Closed: 0016 `8053aab` (freeze_limits string keys), 0014 `8f6beeb` (commit-on-approve OTR, per-scrip halt, single `refuse()`), 0013 `578f926` (bounded metric labels).
- Partial: 0012 `074e835` (qualified exchange, `AmbiguousExchange`, typed registry errors; needs `tantra-core` `0018` `Decision` typing), 0015 `bb53b80` (wasm32 clean via feature `prometheus-metrics`; bench mean ~4 µs; `taskset -c 0` pinned desktop `p99 = 7.613 µs`, `p99.99 = 31.918 µs > 15 µs` — isolated host / tail optimization + pushed CI pending).
- Earlier: gaps 0006/0007, plan 0004 gates, plan 0002.

## Decisions & Discoveries

- FailClosed is **scoped** (user decision 2026-11-27): only rules that need data demand it —
  collar/notional market orders need a band, NFO/MCX/CDS need a freeze entry, stale/unstamped bands are
  refused when `max_reference_age_ms` is set, concentration/leverage need `total_equity > 0`. A limit
  order with no band and no such rule still passes.
- Downstream: tantra-runtime's paper REST gate and backtest executor run `Permissive` explicitly until a
  band/freeze loader exists (tantra-runtime gap 0039). A `--risk-config` TOML without `strictness`
  means FailClosed.
- `check_decision`: qualified `EXCH:SYM` symbols use their own exchange; bare symbols configured under a non-NSE exchange are refused (`AmbiguousExchange`).
- Modify limits (position-free gate): price-only modifies are not notional-checked and exposure increase vs
  the resting order is not detected (upstream OMS owns that); modifies don't count toward `order_rate_limit`.
- Reduce-only is position-free by design (close-long approximation); see `docs/design/code-reduce-only.md`.
- Plan 0004 gates are caller-fed, not wired into `check_order`: margin (tantra-exec `estimate_basket_margin`),
  fees (tantra-market `FeeSchedulePort`), marks, sector/underlying classification and equity come from the
  L3 composition layer (tantra-runtime plan 0014 / tantra-agent plan 0022). Concentration weights are fractions
  of `total_equity`; breaches refuse only when the order raises that weight.
- `check_order_fast` stays zero-allocation (`tests/alloc_free_fast_path_tests.rs`); Criterion mean ~4 µs, `taskset -c 0` p99 `7.613 µs`, p99.99 `31.918 µs`.

## Immediate Next Step

- 0018: leftovers of 0011 (scrip halts in snapshots, clock-less refusal records, audited config setters); root plan 0027 step 6.
- 0015: confirm/optimize `p99.99 < 15 µs` on an isolated (`isolcpus`) host and push CI. 0012: `tantra-core` `0018` (`Decision::PlaceOrder` typed `InstrumentId`/`AlgoId`).

## Operating Invariants

- Canonical profile `prod`: `cargo build/check/test --profile prod`.
- Tests live in `tests/` parallel to `src/`; no in-file `#[test]` blocks.
- Zero-I/O domain purity: no `tokio`, no network/file I/O, no `Utc::now()` in `src/`.
- Zero floats: all notional, price-band, collar, loss, OTR calculations use `rust_decimal::Decimal`.
- Latency SLO: `p99.99 < 15µs` via zero-allocation `RiskEngine::check_order_fast`.
- `cargo fmt --check`, `make clippy`, `make test`, `make prod` green.
