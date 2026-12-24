# 0012 — `check_decision` hardcodes `Exchange::Nse` and uses unvalidated stringly-typed algo and instrument identity

**Status**: open (partial; awaits consumers)
**Done (2026-12-24)**: item 1 — schema v22 (tantra-core plan 0008, core `5d0336f`): `PlaceOrder` carries `instrument: InstrumentId` and every decision `algo_id` is a checked `AlgoId`; `check_decision` uses the decision's instrument (the bare-symbol ambiguity scan and `resolve_place_order_instrument` are gone; legacy bare `symbol` payloads read as NSE in core; `AmbiguousExchange` is no longer produced). **Still open (root plan 0027 step 10)**: item 3 rest (re-key engine, registry and trackers on `AlgoId`) and item 4 (interning).
**Done (2026-12-08)**: tantra-core `2201db6` added, additively and with no wire/schema change (stays v21), `AlgoId::parse` / `AlgoId::FORMAT` (validated), `InstrumentId::parse_qualified` and `Decision::typed_algo_id`; `check_decision` now resolves qualified symbols via `InstrumentId::parse_qualified`. **Still open**: the wire change itself (`PlaceOrder` carrying a full `InstrumentId` instead of `symbol: String`, and `algo_id: AlgoId` fields) is a breaking struct-literal change for ledger/exec/runtime/ffi/agent consumers and is deferred until they migrate; re-keying engine/registry/trackers on `AlgoId` (item 3 rest) and item 4 interning follow it.
**Done (2026-12-07)**: item 2 — `check_decision` parses qualified `EXCHANGE:SYMBOL`, refuses bare symbols configured under a non-NSE exchange (or several) with `RiskRefusal::AmbiguousExchange`; item 3 partial — typed `AlgoRegistryError` replaces `Result<(), String>`. Tests `tests/decision_identity_tests.rs`. **Remaining**: item 1 (tantra-core `Decision::PlaceOrder` must carry a full `InstrumentId` and validated `AlgoId`; tantra-core plan 0006 R5), then re-key engine/registry/trackers on `AlgoId` (item 3 rest) and item 4 interning. Bare-symbol ambiguity scan is O(configured entries); add an exchange-keyed index if profiling shows cost.
**Filed**: 2026-11-23 — workspace design review (root plan 0021) · **Kind**: design-flaw · **Severity**: medium
**Plan**: [0003](../plans/0003-design-review-2026-11.md)

## What's stubbed or hardcoded

- `src/engine.rs:~376`: `InstrumentId::new(Exchange::Nse, symbol.clone())` for every `Decision::PlaceOrder`. Freeze and band maps are keyed by `InstrumentId`, so BSE / NFO / MCX decisions look up the wrong key and skip the exchange-specific rules of closed gap 0006 (`9bfb3c2`): e.g. an NFO decision keyed as NSE escapes the FailClosed F&O freeze-entry requirement.
- Algo ids are `String` keys everywhere (`src/engine.rs:36-48`, `src/algo_registry.rs:~22`).
- `AlgoIdRegistry::is_registered_and_active` returns `Result<(), String>` (the typed-error item is already tracked as root plan 0019 P3.3; listed here for context).
- `src/metrics.rs`: `algo_id` and `scrip` are Prometheus labels fed from request data (see [0013](README.md#closed-gaps)).

## Why

An AI decision for a non-NSE symbol, or a segment-qualified one, bypasses configured freeze limits and bands without any error. Free-form algo strings can be empty, mis-cased or arbitrarily long, and they key unbounded maps.

## How to close it

1. Provider change in `tantra-core`: require `Decision::PlaceOrder` to carry a full `InstrumentId`, and introduce a validated `AlgoId` newtype (tracked as tantra-core plan 0006 R5, stringly-typed ids).
2. Until that lands, refuse any `Decision::PlaceOrder` whose exchange is ambiguous rather than defaulting to NSE.
3. Re-key `RiskEngine` algo state, registry and trackers on `AlgoId`; return typed errors from the registry.
4. Interning or a fixed-size id keeps hash/compare cost unchanged so the sub-15 µs path is not regressed.

**Verification**: `tests/decision_identity_tests.rs` (BSE/NFO/MCX decision uses its own freeze and band entries; ambiguous exchange is refused; invalid `AlgoId` rejected at construction); proptest on `AlgoId` validation; `cargo clippy --all-targets -- -D warnings`, `cargo test -p tantra-risk --profile prod`.

## Related

- Provider repo: `tantra-core` (Decision shape, `AlgoId` newtype); tantra-core plan 0006 R5.
- Closed 0006 (`9bfb3c2`) and 0007 (`3408d9d`; `ModifyOrder` already uses the decision's own `InstrumentId`), [0013](README.md#closed-gaps).
