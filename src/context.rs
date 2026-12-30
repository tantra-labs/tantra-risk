//! Caller-supplied pre-trade context (margin and liquidity) and scoped kill-switch
//! types (gap 0022 items 1-2). Pure data: zero I/O, zero clock.

use rust_decimal::Decimal;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tantra_core::{AccountId, AlgoId, MarginBreakdown, Money, Quantity};

/// Margin facts for one order, computed by the caller (margin engine and ledger).
///
/// The gate holds no account state; it only compares these supplied figures.
#[derive(Debug, Clone, PartialEq)]
pub struct MarginCheckContext {
    /// Margin the order would require.
    pub required: MarginBreakdown,
    /// Free cash available to the account.
    pub available_cash: Money,
    /// Pledged collateral value, already net of haircuts.
    pub pledged_collateral: Money,
    /// Minimum share of `required.final_required` that must be covered by cash
    /// (SEBI 50:50 cash:collateral rule is `0.5`). Must be in `[0, 1]`.
    pub min_cash_ratio: Decimal,
}

/// Liquidity facts for one order's instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LiquidityCheckContext {
    /// 20-day average daily volume in units; `None` when unavailable.
    pub adv20_qty: Option<Quantity>,
}

/// Optional caller-supplied context for [`crate::RiskEngine::check_order_with_context`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PreTradeContext {
    /// Margin sufficiency inputs; `None` skips the margin rules.
    pub margin: Option<MarginCheckContext>,
    /// Liquidity inputs; `None` skips the ADV participation rule.
    pub liquidity: Option<LiquidityCheckContext>,
}

/// Scope of an operator kill switch.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KillSwitchScope {
    /// Whole platform (the global halt).
    Global,
    /// Every order whose `client_id` maps to this account.
    Account(AccountId),
    /// One algo (the per-algo halt).
    Algo(AlgoId),
    /// The MCP tool surface; enforced through [`crate::RiskEngine::check_mcp_gate`].
    Mcp,
}
