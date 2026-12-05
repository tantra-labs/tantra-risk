# 0016 — `RiskLimits.freeze_limits` cannot be set from a config dict or JSON

**Status**: open

## What's stubbed or hardcoded

`RiskLimits.freeze_limits` is `HashMap<InstrumentId, Quantity>`. `InstrumentId` deserialises only from a struct (`InstrumentIdRaw`: exchange, symbol, token, isin), so a JSON/dict key such as `"NSE:RELIANCE"` fails with `invalid type: string "NSE:RELIANCE", expected struct InstrumentIdRaw`. `tantra-ffi` `RiskLimits.from_dict` and the risk golden generator therefore cannot carry freeze limits (see `tantra-ffi/docs/gaps/0006-python-fallback-parity-vectors.md`).

## Why

Freeze limits are one of the gate's checks and the only one with no Python/golden coverage. Config files cannot express them either.

## How to close it

Add a string-key serde (`"EXCHANGE:SYMBOL"`) for the `freeze_limits` map in `src/limits.rs` (e.g. `serde_with`-style helper module that round-trips through `InstrumentId`'s canonical string form), keeping the struct form accepted for back-compat. If `InstrumentId` should own a canonical string `FromStr`/`Display`, file that in `tantra-core` instead.

**Verification**: `tests/` round-trip of `RiskLimits` with `freeze_limits`; then re-add the freeze cases to `tantra-ffi` risk golden.
