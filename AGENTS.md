# tantra-risk

**L1 Gate (Rust).** Sub-15 us pre-trade regulatory risk engine.

## Invariants
* `RiskEngine` is pure and synchronous (no async/network/disk); evaluation < 15 us.
* Checks: SEBI algo ID, OTR circuit breakers, scrip price bands (2/5/10/20%), single-order freeze limits, global and per-algo kill-switch / reduce-only.
* AI/strategy output can never bypass the gate; fail closed.
* Proptests for OTR edges, band boundaries, freeze bounds; benches via `cargo bench --profile prod`.

## Required skills & rules
* Skills: `simplify` and `code-review` (reviewing subagent, after non-trivial implementation).
* Rules (`.agents/rules/`, read when touching matching files): build-discipline (`--profile prod`, `make prod` before finishing), testing-and-verification (tests only in `tests/`), architecture-and-coupling, interface-first-and-modularity, coding-and-ddd.
* Always `gap-tracking` / `handoff-hygiene` when touching `docs/{gaps,plans}` or `HANDOFF.md`; `subagent-discipline` when delegating.
* Verify: `make -C tantra-risk check`, `make -C tantra-risk test`, `make -C tantra-risk prod`.
