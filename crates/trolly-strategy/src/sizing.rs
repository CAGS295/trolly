//! Gym-free continuous target-inventory delta sizer.
//!
//! Converts an already-filtered policy target `a_t ∈ [-1, 1]` into a
//! lot-rounded signed order delta against live plus in-flight inventory:
//!
//! ```text
//! delta_q = a_t * max_position_qty - (live_position + inflight_qty)
//! ```
//!
//! In-flight accounting is explicit: [`InventoryDeltaSizer::size`] does not
//! reserve on emit. Call [`InventoryDeltaSizer::reserve_inflight`] after
//! sending an order so a repeated `a_t` cannot duplicate it while the fill
//! is outstanding.

/// Converts continuous target inventory into a lot-rounded order delta.
///
/// `inflight_qty` is **signed**: positive for reserved buys, negative for
/// reserved sells. [`reserve_inflight`](Self::reserve_inflight) adds `qty`;
/// [`release_inflight`](Self::release_inflight) subtracts the same signed
/// value after a fill, cancel, or reject.
#[derive(Debug, Clone)]
pub struct InventoryDeltaSizer {
    max_position_qty: f64,
    step_size: f64,
    min_qty: f64,
    min_notional: f64,
    live_position: f64,
    inflight_qty: f64,
}

/// A lot-rounded order intent. `qty` is always non-negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizedOrder {
    Buy { qty: f64 },
    Sell { qty: f64 },
}

impl SizedOrder {
    /// Absolute (non-negative) order quantity.
    pub fn qty(self) -> f64 {
        match self {
            Self::Buy { qty } | Self::Sell { qty } => qty,
        }
    }

    /// Signed quantity: positive for buy, negative for sell.
    ///
    /// Pass this to [`InventoryDeltaSizer::reserve_inflight`] after emitting
    /// the order, and to [`InventoryDeltaSizer::release_inflight`] when the
    /// order leaves the in-flight set.
    pub fn signed_qty(self) -> f64 {
        match self {
            Self::Buy { qty } => qty,
            Self::Sell { qty } => -qty,
        }
    }
}

impl InventoryDeltaSizer {
    /// Construct a sizer with zero live and in-flight inventory.
    ///
    /// `step_size` must be positive for lot rounding; a non-positive value
    /// skips lot rounding (the raw delta is still gated by `min_qty` /
    /// `min_notional`). Non-positive `min_qty` or `min_notional` disables
    /// that gate.
    pub fn new(max_position_qty: f64, step_size: f64, min_qty: f64, min_notional: f64) -> Self {
        Self {
            max_position_qty,
            step_size,
            min_qty,
            min_notional,
            live_position: 0.0,
            inflight_qty: 0.0,
        }
    }

    /// Replace the reconciled live position (startup / fill / snapshot).
    ///
    /// Does not touch `inflight_qty`; pair with [`release_inflight`](Self::release_inflight)
    /// after a fill so the filled qty is not counted twice.
    pub fn sync_live_position(&mut self, live_position: f64) {
        self.live_position = live_position;
    }

    /// Add signed in-flight inventory (positive = buy, negative = sell).
    pub fn reserve_inflight(&mut self, qty: f64) {
        self.inflight_qty += qty;
    }

    /// Subtract previously reserved signed in-flight inventory.
    pub fn release_inflight(&mut self, qty: f64) {
        self.inflight_qty -= qty;
    }

    /// Last synced live position.
    pub fn live_position(&self) -> f64 {
        self.live_position
    }

    /// Signed in-flight inventory (positive = buy, negative = sell).
    pub fn inflight_qty(&self) -> f64 {
        self.inflight_qty
    }

    /// Live plus in-flight inventory used in the delta formula.
    pub fn effective_position(&self) -> f64 {
        self.live_position + self.inflight_qty
    }

    /// Size a lot-rounded order for target inventory `a_t`.
    ///
    /// `a_t` is clamped to `[-1, 1]`. Returns `None` when the rounded delta
    /// is zero, below `min_qty`, or below `min_notional` at `mid_price`.
    /// Does not mutate in-flight state.
    pub fn size(&mut self, a_t: f64, mid_price: f64) -> Option<SizedOrder> {
        if !a_t.is_finite() || !mid_price.is_finite() || !self.max_position_qty.is_finite() {
            return None;
        }
        let a_t = a_t.clamp(-1.0, 1.0);
        let target = a_t * self.max_position_qty;
        let delta = target - self.effective_position();
        let qty = round_lots_toward_zero(delta, self.step_size);
        if !qty.is_finite() || qty == 0.0 {
            return None;
        }
        let abs_qty = qty.abs();
        if self.min_qty > 0.0 && abs_qty < self.min_qty {
            return None;
        }
        if self.min_notional > 0.0 && abs_qty * mid_price.abs() < self.min_notional {
            return None;
        }
        if qty > 0.0 {
            Some(SizedOrder::Buy { qty: abs_qty })
        } else {
            Some(SizedOrder::Sell { qty: abs_qty })
        }
    }
}

/// Truncate `delta / step_size` toward zero so risk never overshoots a lot.
///
/// Values within a tiny absolute epsilon of an integer lot count as that
/// integer so `0.5 * 0.02` survives IEEE-754 noise, without rounding 1.1
/// lots up to 2.
fn round_lots_toward_zero(delta: f64, step_size: f64) -> f64 {
    if !delta.is_finite() {
        return 0.0;
    }
    if step_size <= 0.0 || !step_size.is_finite() {
        return delta;
    }
    let lots = delta / step_size;
    if !lots.is_finite() {
        return 0.0;
    }
    let nearest = lots.round();
    let lots_int = if (lots - nearest).abs() < 1e-9 {
        nearest
    } else {
        lots.trunc()
    };
    lots_int * step_size
}

#[cfg(test)]
mod tests {
    use super::{InventoryDeltaSizer, SizedOrder};

    const MID: f64 = 50_000.0;
    const EPS: f64 = 1e-12;

    fn sizer() -> InventoryDeltaSizer {
        // max=0.02, step=0.001, min_qty=0.001, min_notional well below Buy 0.01.
        InventoryDeltaSizer::new(0.02, 0.001, 0.001, 1.0)
    }

    fn assert_buy(order: Option<SizedOrder>, expected_qty: f64) {
        match order {
            Some(SizedOrder::Buy { qty }) => {
                assert!(
                    (qty - expected_qty).abs() < EPS,
                    "expected Buy {expected_qty}, got Buy {qty}"
                );
            }
            other => panic!("expected Buy {expected_qty}, got {other:?}"),
        }
    }

    fn assert_sell(order: Option<SizedOrder>, expected_qty: f64) {
        match order {
            Some(SizedOrder::Sell { qty }) => {
                assert!(
                    (qty - expected_qty).abs() < EPS,
                    "expected Sell {expected_qty}, got Sell {qty}"
                );
            }
            other => panic!("expected Sell {expected_qty}, got {other:?}"),
        }
    }

    #[test]
    fn half_long_target_emits_buy_one_percent_of_max() {
        // Acceptance (1): a_t 0.0 -> +0.5 with max_position_qty=0.02 emits Buy 0.01.
        let mut sizer = sizer();
        assert_eq!(sizer.size(0.0, MID), None);
        assert_buy(sizer.size(0.5, MID), 0.01);
    }

    #[test]
    fn repeated_identical_target_with_matching_effective_position_is_none() {
        let mut sizer = sizer();
        let order = sizer.size(0.5, MID);
        assert_buy(order, 0.01);
        sizer.reserve_inflight(order.unwrap().signed_qty());
        // Acceptance (2): same a_t with matching live+inflight emits None.
        assert_eq!(sizer.size(0.5, MID), None);
    }

    #[test]
    fn sub_min_notional_and_sub_step_size_deltas_are_suppressed() {
        // Acceptance (3): sub-min_notional.
        let mut notional = InventoryDeltaSizer::new(0.02, 0.001, 0.0, 10.0);
        // Buy 0.01 * mid 50 = 0.5 < 10.
        assert_eq!(notional.size(0.5, 50.0), None);
        // Same delta at a high mid clears the notional gate (0.01 * 50_000 = 500).
        assert_buy(notional.size(0.5, MID), 0.01);

        // Acceptance (3): sub-step_size (tiny max so |delta| < step).
        let mut lots = InventoryDeltaSizer::new(0.0004, 0.001, 0.0, 0.0);
        assert_eq!(lots.size(0.5, MID), None);
    }

    #[test]
    fn sign_reversal_emits_single_sell_of_full_max() {
        let mut sizer = sizer();
        let buy = sizer.size(0.5, MID);
        assert_buy(buy, 0.01);
        sizer.reserve_inflight(buy.unwrap().signed_qty());
        // Acceptance (4): +0.5 -> -0.5 is one Sell of 1.0 * max_position_qty.
        assert_sell(sizer.size(-0.5, MID), 0.02);
    }

    #[test]
    fn reserve_inflight_after_buy_prevents_duplicate_buy() {
        let mut sizer = sizer();
        let buy = sizer.size(0.5, MID).expect("buy");
        assert_buy(Some(buy), 0.01);
        // Without reserve, the same target would emit again.
        assert_buy(sizer.size(0.5, MID), 0.01);
        sizer.reserve_inflight(buy.signed_qty());
        assert_eq!(sizer.size(0.5, MID), None);
        assert!((sizer.inflight_qty() - 0.01).abs() < EPS);
    }

    #[test]
    fn release_inflight_and_sync_after_fill_leaves_sizer_idle() {
        let mut sizer = sizer();
        let buy = sizer.size(0.5, MID).expect("buy");
        sizer.reserve_inflight(buy.signed_qty());
        assert_eq!(sizer.size(0.5, MID), None);

        sizer.release_inflight(buy.signed_qty());
        sizer.sync_live_position(buy.qty());
        assert!((sizer.inflight_qty() - 0.0).abs() < EPS);
        assert!((sizer.live_position() - 0.01).abs() < EPS);
        assert_eq!(sizer.size(0.5, MID), None);
    }

    #[test]
    fn sell_reserve_is_signed_negative() {
        let mut sizer = sizer();
        sizer.sync_live_position(0.01);
        let sell = sizer.size(-0.5, MID).expect("sell");
        assert_sell(Some(sell), 0.02);
        sizer.reserve_inflight(sell.signed_qty());
        assert!(sizer.inflight_qty() < 0.0);
        assert_eq!(sizer.size(-0.5, MID), None);
    }

    #[test]
    fn sub_min_qty_is_suppressed_even_when_notional_clears() {
        let mut sizer = InventoryDeltaSizer::new(0.02, 0.001, 0.02, 1.0);
        // |delta|=0.01 < min_qty=0.02, notional 0.01*50000 is large.
        assert_eq!(sizer.size(0.5, MID), None);
        assert_buy(sizer.size(1.0, MID), 0.02);
    }
}
