# 0015 — Latency SLA is documented but not verified in CI; the allocation claim is false on the main path

**Status**: open
**Filed**: 2026-11-23 — workspace design review (root plan 0021) · **Kind**: deployment · **Severity**: medium
**Plan**: [0003](../plans/0003-design-review-2026-11.md)

## What's stubbed or hardcoded

- `src/metrics.rs:1-12` states p99.99 < 15 µs, 50k orders/s and "zero heap allocations".
- `src/engine.rs:~463` builds `String` trace ids, a `tracing::info_span!` and `format!` per call in `evaluate_core` (allocates); refusals allocate `String`s (`algo_id.to_string()`).
- `benches/risk_benchmarks.rs` uses Criterion with a constant `now`, no thresholds and no regression gate.
- `.github/workflows` at the workspace root has no risk job and `tantra-risk` has no `.github`; no CI covers the repo.
- No `cargo check --target wasm32-unknown-unknown` is run (see plan R1: `prometheus` and `Instant` prevent a clean wasm build).

## Why

The headline contract of the crate is unenforced: any change (including those proposed in 0006 (closed `9bfb3c2`) to [0014](0014-otr-accounting-order.md)) can silently regress latency. The allocation claim is false on the `check_order` / `check_decision` path, and span creation alone costs several microseconds.

## How to close it

1. DONE (unverified until pushed): `.github/workflows/ci.yml` runs fmt, clippy `-D warnings`, tests, and `cargo bench -- --save-baseline pr` with a `critcmp main pr --threshold 10` gate (main baseline cached).
2. DONE: `tests/alloc_free_fast_path_tests.rs` (counting `#[global_allocator]`, no dhat) asserts zero allocations over 1000 steady-state `check_order_fast` approve calls. Before the test used steady state, 12 allocations were observed: amortised `VecDeque` growth of the two OTR event buffers (algo + scrip) when events accumulate within the window; not a per-call allocation.
3. DONE: `evaluate_core` span and trace-id/traceparent strings are built only when `tracing::enabled!(INFO)`.
4. DONE: `src/metrics.rs` docs corrected; `check_order_fast` documented as the SLA path. Remaining: route REST and actors to it (other repos).
5. DONE (2026-12-07): `prometheus` is behind default-on feature `prometheus-metrics`; `EvalTimer` in `src/metrics.rs` owns the only `Instant` use (no clock when the feature is off). CI step `cargo check --target wasm32-unknown-unknown --lib --no-default-features --profile prod` is blocking; plus `--no-default-features --all-targets` check.

**Measured 2026-12-07** (`cargo bench --profile prod`, Criterion mean): `check_order` 3.9-4.1 us, `check_order_fast` 4.1 us, `otr_breach` 4.0 us (budget 15 us).
**Tail measured 2026-12-08** (`cargo bench -p tantra-risk --profile prod --bench latency_tail`, 1M individually timed steady-state `check_order_fast` approves via `Instant`, 10k warm-up, unpinned host): p50 5.727 us, p99 8.172 us, p99.9 18.648 us, p99.99 39.601 us, max 831.544 us.
**Pinned measurement 2026-12-09** (`TANTRA_LATENCY_TAIL_ENFORCE=0 taskset -c 0 cargo bench -p tantra-risk --profile prod --bench latency_tail` on AMD Ryzen 7 PRO 6850U, CPU 0 pinned without kernel `isolcpus`): p50 5.728 us, p99 7.613 us, p99.9 20.045 us, p99.99 31.918 us, max 95.963 us. CPU pinning reduced `max` nearly 9x (`831.5 -> 95.9 us`) and improved `p99.99` (`39.6 -> 31.9 us`), but `p99.9`/`p99.99` still exceed the 15 us budget on a non-isolated host (`TANTRA_LATENCY_TAIL_ENFORCE=0` required outside isolated hardware/profiling).

**Remaining**: CI workflow pushed and green; route REST/actors to `check_order_fast` (other repos); either profile/optimize the tail (>p99) or confirm p99.99 < 15 us on an isolated (`isolcpus`) host before removing `TANTRA_LATENCY_TAIL_ENFORCE=0` from CI.

**Verification**: the CI job itself (fmt, clippy `-D warnings`, `make check`, targeted tests with `--profile prod`, bench compare gate, wasm32 check); `tests/alloc_free_fast_path_tests.rs`.

## Related

- Root gap 0024 (no CI for 7 Rust repos), root plan 0023 (build/CI/release engineering); root plan 0019 P3.2 (pipelines), P1.4 (`Instant`).
- [0008](0008-bounded-rate-windows.md).
