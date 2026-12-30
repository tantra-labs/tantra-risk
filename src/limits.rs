//! Configurable risk limits for orders, notional values, and rates.

use rust_decimal::Decimal;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tantra_core::{InstrumentId, Quantity};

/// Default cap on distinct algo OTR trackers when `max_tracked_algos` is `None`.
pub const DEFAULT_MAX_TRACKED_ALGOS: u32 = 1_024;
/// Default cap on distinct scrip OTR trackers when `max_tracked_scrips` is `None`.
pub const DEFAULT_MAX_TRACKED_SCRIPS: u32 = 16_384;
/// Default cap on events per OTR tracker when `max_otr_events_per_tracker` is `None`.
pub const DEFAULT_MAX_OTR_EVENTS: u32 = 200_000;

/// String-key serde for `HashMap<InstrumentId, Quantity>` (`"EXCHANGE:SYMBOL"`).
mod freeze_limits_serde {
    use super::{HashMap, InstrumentId, Quantity};
    use serde::de::Error as _;
    use serde::ser::SerializeMap;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::str::FromStr;
    use tantra_core::Exchange;

    pub fn serialize<S: Serializer>(
        map: &HashMap<InstrumentId, Quantity>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let mut entries: Vec<(String, &Quantity)> =
            map.iter().map(|(k, v)| (k.to_string(), v)).collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = s.serialize_map(Some(entries.len()))?;
        for (k, v) in entries {
            out.serialize_entry(&k, v)?;
        }
        out.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<HashMap<InstrumentId, Quantity>, D::Error> {
        let raw = HashMap::<String, Quantity>::deserialize(d)?;
        raw.into_iter()
            .map(|(k, v)| {
                let (ex, sym) = k.split_once(':').ok_or_else(|| {
                    D::Error::custom(format!("freeze_limits key '{k}' must be EXCHANGE:SYMBOL"))
                })?;
                let exchange = Exchange::from_str(ex).map_err(D::Error::custom)?;
                let id = InstrumentId::try_new(exchange, sym).map_err(D::Error::custom)?;
                Ok((id, v))
            })
            .collect()
    }
}

/// Rate limit: maximum number of approved orders in an event-time window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OrderRateLimit {
    /// Maximum allowed orders in the window.
    pub max_orders: u32,
    /// Window duration in milliseconds.
    pub window_ms: u64,
}

/// How the engine treats missing or stale reference data (bands, freeze limits, equity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RiskStrictness {
    /// Live default: a configured rule whose reference data is missing or stale
    /// refuses the order instead of being skipped.
    #[default]
    FailClosed,
    /// Opt-in for research, backtest, and paper trading: rules whose reference
    /// data is missing are skipped (pre-gap-0006 behaviour). Never use live.
    Permissive,
}

impl RiskStrictness {
    /// `true` for [`RiskStrictness::FailClosed`].
    pub const fn is_fail_closed(&self) -> bool {
        matches!(self, Self::FailClosed)
    }
}

/// Hard risk limits applied synchronously to all outgoing orders and decisions.
///
/// This struct merges rules from `tantra-ledger::RiskLimits` (deprecated)
/// with the canonical tantra-risk risk limit schema.
///
/// Legacy fields from `tantra-ledger` (mapped during Phase 1.2):
/// - `max_notional` (f64, per-order notional ceiling) → `max_notional_per_order` (Decimal)
/// - `max_participation` (f64, fraction of ADV) → `max_quantity_per_order` (Quantity)
/// - `order_rate` (OrderRateLimit) → `order_rate_limit` (OrderRateLimit)
/// - `stale_after_ms` (u64, feed staleness) → tracked via separate circuit breaker
///
/// New tantra-risk fields:
/// - `max_daily_loss` (Decimal, daily cumulative loss limit)
/// - `price_collar_bps` (u32, market order deviation collar in basis points)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
pub struct RiskLimits {
    /// Maximum notional value (in INR) permitted per single order.
    /// `None` = no notional rule; `Some` must be finite and `> 0`.
    #[serde(
        default,
        alias = "max_notional",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_notional_per_order: Option<Decimal>,

    /// Maximum quantity permitted per single order.
    #[serde(
        default,
        alias = "max_quantity",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_quantity_per_order: Option<Quantity>,

    /// Maximum allowable daily cumulative loss (in INR).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_daily_loss: Option<Decimal>,

    /// Maximum daily loss (INR) per algo; a breach halts only that algo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_daily_loss_per_algo: Option<Decimal>,

    /// Global order rate limit across the platform.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_rate_limit: Option<OrderRateLimit>,

    /// Allowed market order deviation collar in basis points (1 bp = 0.01%).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_collar_bps: Option<u32>,

    /// Per-scrip freeze limits (exchange single-order quantity ceilings).
    /// Maps instrument to maximum allowed quantity per single order.
    /// Examples: NIFTY → 1,800, BANKNIFTY → 900.
    ///
    /// Serialised as a JSON object keyed by `"EXCHANGE:SYMBOL"` (gap 0016).
    #[serde(
        default,
        skip_serializing_if = "HashMap::is_empty",
        with = "freeze_limits_serde"
    )]
    #[schemars(with = "HashMap<String, Quantity>")]
    pub freeze_limits: HashMap<InstrumentId, Quantity>,

    /// Maximum single-scrip position concentration as a percentage of total
    /// portfolio equity (e.g., 10.0 means max 10% in any one scrip).
    ///
    /// Deprecated percent form: read as `pct / 100`. Prefer
    /// [`Self::max_position_concentration`]; if both are set they must agree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_position_concentration_pct: Option<Decimal>,

    /// Maximum single-scrip position concentration as a fraction of total
    /// portfolio equity: `0 < x <= 1`, e.g. `0.10` = 10%. Same scale as the
    /// concentration and sizing gates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_position_concentration: Option<Decimal>,

    /// Maximum gross leverage for intraday (MIS) products.
    /// E.g., 5.0 means max 5x leverage on gross exposure vs equity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mis_leverage: Option<Decimal>,

    /// Missing-reference-data policy. Defaults to fail-closed.
    #[serde(default, skip_serializing_if = "RiskStrictness::is_fail_closed")]
    pub strictness: RiskStrictness,

    /// Maximum age in milliseconds of a price band's `as_of` relative to the
    /// evaluation time (fail-closed only). `None` = no staleness rule;
    /// `Some(0)` is invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_reference_age_ms: Option<u64>,

    /// Maximum distinct algo OTR trackers. `None` = [`DEFAULT_MAX_TRACKED_ALGOS`];
    /// `Some(0)` is invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tracked_algos: Option<u32>,

    /// Maximum distinct scrip OTR trackers. `None` = [`DEFAULT_MAX_TRACKED_SCRIPS`];
    /// `Some(0)` is invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tracked_scrips: Option<u32>,

    /// Maximum events held per OTR tracker. `None` = [`DEFAULT_MAX_OTR_EVENTS`];
    /// `Some(0)` is invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_otr_events_per_tracker: Option<u32>,

    /// Maximum order quantity as a fraction of the 20-day ADV, `0 < x <= 1`
    /// (applied by `check_order_with_context`). `None` = no participation rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_adv_participation: Option<Decimal>,

    /// Daily realized loss cap (INR, `> 0`) per account (`OrderRequest::client_id`),
    /// additive to the global and per-algo caps. A breach refuses that account's
    /// non-reducing placements only. `None` = no per-account loss rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_daily_loss_per_account: Option<Decimal>,

    /// Order-rate limit applied per account (`OrderRequest::client_id`), additive to
    /// the global [`Self::order_rate_limit`]. `None` = no per-account rate rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_rate_limit_per_account: Option<OrderRateLimit>,
}

impl RiskLimits {
    /// Validate structural limits sanity.
    pub fn is_valid(&self) -> bool {
        if self.max_reference_age_ms == Some(0) {
            return false;
        }
        if self.max_tracked_algos == Some(0)
            || self.max_tracked_scrips == Some(0)
            || self.max_otr_events_per_tracker == Some(0)
        {
            return false;
        }
        if let Some(l) = self.max_daily_loss_per_algo {
            if l <= Decimal::ZERO {
                return false;
            }
        }
        if let Some(l) = self.max_daily_loss_per_account {
            if l <= Decimal::ZERO {
                return false;
            }
        }
        if let Some(rate) = self.order_rate_limit_per_account {
            if rate.max_orders == 0 || rate.window_ms == 0 {
                return false;
            }
        }
        if let Some(notional) = self.max_notional_per_order {
            if notional <= Decimal::ZERO {
                return false;
            }
        }
        if let Some(rate) = self.order_rate_limit {
            if rate.max_orders == 0 || rate.window_ms == 0 {
                return false;
            }
        }
        if let Some(collar) = self.price_collar_bps {
            if collar == 0 {
                return false;
            }
        }
        for qty in self.freeze_limits.values() {
            if !qty.is_positive() {
                return false;
            }
        }
        if let Some(f) = self.max_adv_participation {
            if f <= Decimal::ZERO || f > Decimal::ONE {
                return false;
            }
        }
        if let Some(f) = self.max_position_concentration {
            if f <= Decimal::ZERO || f > Decimal::ONE {
                return false;
            }
        }
        if let Some(p) = self.max_position_concentration_pct {
            if p <= Decimal::ZERO || p > Decimal::from(100) {
                return false;
            }
        }
        if let (Some(f), Some(p)) = (
            self.max_position_concentration,
            self.max_position_concentration_pct,
        ) {
            if f != p / Decimal::from(100) {
                return false;
            }
        }
        true
    }

    /// Effective single-scrip concentration cap as a fraction of equity:
    /// the fraction field, else the deprecated percent field divided by 100.
    pub fn effective_position_concentration(&self) -> Option<Decimal> {
        self.max_position_concentration.or_else(|| {
            self.max_position_concentration_pct
                .map(|p| p / Decimal::from(100))
        })
    }
}
