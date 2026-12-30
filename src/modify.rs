//! Resting-order snapshot and trading-spec types for the modify and lot/tick gates
//! (gap 0021). Pure data: zero I/O, zero clock.

use rust_decimal::Decimal;
use tantra_core::{AlgoId, InstrumentId, OrderSide, OrderType, Quantity};

use crate::error::RiskError;

/// What the caller knows about the resting order a modify targets.
///
/// The gate is position- and order-book-free; the caller (OMS) supplies this
/// so a price-only modify is notional-checked against the open quantity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestingOrderSnapshot {
    /// Instrument of the resting order.
    pub instrument: InstrumentId,
    /// Side of the resting order.
    pub side: OrderSide,
    /// Open (unfilled) quantity.
    pub open_qty: Quantity,
    /// Current order type with its limit and/or trigger prices.
    pub order_type: OrderType,
    /// Algo that owns the order.
    pub algo_id: AlgoId,
}

/// Per-instrument lot and tick reference data for the lot/tick gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TradingSpec {
    /// Quantity must be a whole multiple of this lot size.
    pub lot_size: Quantity,
    /// Limit and trigger prices must be multiples of this tick size.
    pub tick_size: Decimal,
}

impl TradingSpec {
    /// Build a spec; both `lot_size` and `tick_size` must be strictly positive.
    ///
    /// # Errors
    /// [`RiskError::InvalidConfiguration`] when either value is not positive.
    pub fn try_new(lot_size: Quantity, tick_size: Decimal) -> Result<Self, RiskError> {
        if !lot_size.is_positive() {
            return Err(RiskError::InvalidConfiguration(
                "lot_size must be > 0".to_string(),
            ));
        }
        if tick_size <= Decimal::ZERO {
            return Err(RiskError::InvalidConfiguration(
                "tick_size must be > 0".to_string(),
            ));
        }
        Ok(Self {
            lot_size,
            tick_size,
        })
    }
}
