# 0019 — Data-driven `RiskPolicy` and `RiskLimits::validate`

- **Severity**: medium
- **Source**: Remaining R2 item from retired `tantra-risk` plan `0003`

## Gap

1. `RiskLimits::is_valid(&self) -> bool` (`src/limits.rs`) is a boolean check not enforced by `RiskEngine::new`, and omits checks such as `max_quantity_per_order`, `max_daily_loss > 0`, concentration range, `max_mis_leverage > 0`, and `warning_threshold <= max_otr`.
2. OTR parameters (`src/otr.rs`) and freeze limits (`src/limits.rs`) are flat/hardcoded rather than loaded from a versioned, effective-dated `RiskPolicy { version, effective_from, source_circular, per_segment }`.

## Exit Criteria

- `RiskLimits::validate(&self) -> Result<(), RiskError>` and `RiskEngine::try_new` rejecting invalid limits fail-closed.
- Data-driven `RiskPolicy` with `effective_from` and `source_circular` metadata, plus proptests for `validate()`.
