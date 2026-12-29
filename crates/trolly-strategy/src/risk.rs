//! Gym-free paper-trading risk guards and kill switches.
//!
//! [`RiskGuard::decide`] is a pure-enough policy check: time is injected as
//! `now_ms` / `last_feed_ms` so tests never sleep. In-flight *order count*
//! is explicit via [`reserve_inflight_order`](RiskGuard::reserve_inflight_order)
//! / [`release_inflight_order`](RiskGuard::release_inflight_order) (distinct
//! from signed `inflight_qty` used in the inventory formula).
//!
//! **Flatten policy:** [`RiskDecision::Flatten`] means the caller should
//! flatten inventory toward 0 rather than placing `proposed_delta`. A latched
//! drawdown / daily-loss kill switch emits Flatten for *risk-increasing*
//! orders (those that do not strictly shrink `|live + inflight|`). Risk-reducing
//! orders stay [`RiskDecision::Allow`] so an already-flattening caller can
//! continue.

use std::collections::VecDeque;

/// Why a [`RiskDecision::Block`] or [`RiskDecision::Flatten`] fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskTripReason {
    MaxInventory,
    MaxDrawdown,
    DailyLoss,
    StaleFeed,
    RateLimit,
    MaxInFlight,
}

/// Outcome of [`RiskGuard::decide`].
///
/// `Clamp` is the allowed **signed** delta (buy +, sell −), same convention
/// as [`crate::InventoryDeltaSizer::signed_qty`]. Lots are already decided
/// by the caller; this crate does not lot-round.
///
/// `Flatten` means: do not place `proposed_delta`; flatten toward 0 instead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RiskDecision {
    Allow,
    Clamp(f64),
    Block(RiskTripReason),
    Flatten(RiskTripReason),
}

/// Caps for [`RiskGuard`]. Non-positive optional limits disable that guard:
/// `max_drawdown`, `max_daily_loss`, `max_feed_age_ms`,
/// `max_orders_per_window`, `max_inflight`. Non-positive `max_position_qty`
/// disables the inventory cap.
#[derive(Debug, Clone, Copy)]
pub struct RiskLimits {
    pub max_position_qty: f64,
    pub max_drawdown: f64,
    pub max_daily_loss: f64,
    pub max_feed_age_ms: u64,
    pub rate_limit_window_ms: u64,
    pub max_orders_per_window: u32,
    pub max_inflight: u32,
}

/// Enforces inventory, kill-switch, stale-feed, rate-limit, and in-flight caps.
#[derive(Debug, Clone)]
pub struct RiskGuard {
    limits: RiskLimits,
    equity_peak: Option<f64>,
    equity_start: Option<f64>,
    current_equity: Option<f64>,
    drawdown_tripped: bool,
    daily_loss_tripped: bool,
    last_feed_ms: Option<u64>,
    inflight_orders: u32,
    order_times_ms: VecDeque<u64>,
}

impl RiskGuard {
    pub fn new(limits: RiskLimits) -> Self {
        Self {
            limits,
            equity_peak: None,
            equity_start: None,
            current_equity: None,
            drawdown_tripped: false,
            daily_loss_tripped: false,
            last_feed_ms: None,
            inflight_orders: 0,
            order_times_ms: VecDeque::new(),
        }
    }

    /// Record realized + unrealized equity for drawdown / daily-loss.
    ///
    /// The first observation sets the session start and peak. Subsequent
    /// higher marks raise the peak. Once a kill switch latches it stays
    /// latched until [`reset_kill_switch`](Self::reset_kill_switch).
    pub fn observe_pnl(&mut self, realized_plus_unrealized: f64) {
        if !realized_plus_unrealized.is_finite() {
            return;
        }
        self.current_equity = Some(realized_plus_unrealized);
        if self.equity_start.is_none() {
            self.equity_start = Some(realized_plus_unrealized);
        }
        match self.equity_peak {
            Some(peak) if realized_plus_unrealized > peak => {
                self.equity_peak = Some(realized_plus_unrealized);
            }
            None => self.equity_peak = Some(realized_plus_unrealized),
            Some(_) => {}
        }
        if self.limits.max_drawdown > 0.0 {
            if let Some(peak) = self.equity_peak {
                if peak - realized_plus_unrealized > self.limits.max_drawdown {
                    self.drawdown_tripped = true;
                }
            }
        }
        if self.limits.max_daily_loss > 0.0 {
            if let Some(start) = self.equity_start {
                if start - realized_plus_unrealized > self.limits.max_daily_loss {
                    self.daily_loss_tripped = true;
                }
            }
        }
    }

    /// Record a market-data timestamp (convenience; [`decide`] takes `last_feed_ms`).
    pub fn observe_feed(&mut self, now_ms: u64) {
        self.last_feed_ms = Some(now_ms);
    }

    /// Last feed timestamp passed to [`observe_feed`](Self::observe_feed), if any.
    pub fn last_feed_ms(&self) -> Option<u64> {
        self.last_feed_ms
    }

    /// Count one outstanding order against the concurrent in-flight cap.
    pub fn reserve_inflight_order(&mut self) {
        self.inflight_orders = self.inflight_orders.saturating_add(1);
    }

    /// Drop one outstanding order from the concurrent in-flight cap.
    pub fn release_inflight_order(&mut self) {
        self.inflight_orders = self.inflight_orders.saturating_sub(1);
    }

    /// Outstanding order count used by the max-in-flight guard.
    pub fn inflight_order_count(&self) -> u32 {
        self.inflight_orders
    }

    /// Clear latched drawdown / daily-loss kill switches and the rate-limit
    /// window. Rebases peak and session-start equity to the latest mark so
    /// the same trough does not immediately re-trip.
    pub fn reset_kill_switch(&mut self) {
        self.drawdown_tripped = false;
        self.daily_loss_tripped = false;
        if let Some(eq) = self.current_equity {
            self.equity_peak = Some(eq);
            self.equity_start = Some(eq);
        }
        self.order_times_ms.clear();
    }

    /// Evaluate `proposed_delta` (signed: buy +, sell −) against every guard.
    ///
    /// `inflight_qty` is signed inventory reserved by the sizer, not the
    /// order-count tracked by [`reserve_inflight_order`](Self::reserve_inflight_order).
    /// Allow / Clamp record one rate-limit slot at `now_ms`. Block / Flatten
    /// do not.
    pub fn decide(
        &mut self,
        live_position: f64,
        inflight_qty: f64,
        proposed_delta: f64,
        now_ms: u64,
        last_feed_ms: u64,
    ) -> RiskDecision {
        if !proposed_delta.is_finite() || !live_position.is_finite() || !inflight_qty.is_finite() {
            return RiskDecision::Block(RiskTripReason::MaxInventory);
        }

        // No-op delta: nothing to place. Kill-switch Flatten is only emitted
        // for a real proposed order that would increase risk.
        if proposed_delta == 0.0 {
            return RiskDecision::Allow;
        }

        if self.feed_stale(now_ms, last_feed_ms) {
            return RiskDecision::Block(RiskTripReason::StaleFeed);
        }

        if self.inflight_capped() {
            return RiskDecision::Block(RiskTripReason::MaxInFlight);
        }

        if self.rate_limited(now_ms) {
            return RiskDecision::Block(RiskTripReason::RateLimit);
        }

        let effective = live_position + inflight_qty;
        if let Some(reason) = self.kill_switch_reason() {
            if !is_risk_reducing(effective, proposed_delta) {
                return RiskDecision::Flatten(reason);
            }
        }

        let decision = inventory_decision(effective, proposed_delta, self.limits.max_position_qty);
        match decision {
            RiskDecision::Allow | RiskDecision::Clamp(_) => {
                self.record_order(now_ms);
            }
            _ => {}
        }
        decision
    }

    fn feed_stale(&self, now_ms: u64, last_feed_ms: u64) -> bool {
        let max_age = self.limits.max_feed_age_ms;
        if max_age == 0 {
            return false;
        }
        now_ms.saturating_sub(last_feed_ms) > max_age
    }

    fn inflight_capped(&self) -> bool {
        let max = self.limits.max_inflight;
        max > 0 && self.inflight_orders >= max
    }

    fn rate_limited(&mut self, now_ms: u64) -> bool {
        let max = self.limits.max_orders_per_window;
        let window = self.limits.rate_limit_window_ms;
        if max == 0 || window == 0 {
            return false;
        }
        self.prune_order_times(now_ms);
        self.order_times_ms.len() as u32 >= max
    }

    fn prune_order_times(&mut self, now_ms: u64) {
        let window = self.limits.rate_limit_window_ms;
        while let Some(&t) = self.order_times_ms.front() {
            if now_ms.saturating_sub(t) >= window {
                self.order_times_ms.pop_front();
            } else {
                break;
            }
        }
    }

    fn record_order(&mut self, now_ms: u64) {
        let max = self.limits.max_orders_per_window;
        let window = self.limits.rate_limit_window_ms;
        if max == 0 || window == 0 {
            return;
        }
        self.prune_order_times(now_ms);
        self.order_times_ms.push_back(now_ms);
    }

    fn kill_switch_reason(&self) -> Option<RiskTripReason> {
        if self.drawdown_tripped {
            Some(RiskTripReason::MaxDrawdown)
        } else if self.daily_loss_tripped {
            Some(RiskTripReason::DailyLoss)
        } else {
            None
        }
    }
}

/// Strict shrink of `|live + inflight|`. Crossing through 0 to a larger
/// opposite position is not risk-reducing.
fn is_risk_reducing(effective: f64, delta: f64) -> bool {
    let after = effective + delta;
    after.abs() < effective.abs()
}

/// Clamp signed delta to remaining capacity, or reject when none remains.
///
/// Shrinking orders that stay outside the band (already over cap, still
/// moving toward 0) are `Allow`. At-cap increasing orders are
/// `Block(MaxInventory)`, not `Clamp(0)`.
fn inventory_decision(effective: f64, delta: f64, max_pos: f64) -> RiskDecision {
    if max_pos <= 0.0 || !max_pos.is_finite() {
        return RiskDecision::Allow;
    }
    let after = effective + delta;
    if after.abs() <= max_pos {
        return RiskDecision::Allow;
    }
    if is_risk_reducing(effective, delta) {
        return RiskDecision::Allow;
    }
    if delta > 0.0 {
        let remaining = max_pos - effective;
        if remaining > 0.0 {
            RiskDecision::Clamp(remaining)
        } else {
            RiskDecision::Block(RiskTripReason::MaxInventory)
        }
    } else {
        let remaining = -max_pos - effective;
        if remaining < 0.0 {
            RiskDecision::Clamp(remaining)
        } else {
            RiskDecision::Block(RiskTripReason::MaxInventory)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RiskDecision, RiskGuard, RiskLimits, RiskTripReason};

    const NOW: u64 = 10_000;
    const FEED: u64 = 10_000;

    /// Wide-open limits so a test can trip exactly one guard.
    fn open() -> RiskLimits {
        RiskLimits {
            max_position_qty: 100.0,
            max_drawdown: 0.0,
            max_daily_loss: 0.0,
            max_feed_age_ms: 0,
            rate_limit_window_ms: 60_000,
            max_orders_per_window: 0,
            max_inflight: 0,
        }
    }

    fn decide(guard: &mut RiskGuard, live: f64, inflight: f64, delta: f64) -> RiskDecision {
        guard.decide(live, inflight, delta, NOW, FEED)
    }

    #[test]
    fn inventory_excess_is_clamped_to_remaining() {
        let mut limits = open();
        limits.max_position_qty = 10.0;
        let mut g = RiskGuard::new(limits);
        // live+inflight=8, buy 5 → would be 13; remaining long capacity 2.
        assert_eq!(decide(&mut g, 6.0, 2.0, 5.0), RiskDecision::Clamp(2.0));
        // Exact fill of remaining is Allow.
        let mut g = RiskGuard::new(limits);
        assert_eq!(decide(&mut g, 8.0, 0.0, 2.0), RiskDecision::Allow);
        // Short side: live -8, sell 5 → Clamp(-2).
        let mut g = RiskGuard::new(limits);
        assert_eq!(decide(&mut g, -8.0, 0.0, -5.0), RiskDecision::Clamp(-2.0));
    }

    #[test]
    fn inventory_at_cap_blocks_increasing_allows_shrinking() {
        let mut limits = open();
        limits.max_position_qty = 10.0;
        let mut g = RiskGuard::new(limits);
        // At long cap, a further buy is Block (not Clamp(0)).
        assert_eq!(
            decide(&mut g, 10.0, 0.0, 1.0),
            RiskDecision::Block(RiskTripReason::MaxInventory)
        );
        // Shrinking sell is Allow.
        assert_eq!(decide(&mut g, 10.0, 0.0, -3.0), RiskDecision::Allow);
        // At short cap, further sell Block; buy (shrink) Allow.
        assert_eq!(
            decide(&mut g, -10.0, 0.0, -1.0),
            RiskDecision::Block(RiskTripReason::MaxInventory)
        );
        assert_eq!(decide(&mut g, -10.0, 0.0, 3.0), RiskDecision::Allow);
    }

    #[test]
    fn drawdown_flattens_risk_increasing_allows_reducing() {
        let mut limits = open();
        limits.max_drawdown = 10.0;
        let mut g = RiskGuard::new(limits);
        g.observe_pnl(100.0);
        g.observe_pnl(85.0); // peak-to-trough 15 > 10
                             // Long book, buy increases |pos| → Flatten (caller should flatten toward 0).
        assert_eq!(
            decide(&mut g, 4.0, 0.0, 1.0),
            RiskDecision::Flatten(RiskTripReason::MaxDrawdown)
        );
        // Sell that shrinks the long is still Allow.
        assert_eq!(decide(&mut g, 4.0, 0.0, -2.0), RiskDecision::Allow);
        // Flat book + buy is still risk-increasing → Flatten.
        assert_eq!(
            decide(&mut g, 0.0, 0.0, 1.0),
            RiskDecision::Flatten(RiskTripReason::MaxDrawdown)
        );
        // Reversal through zero that does not shrink |pos| is Flatten.
        assert_eq!(
            decide(&mut g, 4.0, 0.0, -8.0),
            RiskDecision::Flatten(RiskTripReason::MaxDrawdown)
        );
    }

    #[test]
    fn daily_loss_flattens_risk_increasing_allows_reducing() {
        let mut limits = open();
        limits.max_daily_loss = 5.0;
        let mut g = RiskGuard::new(limits);
        g.observe_pnl(50.0);
        g.observe_pnl(44.0); // 6 > 5
        assert_eq!(
            decide(&mut g, 2.0, 0.0, 1.0),
            RiskDecision::Flatten(RiskTripReason::DailyLoss)
        );
        assert_eq!(decide(&mut g, 2.0, 0.0, -1.0), RiskDecision::Allow);
    }

    #[test]
    fn stale_feed_blocks_even_when_inventory_is_fine() {
        let mut limits = open();
        limits.max_feed_age_ms = 1_000;
        limits.max_position_qty = 10.0;
        let mut g = RiskGuard::new(limits);
        g.observe_feed(0);
        assert_eq!(g.last_feed_ms(), Some(0));
        // now - last_feed = 1001 > 1000, inventory 0+0+1 well inside cap.
        assert_eq!(
            g.decide(0.0, 0.0, 1.0, 1_001, 0),
            RiskDecision::Block(RiskTripReason::StaleFeed)
        );
        // At the limit (age == max) is still fresh.
        assert_eq!(g.decide(0.0, 0.0, 1.0, 1_000, 0), RiskDecision::Allow);
    }

    #[test]
    fn rate_limit_blocks_inside_window_then_allows_after_advance() {
        let mut limits = open();
        limits.max_orders_per_window = 2;
        limits.rate_limit_window_ms = 1_000;
        let mut g = RiskGuard::new(limits);
        assert_eq!(g.decide(0.0, 0.0, 1.0, 10, FEED), RiskDecision::Allow);
        assert_eq!(g.decide(0.0, 0.0, 1.0, 20, FEED), RiskDecision::Allow);
        assert_eq!(
            g.decide(0.0, 0.0, 1.0, 30, FEED),
            RiskDecision::Block(RiskTripReason::RateLimit)
        );
        // Window advances: order at t=10 expires (1010-10 >= 1000); slot frees.
        assert_eq!(g.decide(0.0, 0.0, 1.0, 1_010, FEED), RiskDecision::Allow);
    }

    #[test]
    fn max_inflight_blocks_until_release() {
        let mut limits = open();
        limits.max_inflight = 2;
        let mut g = RiskGuard::new(limits);
        g.reserve_inflight_order();
        g.reserve_inflight_order();
        assert_eq!(g.inflight_order_count(), 2);
        assert_eq!(
            decide(&mut g, 0.0, 0.0, 1.0),
            RiskDecision::Block(RiskTripReason::MaxInFlight)
        );
        g.release_inflight_order();
        assert_eq!(decide(&mut g, 0.0, 0.0, 1.0), RiskDecision::Allow);
        // Zero delta is a no-op even while capped.
        g.reserve_inflight_order();
        assert_eq!(g.inflight_order_count(), 2);
        assert_eq!(decide(&mut g, 0.0, 0.0, 0.0), RiskDecision::Allow);
    }

    #[test]
    fn reset_kill_switch_allows_risk_increasing_again() {
        let mut limits = open();
        limits.max_drawdown = 10.0;
        limits.max_daily_loss = 5.0;
        let mut g = RiskGuard::new(limits);
        g.observe_pnl(100.0);
        g.observe_pnl(80.0);
        assert_eq!(
            decide(&mut g, 0.0, 0.0, 1.0),
            RiskDecision::Flatten(RiskTripReason::MaxDrawdown)
        );
        g.reset_kill_switch();
        assert_eq!(decide(&mut g, 0.0, 0.0, 1.0), RiskDecision::Allow);
        // Rebased: same 80 mark must not re-trip without a new trough.
        g.observe_pnl(80.0);
        assert_eq!(decide(&mut g, 0.0, 0.0, 1.0), RiskDecision::Allow);
    }

    #[test]
    fn reset_clears_rate_limit_window() {
        let mut limits = open();
        limits.max_orders_per_window = 1;
        limits.rate_limit_window_ms = 10_000;
        let mut g = RiskGuard::new(limits);
        assert_eq!(g.decide(0.0, 0.0, 1.0, 0, FEED), RiskDecision::Allow);
        assert_eq!(
            g.decide(0.0, 0.0, 1.0, 1, FEED),
            RiskDecision::Block(RiskTripReason::RateLimit)
        );
        g.reset_kill_switch();
        assert_eq!(g.decide(0.0, 0.0, 1.0, 2, FEED), RiskDecision::Allow);
    }
}
