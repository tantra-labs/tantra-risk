# Gaps Index — `tantra-risk`

Per workspace rule `.agents/rules/gap-tracking.md`:

- Gaps are individual missing features / declared-but-unenforced controls / stubs
  (`docs/gaps/XXXX-*.md`).
- Plans are collections of gaps (`docs/plans/XXXX-*.md`).
- When implemented and verified, a gap document is removed from this index and recorded
  as Closed (with the closing commit/PR) in the table below.

This directory was created when the former `docs/roadmap/` was dismantled: completed
milestones moved to `docs/design/implementation-record.md` and the file mapping to
`docs/design/code-migration-map.md`; remaining declared-but-unenforced items were filed here
as gaps. Every gap below was verified against `src/` on the filing date (2026-11-12).

## Open Gaps

| # | Title | Severity | Status | Plan |
|---|-------|----------|--------|------|
| [0009](0009-trading-day-rollover.md) | No trading-day rollover; sticky global daily-loss halt | High | risk-side done; runtime/ffi migration pending | [0003](../plans/0003-design-review-2026-11.md) |
| [0011](0011-encapsulated-state-and-operator-audit.md) | `pub` mutable engine state; unaudited resume | Medium | partial (items 4, 5 done; private fields + removal of unaudited methods await consumer migration) | [0003](../plans/0003-design-review-2026-11.md) |
| [0012](0012-decision-exchange-and-algo-id-typing.md) | Hardcoded `Exchange::Nse`; stringly-typed algo and instrument identity | Medium | partial (item 2, registry errors, core `AlgoId::parse`/`parse_qualified` done; wire typing awaits consumer migration) | [0003](../plans/0003-design-review-2026-11.md) |
| [0015](0015-latency-sla-ci-gate.md) | Latency SLA and allocation claim not verified in CI | Medium | open | [0003](../plans/0003-design-review-2026-11.md) |

## Closed Gaps

| # | Title | Severity | Status | Closed In |
|---|-------|----------|--------|-----------|
| 0013 | Unbounded Prometheus label cardinality from `algo_id` / scrip | Medium | closed | Closed 2026-12-07: `metrics::algo_label` maps unregistered ids to `"unregistered"` (registry lookup, no allocation); scrip label capped at 64 distinct values then `"other"`; metric recorders take `&AlgoIdRegistry`. Tests `tests/metrics_cardinality_tests.rs`. Item 4 (observer contract) pending plan R1 observer port. Note: the scrip cap takes a brief `std::sync::Mutex` on the `check_order` gauge path only (not `check_order_fast`). |
| 0014 | Refused orders inflate OTR; scrip breach halts whole algo; slice ceil bug | Medium | closed | Closed 2026-12-07: pure checks run before OTR/rate commit in both pipelines, per-scrip halt (`ScripOtrBreached`) instead of algo halt, single `refuse()` entry (`record_refusal` now private; `check_position_concentration`/`check_mis_leverage` take `&mut self`), `suggest_freeze_slices` uses Decimal ceil. `check_trade_plan` keeps an unused `_now` for API stability. Tests `tests/otr_accounting_tests.rs`. `cargo bench` regression run still pending (gap 0015). |
| 0016 | `freeze_limits` cannot be set from a config dict / JSON | Medium | closed | Closed 2026-12-07 (`8053aab`): `"EXCHANGE:SYMBOL"` string-key serde in `src/limits.rs`; tests `tests/freeze_limits_serde_tests.rs`. Unblocks the freeze cases in tantra-ffi gap 0006. |
| 0008 | Unbounded `order_history`; O(n) OTR window scans; unbounded tracker maps | High | closed | Closed 2026-12-05 (pending): O(1) counter-based `window_otr`, `order_history` only with a rate limit, session reset hook (0009), tracker-map and per-tracker event caps (`RiskLimits::max_tracked_algos/scrips/max_otr_events_per_tracker`, defaults 1,024 / 16,384 / 200,000) refused fail-closed as `RiskRefusal::CapacityExceeded`. Sub-15 µs bench measurement stays with gap 0015. |
| 0010 | Per-process, multiplied risk state; kill switch not shared or persisted | High | closed | Closed 2026-12-03 — root ADR 0008: SharedRiskEngine + RiskSnapshot/restore_restrictive + RiskStatus + check_order_reducing (tantra-risk 04f1962, c0b6534); RiskGatedExecutor over the shared handle, legacy routers removed (tantra-exec 942df84); REST/chat/MCP share one engine, /trading-state is the engine kill switch, RiskSnapshotStore + boot restore + snapshotter + /health (tantra-runtime 6221dc3, afbb9e9); RiskActor/Supervisor/Dispatcher share it (tantra-runtime a0504f1, 0875db1). Latency SLA bench stays with gap 0015; trading-day rollover with 0009. |
| 0017 | Missing portfolio-level single-scrip and sector accumulation gate | High | closed | Closed 2026-11-28 (`191ee34`, plan 0004 Phase B): `src/concentration_gate.rs` `evaluate_concentration` over held positions + proposed signed exposures + `InstrumentClassification { sector, underlying }`; single-scrip, underlying (F&O delta notional nets with cash equity) and sector weights as fractions of `total_equity`, N_eff = 1/HHI for diversified plans; a breach is refused only when the order increases that weight (risk-reducing and full exits pass); fail-closed on missing sector (`ReferenceField::SectorClassification`) or equity <= 0. `RiskRefusal::{SingleScripConcentrationExceeded, UnderlyingExposureExceeded, SectorConcentrationExceeded, InsufficientDiversification}`, `RiskEngine::check_portfolio_concentration`. `ToolRiskHint::{LocalWrite, ExternalSideEffect}` + `McpToolAnnotations` for the unified ToolCatalog (registration: tantra-agent plan 0022). Tests `tests/concentration_gate_tests.rs` (11 incl. 2 proptests). |
| 0016 | Missing small-capital options lot, margin, and fee-drag suitability gate | High | closed | Closed 2026-11-28 (`86f765d`, plan 0004 Phase A): `src/options_suitability_gate.rs` `evaluate_options_suitability` → L0 `OptionsCapitalCheck`; lot cost / margin vs capital, undefined-risk shorts refused unless allowed, fee drag caps (150 bps of capital, 500 bps of premium), max loss <= 25% of capital, breakeven / IV 1σ ratio warn 1.25 / refuse 2.0; fail-closed on missing max loss or IV. `RiskEngine::check_options_suitability` (halt, reduce-only, `RiskRefusal::OptionsSuitabilityRefused`) is the shared entry point for research tools and F&O order staging; `check_order` does not call it (no capital context). Margin and fees are caller-supplied (tantra-exec `estimate_basket_margin`, tantra-market `FeeSchedulePort`). Tests `tests/options_suitability_gate_tests.rs` (13 incl. 2 proptests). |
| 0007 | `ModifyOrder` bypassed global halt, algo halt, registry and market-circuit checks | High | closed | Closed 2026-11-28 (`3408d9d`): `check_decision` `ModifyOrder` runs the placement gate state (halt, reduce-only, market circuit, algo halt, registry), OTR counted as a modification (`OtrTracker::record_order_modification` → `orders_modified`), band/staleness on `new_price`, max qty + freeze + notional on `new_qty` (FailClosed rules of 0006 apply), daily loss; no-op modify → `InvalidOrder`; cancels always allowed and `CancelOrder` records the scrip tracker. Limits (position-free gate): a price-only modify is not notional-checked and exposure increase vs the resting order is not detected (upstream OMS); modifies do not count toward `order_rate_limit`. Tests `tests/modify_order_tests.rs` (16 incl. proptest). |
| 0006 | Missing reference data failed open (no band / freeze / reference price / equity skipped the check) | High | closed | Closed 2026-11-28 (`9bfb3c2`): `RiskLimits::strictness` (`RiskStrictness::FailClosed` default, `Permissive` opt-in) + `max_reference_age_ms`; `RiskRefusal::{MissingReferenceData { instrument, field: ReferenceField }, StaleReferenceData}` for collar/notional market orders without a band, zero reference, NFO/MCX/CDS without a freeze entry, band without `as_of` or older than the max age, concentration/MIS leverage with `total_equity <= 0`; `RiskEngine::unconfigured()`; one shared allocation-free reference-rules helper for `check_order` and `check_order_fast` (bench ~3.7 µs unchanged). `PriceBand::as_of` added in tantra-core `b2cef47` (SCHEMA_VERSION 11). Runtime REST paper / backtest gates run `Permissive` explicitly pending the band/freeze loader, tantra-runtime gap 0039. Tests `tests/fail_closed_tests.rs` (13 incl. 2 proptests). |
| 0005 | No stop-protection (SL/TSL) risk validation — mandatory SL, SL-distance band, SL-within-collar, max-loss-per-strategy, TSL no-widening (Elephant Edge EE+) | High | closed | Closed 2026-11-17 (T12.6, `e9f8148`): `src/trade_plan_gate.rs` — `StopProtectionConfig` + `validate_trade_plan` (mandatory SL, `StopTooTight`/`StopTooWide` band vs ATR/ADR%, `StopOutsidePriceCollar`, `MaxLossExceeded`) + `validate_stop_update` (no-widening TSL on both sides); new `RiskRefusal` variants; `SizingRiskRefusal::{MaxWeightExceeded, MaxAdvParticipationExceeded}` + multi-currency (`Money.currency`) refusal formatting; `RiskEngine::check_trade_plan`/`check_stop_update` + `with_stop_protection`. Tests `trade_plan_gate_tests` (12) + `sizing_gate_weight_adv_tests` (7) + `trade_plan_gate_proptest` (2). |
| 0001 | Market-order price collar (`price_collar_bps`) declared but never enforced | Medium | closed | Commit `9a0bc59` (`feat(risk): enforce reduce-only, price collar, fast-path OTR parity, OTR windows (plan 0002)`) |
| 0002 | Reduce-only mode (`GlobalState::ReduceOnly`) not enforced by any check path | High | closed | Commit `9a0bc59` |
| 0003 | `check_order_fast` skips per-scrip OTR check, warning zone, and cooldown auto-resume | Medium | closed | Commit `9a0bc59` |
| 0004 | OTR window config knobs (`window_1min_ms` / `window_5min_ms`) never consulted | Low | closed | Commit `9a0bc59` |

## Verification

Each gap was filed only after grepping `src/` for the exact identifiers. There are no
`TODO` / `FIXME` / `stub` / `unimplemented` markers anywhere in `src/` (verified
2026-11-12); the gaps below are behavioral — declared configuration or API surface that no
check path actually enforces. All four behavioral gaps were closed 2026-11-13 under plan
0002 with TDD tests in `tests/plan0002_tests.rs`.
