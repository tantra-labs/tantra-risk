# Plans Index — `tantra-risk`

Per workspace rule `.agents/rules/gap-tracking.md`:
- Gaps are individual features (`docs/gaps/XXXX-*.md`).
- Plans are collections of gaps (`docs/plans/XXXX-*.md`).
- When implemented, plan documents are cleaned up from `docs/plans/` and recorded in this index.

## Active Plans

| # | Title | Target Scope | Gaps | Status |
|---|-------|--------------|------|--------|
| [0005](0005-pre-trade-modify-trigger-margin-and-tenant-risk-api.md) | Pre-Trade Modify, Stop-Trigger, Margin, Scoped Kill-Switch, and Multi-Tenant Risk API | `tantra-risk` (`engine`, `audit`, `concentration_gate`, `sizing_gate`) | `0021`, `0022` | Proposed (2026-12-30; root plan `0037`) |

## Implemented Plans

Implemented, retired and superseded plans are not listed here. Their records (closing commits, follow-ups) live in git history: `git log -p -- docs/plans/README.md`. Numbers used so far, never reused: 0001, 0002, 0003, 0004.
