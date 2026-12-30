//! Local L1/L2 book maintained from injected or live depth ticks.

use trolly_strategy::{DepthUpdate, PriceLevel};

/// Top-of-book plus the levels last applied from a depth tick.
#[derive(Debug, Clone, Default)]
pub struct LocalBook {
    pub symbol: String,
    pub best_bid: Option<f64>,
    pub best_ask: Option<f64>,
    pub bids: Vec<(f64, f64)>,
    pub asks: Vec<(f64, f64)>,
    pub update_id: Option<u64>,
}

impl LocalBook {
    pub fn new(symbol: impl Into<String>) -> Self {
        Self {
            symbol: symbol.into(),
            ..Self::default()
        }
    }

    /// Replace displayed levels with this tick (snapshot or bookTicker).
    pub fn update_from_depth(&mut self, depth: &DepthUpdate) {
        if !depth.symbol.is_empty() {
            self.symbol = depth.symbol.clone();
        }
        self.bids = parse_levels(&depth.bids);
        self.asks = parse_levels(&depth.asks);
        self.best_bid = self.bids.first().map(|(px, _)| *px).filter(|px| *px > 0.0);
        self.best_ask = self.asks.first().map(|(px, _)| *px).filter(|px| *px > 0.0);
        self.update_id = depth.update_id;
    }

    pub fn mid(&self) -> Option<f64> {
        match (self.best_bid, self.best_ask) {
            (Some(bid), Some(ask)) if bid > 0.0 && ask > 0.0 => Some((bid + ask) / 2.0),
            _ => None,
        }
    }

    pub fn half_spread(&self) -> Option<f64> {
        match (self.best_bid, self.best_ask) {
            (Some(bid), Some(ask)) if ask > bid => Some((ask - bid) / 2.0),
            _ => None,
        }
    }

    /// Buy fills at the best ask; sell fills at the best bid. Falls back to
    /// mid ± half-spread when only one side is present.
    pub fn fill_price(&self, is_buy: bool) -> Option<f64> {
        if is_buy {
            self.best_ask.or_else(|| {
                let mid = self.mid()?;
                Some(mid + self.half_spread().unwrap_or(0.0))
            })
        } else {
            self.best_bid.or_else(|| {
                let mid = self.mid()?;
                Some(mid - self.half_spread().unwrap_or(0.0))
            })
        }
    }
}

fn parse_levels(levels: &[PriceLevel]) -> Vec<(f64, f64)> {
    levels
        .iter()
        .filter_map(|level| {
            let px: f64 = level.price.parse().ok()?;
            let qty: f64 = level.qty.parse().ok()?;
            if px > 0.0 && qty > 0.0 {
                Some((px, qty))
            } else {
                None
            }
        })
        .collect()
}
