//! Stream-derived feature vectors and rolling observation windows.

use std::collections::VecDeque;

use trolly_strategy::{DepthUpdate, EventKind, StreamEvent};

/// Length of a 7-D stream depth frame (`bid, bid_qty, ask, ask_qty, spread, mid, u`).
pub const STREAM_FEATURES: usize = 7;

/// Scale factor converting fractional price moves and spreads into basis points (`1 bps = 1e-4`).
pub const BPS_SCALE: f32 = 10_000.0;

/// Compute a pair-magnitude-agnostic relative price return in basis points:
/// `((new_mid - old_mid) / old_mid) * 10_000`.
///
/// Returns `0.0` if either price is non-positive or non-finite.
pub fn relative_return_bps(old_mid: f32, new_mid: f32) -> f32 {
    if old_mid > 0.0 && new_mid > 0.0 && old_mid.is_finite() && new_mid.is_finite() {
        ((new_mid - old_mid) / old_mid) * BPS_SCALE
    } else {
        0.0
    }
}

/// Convert a price-denominated spread (or half-spread) into basis points of `mid`:
/// `(amount / mid) * 10_000`.
///
/// Returns `0.0` if `mid <= 0`, `amount < 0`, or either input is non-finite.
pub fn spread_to_bps(amount: f32, mid: f32) -> f32 {
    if mid > 0.0 && amount >= 0.0 && mid.is_finite() && amount.is_finite() {
        (amount / mid) * BPS_SCALE
    } else {
        0.0
    }
}

/// Concatenate per-symbol frames (7-D stream or `V×5` ladder) into one policy vector.
pub fn join_feature_frames<I>(frames: I) -> Vec<f32>
where
    I: IntoIterator<Item = FeatureVector>,
{
    frames.into_iter().flat_map(|frame| frame.0).collect()
}

/// Zero-filled 7-D stream frame used when a tracked symbol has not ticked yet.
pub fn zero_stream_features() -> FeatureVector {
    FeatureVector(vec![0.0; STREAM_FEATURES])
}

/// Fixed-size feature vector extracted from a normalized stream event.
#[derive(Debug, Clone, PartialEq)]
pub struct FeatureVector(pub Vec<f32>);

impl FeatureVector {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }
}

/// Rolling window of recent feature frames for one symbol (model input stub).
#[derive(Debug, Clone)]
pub struct ObservationWindow {
    capacity: usize,
    frames: VecDeque<FeatureVector>,
}

impl ObservationWindow {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            frames: VecDeque::with_capacity(capacity),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn push(&mut self, frame: FeatureVector) {
        if self.frames.len() == self.capacity {
            self.frames.pop_front();
        }
        self.frames.push_back(frame);
    }

    pub fn frames(&self) -> &VecDeque<FeatureVector> {
        &self.frames
    }

    /// Flatten frames oldest-to-newest for vectorized model input.
    pub fn flattened(&self) -> Vec<f32> {
        self.frames
            .iter()
            .flat_map(|f| f.0.iter().copied())
            .collect()
    }

    pub fn latest(&self) -> Option<&FeatureVector> {
        self.frames.back()
    }
}

/// Extract gym features from a normalized stream event.
///
/// Depth updates yield bid/ask top-of-book and spread; other kinds yield a
/// one-hot kind tag so the window stays populated across event types.
pub fn features_from_event(event: &StreamEvent) -> Option<FeatureVector> {
    match event {
        StreamEvent::Depth(depth) => Some(depth_features(depth)),
        StreamEvent::Execution(_) | StreamEvent::Account(_) => {
            Some(kind_tag_features(event.kind()))
        }
    }
}

fn parse_level(price: &str, qty: &str) -> (f32, f32) {
    (price.parse().unwrap_or(0.0), qty.parse().unwrap_or(0.0))
}

fn parse_level_f64(price: &str, qty: &str) -> (f64, f64) {
    (price.parse().unwrap_or(0.0), qty.parse().unwrap_or(0.0))
}

fn depth_features(depth: &DepthUpdate) -> FeatureVector {
    let (best_bid, bid_qty) = depth
        .bids
        .first()
        .map(|l| parse_level(&l.price, &l.qty))
        .unwrap_or((0.0, 0.0));
    let (best_ask, ask_qty) = depth
        .asks
        .first()
        .map(|l| parse_level(&l.price, &l.qty))
        .unwrap_or((0.0, 0.0));
    let spread = if best_bid > 0.0 && best_ask > 0.0 {
        best_ask - best_bid
    } else {
        0.0
    };
    let mid = if best_bid > 0.0 && best_ask > 0.0 {
        (best_bid + best_ask) / 2.0
    } else {
        0.0
    };
    FeatureVector(vec![
        best_bid,
        bid_qty,
        best_ask,
        ask_qty,
        spread,
        mid,
        depth.update_id.unwrap_or(0) as f32,
    ])
}

/// Pair-magnitude-agnostic 7-D stream depth frame:
/// `[ret_bps, spread_bps, half_spread_bps, book_imbalance, bid_share, ask_share, log_qty_ratio]`.
///
/// Every price-derived channel is expressed in basis points of `mid`, and
/// quantity channels are normalized/log-ratioed so tokens trading at $0.0001
/// and $100,000 produce identical feature distributions.
pub fn normalized_depth_features(depth: &DepthUpdate, prev_mid: Option<f32>) -> FeatureVector {
    let (best_bid, bid_qty) = depth
        .bids
        .first()
        .map(|l| parse_level_f64(&l.price, &l.qty))
        .unwrap_or((0.0, 0.0));
    let (best_ask, ask_qty) = depth
        .asks
        .first()
        .map(|l| parse_level_f64(&l.price, &l.qty))
        .unwrap_or((0.0, 0.0));
    let mid = if best_bid > 0.0 && best_ask > 0.0 {
        (best_bid + best_ask) / 2.0
    } else {
        0.0
    };
    let spread = if best_bid > 0.0 && best_ask > best_bid {
        best_ask - best_bid
    } else {
        0.0
    };
    let ret_bps = prev_mid
        .filter(|&p| p > 0.0 && p.is_finite() && mid > 0.0)
        .map(|p| (((mid - f64::from(p)) / f64::from(p)) * f64::from(BPS_SCALE)) as f32)
        .unwrap_or(0.0);
    let spread_bps = if mid > 0.0 {
        ((spread / mid) * f64::from(BPS_SCALE)) as f32
    } else {
        0.0
    };
    let half_spread_bps = spread_bps * 0.5;
    let total_qty = bid_qty.max(0.0) + ask_qty.max(0.0);
    let imbalance = if total_qty > 0.0 {
        ((bid_qty - ask_qty) / total_qty) as f32
    } else {
        0.0
    };
    let bid_share = if total_qty > 0.0 {
        (bid_qty / total_qty) as f32
    } else {
        0.5
    };
    let ask_share = if total_qty > 0.0 {
        (ask_qty / total_qty) as f32
    } else {
        0.5
    };
    let log_qty_ratio = if bid_qty > 0.0 && ask_qty > 0.0 {
        ((bid_qty / ask_qty).ln() as f32).clamp(-10.0, 10.0)
    } else {
        0.0
    };
    FeatureVector(vec![
        ret_bps,
        spread_bps,
        half_spread_bps,
        imbalance,
        bid_share,
        ask_share,
        log_qty_ratio,
    ])
}

fn kind_tag_features(kind: EventKind) -> FeatureVector {
    let tag = match kind {
        EventKind::Depth => 1.0,
        EventKind::Execution => 2.0,
        EventKind::Account => 3.0,
    };
    FeatureVector(vec![tag])
}

/// Features per ladder rung: `[v, α_ask, α_bid, Δα, q]`.
///
/// This is a **parallel** frame to the 7-D stream depth extractor.
/// Stream `Env` observations stay 7-D; microstructure policies that need
/// the inventory ladder read this layout instead.
pub const LADDER_FEATURES_PER_RUNG: usize = 5;

/// Pair-magnitude-agnostic market-state context features appended to the ladder frame:
/// `[ret_1, ret_ema_fast, ret_ema_slow, vol_ema, spread_norm, book_imbalance]`.
///
/// Every channel is strictly bounded in `[-1, 1]` and invariant to nominal asset
/// price scale so policies can detect crashes, squeezes, and liquidity freezes
/// without saturating neural activations.
pub const MARKET_CONTEXT_FEATURES: usize = 6;

const RET_NORM_BPS: f32 = 25.0;
const VOL_NORM_BPS: f32 = 50.0;
const SPREAD_NORM_BPS: f32 = 50.0;
const EMA_FAST_ALPHA: f32 = 0.35;
const EMA_SLOW_ALPHA: f32 = 0.10;
const VOL_EMA_ALPHA: f32 = 0.20;

/// Online O(1) tracker for pair-magnitude-agnostic market regime features
/// (returns, fast/slow momentum, volatility, spread stress, and book imbalance).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MarketContextState {
    prev_mid: Option<f64>,
    last_ret_bps: f32,
    ema_fast_bps: f32,
    ema_slow_bps: f32,
    vol_ema_bps: f32,
    half_spread_bps: f32,
    book_imbalance: f32,
}

impl MarketContextState {
    /// Reset all rolling market state (called on episode reset).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Update rolling return/momentum/volatility/spread/imbalance from one book tick.
    pub fn update(&mut self, mid: f64, half_spread_bps: f32, bid_qty: f64, ask_qty: f64) {
        if mid.is_finite() && mid > 0.0 {
            if let Some(prev) = self.prev_mid {
                if prev.is_finite() && prev > 0.0 {
                    let ret = (((mid - prev) / prev) * f64::from(BPS_SCALE)) as f32;
                    if ret.is_finite() {
                        self.last_ret_bps = ret;
                        self.ema_fast_bps =
                            EMA_FAST_ALPHA * ret + (1.0 - EMA_FAST_ALPHA) * self.ema_fast_bps;
                        self.ema_slow_bps =
                            EMA_SLOW_ALPHA * ret + (1.0 - EMA_SLOW_ALPHA) * self.ema_slow_bps;
                        self.vol_ema_bps = VOL_EMA_ALPHA * ret.abs()
                            + (1.0 - VOL_EMA_ALPHA) * self.vol_ema_bps;
                    }
                }
            }
            self.prev_mid = Some(mid);
        }
        if half_spread_bps.is_finite() && half_spread_bps >= 0.0 {
            self.half_spread_bps = half_spread_bps;
        }
        let bq = if bid_qty.is_finite() {
            bid_qty.max(0.0)
        } else {
            0.0
        };
        let aq = if ask_qty.is_finite() {
            ask_qty.max(0.0)
        } else {
            0.0
        };
        let total = bq + aq;
        self.book_imbalance = if total > 0.0 {
            (((bq - aq) / total) as f32).clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }

    /// Update rolling market state directly from a normalized [`DepthUpdate`].
    pub fn update_from_depth(&mut self, depth: &DepthUpdate) {
        let (best_bid, bid_qty) = depth
            .bids
            .first()
            .map(|l| parse_level_f64(&l.price, &l.qty))
            .unwrap_or((0.0, 0.0));
        let (best_ask, ask_qty) = depth
            .asks
            .first()
            .map(|l| parse_level_f64(&l.price, &l.qty))
            .unwrap_or((0.0, 0.0));
        if best_bid > 0.0 && best_ask > 0.0 {
            let mid = (best_bid + best_ask) / 2.0;
            let half_bps = if best_ask > best_bid {
                ((((best_ask - best_bid) / 2.0) / mid) * f64::from(BPS_SCALE)) as f32
            } else {
                0.0
            };
            self.update(mid, half_bps, bid_qty, ask_qty);
        }
    }

    /// Bounded `[-1, 1]` market-context vector:
    /// `[ret_1, ret_ema_fast, ret_ema_slow, vol_ema, spread_norm, book_imbalance]`.
    pub fn to_features(&self) -> [f32; MARKET_CONTEXT_FEATURES] {
        [
            (self.last_ret_bps / RET_NORM_BPS).tanh(),
            (self.ema_fast_bps / RET_NORM_BPS).tanh(),
            (self.ema_slow_bps / RET_NORM_BPS).tanh(),
            (self.vol_ema_bps.max(0.0) / VOL_NORM_BPS).tanh(),
            (self.half_spread_bps.max(0.0) / SPREAD_NORM_BPS).tanh(),
            self.book_imbalance.clamp(-1.0, 1.0),
        ]
    }

    /// Current EMA of absolute step returns in basis points (`>= 0`).
    pub fn vol_ema_bps(&self) -> f32 {
        self.vol_ema_bps.max(0.0)
    }

    /// Current book half-spread in basis points (`>= 0`).
    pub fn half_spread_bps(&self) -> f32 {
        self.half_spread_bps.max(0.0)
    }
}

/// Linear bid/ask depth ladder `α(v) = δ + λ v` expressed in **basis points of mid (`bps`)**.
///
/// `v` is cumulative size already taken on that side (inventory depth), not
/// mid and not wall-clock time. Because `δ` and `λ` are dimensionless basis
/// points (`1 bps = 1e-4`), the ladder observation and [`Self::walk_cost`] are
/// pair-magnitude agnostic across assets trading from $0.0001 to $100,000+.
#[derive(Debug, Clone, PartialEq)]
pub struct DepthLadderSpec {
    /// Touch half-spread offset δ in bps (`MicrostructureConfig::trade_cost` WP-022 alias).
    pub delta: f32,
    /// Linear impact slope λ in bps per unit inventory. Zero recovers the unit-lot flat fee.
    pub lambda: f32,
    /// Number of rungs `V` along depth.
    pub rung_count: usize,
    /// Width `Δv` of each rung.
    pub rung_width: f32,
}

impl Default for DepthLadderSpec {
    fn default() -> Self {
        Self {
            delta: 5.0,
            lambda: 2.5,
            rung_count: 8,
            rung_width: 0.25,
        }
    }
}

impl DepthLadderSpec {
    pub fn rung_count(&self) -> usize {
        self.rung_count.max(1)
    }

    pub fn rung_width(&self) -> f32 {
        if self.rung_width > 0.0 {
            self.rung_width
        } else {
            1.0
        }
    }

    /// Depth coordinate of rung `k` (start of the rung).
    pub fn rung_v(&self, k: usize) -> f32 {
        k as f32 * self.rung_width()
    }

    /// Half-spread / impact at depth `v`: `α(v) = δ + λ v`.
    pub fn alpha(&self, v: f32) -> f32 {
        self.delta + self.lambda * v.max(0.0)
    }

    /// Level-indexed `Δα` (same on every rung for a linear ladder): `λ Δv`.
    pub fn d_alpha(&self) -> f32 {
        self.lambda * self.rung_width()
    }

    /// Continuous integral `∫_{v0}^{v1} (δ + λ v) dv` with `v ≥ 0`.
    pub fn integral_alpha(&self, v0: f32, v1: f32) -> f32 {
        let v0 = v0.max(0.0);
        let v1 = v1.max(0.0);
        if (v1 - v0).abs() <= f32::EPSILON {
            return 0.0;
        }
        let (lo, hi, sign) = if v1 >= v0 {
            (v0, v1, 1.0)
        } else {
            (v1, v0, -1.0)
        };
        sign * (self.delta * (hi - lo) + 0.5 * self.lambda * (hi * hi - lo * lo))
    }

    /// Discrete rung-sum of `α(v_k) Δv` on `[v0, v1)` (same sign as the walk).
    pub fn rung_sum_alpha(&self, v0: f32, v1: f32) -> f32 {
        let v0 = v0.max(0.0);
        let v1 = v1.max(0.0);
        if (v1 - v0).abs() <= f32::EPSILON {
            return 0.0;
        }
        let (lo, hi, sign) = if v1 >= v0 {
            (v0, v1, 1.0)
        } else {
            (v1, v0, -1.0)
        };
        let dv = self.rung_width();
        let mut sum = 0.0;
        let start = (lo / dv).floor() as i32;
        let end = (hi / dv).ceil() as i32;
        for k in start..end {
            let k = k.max(0) as usize;
            let left = (k as f32 * dv).max(lo);
            let right = ((k + 1) as f32 * dv).min(hi);
            if right > left {
                sum += self.alpha(k as f32 * dv) * (right - left);
            }
        }
        sign * sum
    }

    /// Trading cost of walking inventory `q_from → q_to`.
    ///
    /// Buying (`q` increases) consumes the ask ladder at `v = max(q, 0)`.
    /// Selling consumes the bid ladder at `v = max(-q, 0)`. Crossing zero
    /// splits at the origin (no refund of the side just left).
    pub fn walk_cost(&self, q_from: f32, q_to: f32) -> f32 {
        if (q_to - q_from).abs() <= f32::EPSILON {
            return 0.0;
        }
        if q_from * q_to < 0.0 {
            return self.walk_cost(q_from, 0.0) + self.walk_cost(0.0, q_to);
        }
        if q_to > q_from {
            let v0 = q_from.max(0.0);
            self.integral_alpha(v0, v0 + (q_to - q_from))
        } else {
            let v0 = (-q_from).max(0.0);
            self.integral_alpha(v0, v0 + (q_from - q_to))
        }
    }

    pub fn obs_dim(&self) -> usize {
        self.rung_count() * LADDER_FEATURES_PER_RUNG
    }
}

/// Flattened ladder frame: `V` rungs of `[v_k, α_ask, α_bid, Δα, q]`.
pub fn ladder_features(spec: &DepthLadderSpec, inventory: f32) -> FeatureVector {
    let d_alpha = spec.d_alpha();
    let mut values = Vec::with_capacity(spec.obs_dim());
    for k in 0..spec.rung_count() {
        let v = spec.rung_v(k);
        let alpha = spec.alpha(v);
        values.extend_from_slice(&[v, alpha, alpha, d_alpha, inventory]);
    }
    FeatureVector(values)
}

/// Flattened ladder frame (`V×5`, with bps spread/impact channels compressed into
/// `[0, 1)` via `tanh`) plus bounded 6-D [`MarketContextState`] tail:
/// `[v_0, tanh(α/50), tanh(α/50), tanh(Δα/10), q, ..., ret_1, ret_ema_fast, ret_ema_slow, vol_ema, spread_norm, book_imbalance]`.
///
/// Compressing `α` and `Δα` keeps all `V×5 + 6` inputs `O(1)` so extreme
/// liquidity-freeze spreads (200–400 bps) cannot saturate the first hidden layer
/// and drown out the `[-1, 1]` market-context features.
pub fn ladder_features_with_context(
    spec: &DepthLadderSpec,
    inventory: f32,
    context: &MarketContextState,
) -> FeatureVector {
    let d_alpha_norm = (spec.d_alpha() / 10.0).tanh();
    let mut values = Vec::with_capacity(spec.obs_dim() + MARKET_CONTEXT_FEATURES);
    for k in 0..spec.rung_count() {
        let v = spec.rung_v(k);
        let alpha_norm = (spec.alpha(v) / SPREAD_NORM_BPS).tanh();
        values.extend_from_slice(&[v, alpha_norm, alpha_norm, d_alpha_norm, inventory]);
    }
    values.extend_from_slice(&context.to_features());
    FeatureVector(values)
}

/// Pair-magnitude-agnostic half-spread in basis points of mid:
/// `((best_ask - best_bid) / 2) / mid * 10_000`.
pub fn depth_half_spread_bps(depth: &DepthUpdate) -> Option<f32> {
    let (best_bid, _) = depth
        .bids
        .first()
        .map(|level| parse_level_f64(&level.price, &level.qty))?;
    let (best_ask, _) = depth
        .asks
        .first()
        .map(|level| parse_level_f64(&level.price, &level.qty))?;
    if best_bid > 0.0 && best_ask > best_bid {
        let mid = (best_bid + best_ask) / 2.0;
        let half = (best_ask - best_bid) / 2.0;
        Some(((half / mid) * f64::from(BPS_SCALE)) as f32)
    } else {
        None
    }
}

/// Ladder frame from an ingested depth tick: relative book half-spread (in bps
/// of mid) becomes δ, inventory is the current `q`, and λ / `V` stay on the
/// trained bps spec.
pub fn ladder_features_from_depth(
    depth: &DepthUpdate,
    spec: &DepthLadderSpec,
    inventory: f32,
) -> FeatureVector {
    let mut spec = spec.clone();
    if let Some(half_bps) = depth_half_spread_bps(depth) {
        spec.delta = half_bps;
    }
    ladder_features(&spec, inventory)
}

/// Ladder frame plus [`MarketContextState`] tail from an ingested depth tick.
pub fn ladder_features_from_depth_with_context(
    depth: &DepthUpdate,
    spec: &DepthLadderSpec,
    inventory: f32,
    context: &MarketContextState,
) -> FeatureVector {
    let mut spec = spec.clone();
    if let Some(half_bps) = depth_half_spread_bps(depth) {
        spec.delta = half_bps;
    }
    ladder_features_with_context(&spec, inventory, context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use trolly_strategy::{DepthUpdate, PriceLevel, StreamEvent};

    #[test]
    fn depth_features_include_spread_and_mid() {
        let event = StreamEvent::Depth(DepthUpdate {
            symbol: "BTCUSDT".into(),
            bids: vec![PriceLevel {
                price: "100".into(),
                qty: "2".into(),
            }],
            asks: vec![PriceLevel {
                price: "102".into(),
                qty: "1".into(),
            }],
            update_id: Some(5),
        });
        let features = features_from_event(&event).unwrap();
        assert_eq!(features.len(), STREAM_FEATURES);
        assert!((features.as_slice()[4] - 2.0).abs() < f32::EPSILON); // spread
        assert!((features.as_slice()[5] - 101.0).abs() < f32::EPSILON); // mid
    }

    #[test]
    fn join_feature_frames_concatenates_per_symbol_layouts() {
        let joined = join_feature_frames([
            FeatureVector(vec![1.0, 2.0]),
            FeatureVector(vec![3.0, 4.0, 5.0]),
        ]);
        assert_eq!(joined, vec![1.0, 2.0, 3.0, 4.0, 5.0]);
        assert_eq!(zero_stream_features().len(), STREAM_FEATURES);
    }

    #[test]
    fn observation_window_rolls_at_capacity() {
        let mut window = ObservationWindow::new(2);
        window.push(FeatureVector(vec![1.0]));
        window.push(FeatureVector(vec![2.0]));
        window.push(FeatureVector(vec![3.0]));
        assert_eq!(window.len(), 2);
        assert_eq!(window.flattened(), vec![2.0, 3.0]);
    }

    #[test]
    fn ladder_features_expose_rungs_inventory_and_level_indexed_d_alpha() {
        let spec = DepthLadderSpec {
            delta: 0.5,
            lambda: 0.25,
            rung_count: 4,
            rung_width: 0.5,
        };
        let frame = ladder_features(&spec, 1.0);
        assert_eq!(frame.len(), 4 * LADDER_FEATURES_PER_RUNG);
        let s = frame.as_slice();
        assert!((s[0] - 0.0).abs() < f32::EPSILON);
        assert!((s[1] - spec.alpha(0.0)).abs() < 1e-6);
        assert!((s[2] - spec.alpha(0.0)).abs() < 1e-6);
        assert!((s[3] - spec.d_alpha()).abs() < 1e-6);
        assert!((s[4] - 1.0).abs() < f32::EPSILON);
        assert!((s[5] - 0.5).abs() < f32::EPSILON);
        for k in 0..4 {
            let d_alpha = s[k * LADDER_FEATURES_PER_RUNG + 3];
            assert!(
                (d_alpha - 0.125).abs() < 1e-6,
                "Δα must be level-indexed λΔv, got {d_alpha} at rung {k}"
            );
            assert!((s[k * LADDER_FEATURES_PER_RUNG + 4] - 1.0).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn walk_cost_integral_matches_closed_form() {
        let spec = DepthLadderSpec {
            delta: 0.5,
            lambda: 0.25,
            ..Default::default()
        };
        let expected = spec.delta + 0.5 * spec.lambda; // ∫_0^1 (δ + λv) dv
        assert!((spec.walk_cost(0.0, 1.0) - expected).abs() < 1e-6);
        assert!((spec.walk_cost(0.0, -1.0) - expected).abs() < 1e-6);
        assert!((spec.walk_cost(1.0, -1.0) - 2.0 * expected).abs() < 1e-6);
        assert_eq!(spec.walk_cost(1.0, 1.0), 0.0);
        assert!((spec.integral_alpha(0.0, 1.0) - spec.rung_sum_alpha(0.0, 1.0)).abs() < 0.15);
    }

    #[test]
    fn zero_lambda_recovers_flat_unit_lot_fee() {
        let spec = DepthLadderSpec {
            delta: 0.5,
            lambda: 0.0,
            ..Default::default()
        };
        assert!((spec.walk_cost(0.0, 1.0) - 0.5).abs() < f32::EPSILON);
        assert!((spec.walk_cost(1.0, 0.0) - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn ladder_features_from_depth_use_book_half_spread_bps_as_delta() {
        let depth = DepthUpdate {
            symbol: "BTCUSDT".into(),
            bids: vec![PriceLevel {
                price: "100".into(),
                qty: "2".into(),
            }],
            asks: vec![PriceLevel {
                price: "104".into(),
                qty: "1".into(),
            }],
            update_id: Some(1),
        };
        let spec = DepthLadderSpec {
            delta: 5.0,
            lambda: 2.5,
            rung_count: 2,
            rung_width: 0.25,
        };
        let frame = ladder_features_from_depth(&depth, &spec, -0.5);
        let s = frame.as_slice();
        let expected_delta_bps = (2.0_f32 / 102.0) * BPS_SCALE;
        assert_eq!(s.len(), 10);
        assert!((s[1] - expected_delta_bps).abs() < 1e-4); // δ = half-spread in bps
        assert!((s[4] + 0.5).abs() < f32::EPSILON); // q
        assert!((s[6] - (expected_delta_bps + 2.5 * 0.25)).abs() < 1e-4);
    }

    #[test]
    fn ladder_and_normalized_stream_are_pair_magnitude_invariant() {
        let spec = DepthLadderSpec::default();
        let mk_depth = |scale: f64, qty_scale: f64| DepthUpdate {
            symbol: "PAIR".into(),
            bids: vec![PriceLevel {
                price: format!("{}", 100.0 * scale),
                qty: format!("{}", 2.0 * qty_scale),
            }],
            asks: vec![PriceLevel {
                price: format!("{}", 100.2 * scale),
                qty: format!("{}", 1.0 * qty_scale),
            }],
            update_id: Some(1),
        };
        // Compare $0.10 token, $100 token, and $100,000 token with different lot scales.
        let low = mk_depth(0.001, 10_000.0);
        let mid = mk_depth(1.0, 1.0);
        let high = mk_depth(1000.0, 0.001);

        let f_low = ladder_features_from_depth(&low, &spec, 0.25);
        let f_mid = ladder_features_from_depth(&mid, &spec, 0.25);
        let f_high = ladder_features_from_depth(&high, &spec, 0.25);
        for i in 0..f_mid.len() {
            assert!((f_low.0[i] - f_mid.0[i]).abs() < 1e-4, "low vs mid idx {i}");
            assert!((f_high.0[i] - f_mid.0[i]).abs() < 1e-4, "high vs mid idx {i}");
        }

        let s_low = normalized_depth_features(&low, Some(0.1000));
        let s_mid = normalized_depth_features(&mid, Some(100.0));
        let s_high = normalized_depth_features(&high, Some(100_000.0));
        assert_eq!(s_mid.len(), STREAM_FEATURES);
        for i in 0..STREAM_FEATURES {
            assert!((s_low.0[i] - s_mid.0[i]).abs() < 1e-3, "stream low vs mid idx {i}");
            assert!((s_high.0[i] - s_mid.0[i]).abs() < 1e-3, "stream high vs mid idx {i}");
        }
    }

    #[test]
    fn market_context_tracks_regime_and_is_pair_magnitude_invariant() {
        let run = |scale: f64, qty_scale: f64| {
            let mut ctx = MarketContextState::default();
            let mids = [100.0, 99.0, 97.5, 95.0];
            for (i, m) in mids.iter().enumerate() {
                let half = m * 0.002;
                let depth = DepthUpdate {
                    symbol: "PAIR".into(),
                    bids: vec![PriceLevel {
                        price: format!("{}", (m - half) * scale),
                        qty: format!("{}", (1.0 + i as f64) * qty_scale),
                    }],
                    asks: vec![PriceLevel {
                        price: format!("{}", (m + half) * scale),
                        qty: format!("{}", 5.0 * qty_scale),
                    }],
                    update_id: Some(i as u64),
                };
                ctx.update_from_depth(&depth);
            }
            ctx.to_features()
        };

        let low = run(0.0001, 100_000.0);
        let mid = run(1.0, 1.0);
        let high = run(1_000.0, 0.001);

        // Down-move yields negative returns/momentum, positive volatility & spread, bounded in [-1, 1].
        assert!(mid[0] < -0.5, "ret_1 should be strongly negative: {}", mid[0]);
        assert!(mid[1] < -0.5, "ret_fast should be negative: {}", mid[1]);
        assert!(mid[2] < -0.2, "ret_slow should be negative: {}", mid[2]);
        assert!(mid[3] > 0.3, "vol_ema should be positive: {}", mid[3]);
        assert!(mid[4] > 0.2, "spread_norm should be positive: {}", mid[4]);
        assert!(mid[5] < 0.0, "ask-heavy book should have negative imbalance: {}", mid[5]);
        for i in 0..MARKET_CONTEXT_FEATURES {
            assert!(mid[i].abs() <= 1.0 && mid[i].is_finite());
            assert!((low[i] - mid[i]).abs() < 1e-3, "low vs mid ctx[{i}]");
            assert!((high[i] - mid[i]).abs() < 1e-3, "high vs mid ctx[{i}]");
        }
    }
}
