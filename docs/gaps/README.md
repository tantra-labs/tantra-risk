# Gaps Index — `tantra-risk`

Per workspace rule `.agents/rules/gap-tracking.md`:

- Gaps are individual missing features / declared-but-unenforced controls / stubs
  (`docs/gaps/XXXX-*.md`).
- Plans are collections of gaps (`docs/plans/XXXX-*.md`).
- When implemented and verified, a gap document is removed from this index and its number
  added to the Closed Gaps list below (details stay in the closing commit).

This directory was created when the former `docs/roadmap/` was dismantled: completed
milestones moved to `docs/design/implementation-record.md` and the file mapping to
`docs/design/code-migration-map.md`; remaining declared-but-unenforced items were filed here
as gaps. Every gap below was verified against `src/` on the filing date (2026-11-12).

## Open Gaps

| # | Title | Severity | Status | Plan |
|---|-------|----------|--------|------|
| [0015](0015-latency-sla-ci-gate.md) | Latency SLA and allocation claim not verified in CI | Medium | open | [0003](../plans/0003-design-review-2026-11.md) |
| [0019](0019-data-driven-risk-policy-and-limits-validation.md) | Data-driven `RiskPolicy` and `RiskLimits::validate` | Medium | open (2026-12-26) | root [0027](../../../docs/plans/0027-backlog-burn-down.md) §4 |
| [0020](0020-no-averaging-down-tactical-guard.md) | Opt-in `NoAveragingDown` tactical pre-trade risk guard | Medium | open (2026-12-28) | root [0034](../../../docs/plans/0034-livermore-market-key-and-pivotal-trading.md) (`0027` §4) |
| [0021](0021-modify-notional-bypass-and-stop-trigger-price-band-gap.md) | Price-only `ModifyOrder` notional bypass, `StopLoss` trigger `PriceBand` gap, and concentration unit mismatch | High | open (2026-12-30) | [0005](../plans/0005-pre-trade-modify-trigger-margin-and-tenant-risk-api.md) (root `0037`) |
| [0022](0022-margin-budget-port-scoped-kill-switch-and-tenant-isolation.md) | Pre-trade margin/collateral gate, `% ADV`/restricted-list checks, scoped kill switches, and tenant isolation | High | open (2026-12-30) | [0005](../plans/0005-pre-trade-modify-trigger-margin-and-tenant-risk-api.md) (root `0037`) |

## Closed Gaps

Closed and merged gaps are not listed here. Their records (closing commits, follow-ups) live in git history: `git log -p -- docs/gaps/README.md`. Numbers used so far, never reused: 0001, 0002, 0003, 0004, 0005, 0006, 0007, 0008, 0009, 0010, 0011, 0012, 0013, 0014, 0016, 0017, 0018.
