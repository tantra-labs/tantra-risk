# HANDOFF — tantra-risk

**Status**: Wave 1 slice (root plan `0000`) 2026-12-07: gaps 0013, 0014, 0016 closed; 0009, 0011, 0012, 0015 partially done (see below). `make prod` green.
**Date**: 2026-12-07 · Repo: `tantra-risk` · Branch: `main`

## Phase / Slice Status

- Closed: 0016 `8053aab` (freeze_limits string keys), 0014 `8f6beeb` (commit-on-approve OTR, per-scrip halt, single `refuse()`), 0013 `578f926` (bounded metric labels).
- Partial: 0012 `074e835` (qualified exchange, `AmbiguousExchange`, typed registry errors; needs tantra-core `Decision` typing), 0009 `28eac02` (windowed OTR, shared `roll_session`; consumer migration pending), 0011 `de99133` (limit-breach resume, `on_refusal`; private fields pending), 0015 `bb53b80` (wasm32 clean via feature `prometheus-metrics`; bench mean ~4 µs; p99.99 + pushed CI pending).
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
- `check_order_fast` stays zero-allocation; bench ~3.7 µs per check (2026-11-27).

## Immediate Next Step

- **Consumer migration for breaking API** (needs user go-ahead, other repos): `otr_for_algo/otr_for_scrip(now)`, `is_breached/warning_ratio(now,&cfg)`, renamed `day_otr/day_order_operations` (tantra-runtime-actors `risk.rs`, runtime-strategy `dispatch_tests.rs:446`, tantra-ffi-py `risk.rs:277`); `resume_*_by` now `Result`; `RiskObserver::on_refusal(&RefusalRecord)`. Then close 0009, finish 0011 (private fields).
- 0015: histogram p99.99 bench; push CI. 0012: tantra-core `Decision::PlaceOrder` typed `InstrumentId`/`AlgoId`.

## Operating Invariants

- Canonical profile `prod`: `cargo build/check/test --profile prod`.
- Tests live in `tests/` parallel to `src/`; no in-file `#[test]` blocks.
- Zero-I/O domain purity: no `tokio`, no network/file I/O, no `Utc::now()` in `src/`.
- Zero floats: all notional, price-band, collar, loss, OTR calculations use `rust_decimal::Decimal`.
- Latency SLO: `p99.99 < 15µs` via zero-allocation `RiskEngine::check_order_fast`.
- `cargo fmt --check`, `make clippy`, `make test`, `make prod` green.
