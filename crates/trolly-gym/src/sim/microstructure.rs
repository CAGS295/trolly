//! Synthetic order-book microstructure for offline RL development.
//!
//! Stream observations stay on the 7-D [`features_from_event`] extractor used
//! by the live [`Env`](crate::env::Env). Trading cost is a linear bid/ask
//! **depth ladder** `α(v) = δ + λ v` (WP-032) expressed in **basis points of
//! mid (`bps`, `1 bps = 1e-4`)** so observations and rewards are
//! pair-magnitude agnostic across assets trading from $0.0001 to $100,000+.
//! Mid is used only to mark inventory in relative bps:
//! `r_bps = q_new · ((mid - old_mid) / old_mid) · 10_000 − Δcost_bps`.
//! Discrete `{Hold,Buy,Sell}` unit lots remain the live action set;
//! [`MicrostructureSim::step_target`] walks continuous inventory `q → a ∈ (-1, 1)`
//! for the WP-033 Gaussian policy. `λ = 0` is the WP-022 flat-fee compatibility path.

use trolly_strategy::{DepthUpdate, PriceLevel, StreamEvent};

use crate::action::Action;
use crate::env::StepResult;
use crate::observation::{
    features_from_event, ladder_features_with_context, MarketContextState, ObservationWindow,
    BPS_SCALE, MARKET_CONTEXT_FEATURES,
};
use crate::ticks::{now_ts_ms, TickRow, TickTape};

pub use crate::observation::{DepthLadderSpec, LADDER_FEATURES_PER_RUNG};

/// Features per depth frame (see [`crate::observation::depth_features`]).
pub const FEATURES_PER_FRAME: usize = 7;

/// Configuration for [`MicrostructureSim`].
///
/// Return and cost parameters (`mid_drift`, `mid_noise`, `trade_cost`, `lambda`)
/// are expressed in **basis points of mid (`bps`, `1 bps = 1e-4`)** so the
/// simulator and trained models are invariant to nominal asset price magnitude.
#[derive(Debug, Clone)]
pub struct MicrostructureConfig {
    pub symbol: String,
    /// Rolling observation window length (flattened obs = `FEATURES_PER_FRAME * window_frames`).
    pub window_frames: usize,
    /// Steps until `done` is set.
    pub episode_steps: usize,
    pub initial_mid: f32,
    /// Quote-unit top-of-book half-spread emitted by synthetic `depth_event`.
    pub half_spread: f32,
    /// Deterministic mid return drift per step in bps (before noise).
    pub mid_drift: f32,
    /// Uniform return noise amplitude in `[-mid_noise, mid_noise]` bps per step.
    pub mid_noise: f32,
    /// Ladder intercept δ in bps. WP-022 name: flat unit-lot fee when `lambda == 0`.
    pub trade_cost: f32,
    /// Ladder slope λ in bps per unit inventory. Default is a learnable impact; set `0` for unit-lot snap.
    pub lambda: f32,
    /// Number of parallel ladder rungs `V`.
    pub rung_count: usize,
    /// Rung width `Δv` (inventory units).
    pub rung_width: f32,
    /// When true, each [`MicrostructureSim::reset`] draws a new mid-path seed.
    pub resample_episode_seeds: bool,
    pub seed: u64,
}

impl Default for MicrostructureConfig {
    fn default() -> Self {
        Self {
            symbol: "SYNTHUSDT".into(),
            window_frames: 1,
            episode_steps: 128,
            initial_mid: 100.0,
            half_spread: 0.05,
            mid_drift: 0.0,
            mid_noise: 5.0,
            trade_cost: 5.0,
            lambda: 2.5,
            rung_count: 8,
            rung_width: 0.25,
            resample_episode_seeds: true,
            seed: 42,
        }
    }
}

impl MicrostructureConfig {
    /// WP-022 unit-lot snap: `α(v) = δ` (λ = 0), fixed episode seed.
    pub fn unit_lot_compat() -> Self {
        Self {
            lambda: 0.0,
            resample_episode_seeds: false,
            ..Default::default()
        }
    }

    pub fn obs_dim(&self) -> i64 {
        microstructure_obs_dim(self.window_frames)
    }

    pub fn ladder_obs_dim(&self) -> i64 {
        ladder_obs_dim(self.rung_count)
    }

    pub fn ladder_spec(&self) -> DepthLadderSpec {
        DepthLadderSpec {
            delta: self.trade_cost,
            lambda: self.lambda,
            rung_count: self.rung_count,
            rung_width: self.rung_width,
        }
    }
}

/// Flattened stream observation size for the given window length (7-D frames).
pub fn microstructure_obs_dim(window_frames: usize) -> i64 {
    (FEATURES_PER_FRAME * window_frames.max(1)) as i64
}

/// Flattened parallel ladder observation size (`V × 5 + 6` market context).
pub fn ladder_obs_dim(rung_count: usize) -> i64 {
    (rung_count.max(1) * LADDER_FEATURES_PER_RUNG + MARKET_CONTEXT_FEATURES) as i64
}

/// Aggregate stats from a completed episode.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MicrostructureStats {
    pub total_reward: f32,
    pub steps: usize,
    pub final_mid: f32,
    pub final_position: i8,
}

/// Eval stats including position-change count (for completion checks).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MicrostructureEvalStats {
    pub total_reward: f32,
    pub steps: usize,
    pub trades: usize,
    pub final_position: i8,
    /// Mean `|q|` over the episode (WP-033 mean-reversion diagnostic).
    pub mean_abs_inventory: f32,
    /// Signed mean inventory over the episode (WP-237 one-sided lock diagnostic).
    pub mean_inventory: f32,
    /// Terminal inventory (continuous).
    pub final_inventory: f32,
    /// Peak-to-trough drop in cumulative reward during the episode (`>= 0`).
    pub max_drawdown: f32,
    /// Inventory path length `sum(|q_new - q_old|)` over steps (distinct from `trades`).
    pub turnover: f32,
}

/// Fixed baseline policies for oracle / hold comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselinePolicy {
    Hold,
    Long,
    Short,
    Oracle,
    Random,
}

/// Analytic oracle reward: enter once in the drift direction, then hold.
///
/// Entry pays the ladder walk `0 → sign(drift)`, not a flat fee unless `λ = 0`.
pub fn oracle_reward_estimate(config: &MicrostructureConfig) -> f32 {
    if config.mid_drift.abs() <= f32::EPSILON {
        0.0
    } else {
        let target = if config.mid_drift > 0.0 { 1.0 } else { -1.0 };
        let entry_cost = config.ladder_spec().walk_cost(0.0, target);
        config.episode_steps as f32 * config.mid_drift.abs() - entry_cost
    }
}

/// Hold-path book ticks from several mid-path seeds (not one 64-tick tape).
pub fn generate_resampled_tick_rows(
    config: &MicrostructureConfig,
    session_id: &str,
    episode_count: usize,
    steps_per_episode: usize,
) -> Vec<TickRow> {
    let mut rows = Vec::new();
    let episodes = episode_count.max(1);
    let steps = steps_per_episode.max(1);
    for episode in 0..episodes {
        let mut cfg = config.clone();
        cfg.seed = config.seed.wrapping_add(episode as u64);
        cfg.resample_episode_seeds = false;
        cfg.episode_steps = steps;
        let mut sim = MicrostructureSim::new(cfg);
        sim.reset();
        rows.push(sim.last_tick(session_id, "sim"));
        for _ in 0..steps {
            sim.step(Action::Hold);
            rows.push(sim.last_tick(session_id, "sim"));
        }
    }
    rows
}

/// Run a full episode with a baseline policy and eval seed.
pub fn run_baseline_episode(
    config: &MicrostructureConfig,
    seed: u64,
    policy: BaselinePolicy,
) -> MicrostructureEvalStats {
    run_episode_with_actions(config, seed, |step, _obs| {
        baseline_action(config, policy, step)
    })
}

/// Run a full episode; `choose` receives `(step_index, stream observation)`.
pub fn run_episode_with_actions<F>(
    config: &MicrostructureConfig,
    seed: u64,
    mut choose: F,
) -> MicrostructureEvalStats
where
    F: FnMut(usize, &[f32]) -> Action,
{
    let mut cfg = config.clone();
    cfg.seed = seed;
    let mut sim = MicrostructureSim::new(cfg);
    let mut obs = sim.reset();
    let mut trades = 0usize;
    let mut step_idx = 0usize;
    let mut abs_q_sum = 0.0_f32;
    let mut signed_q_sum = 0.0_f32;
    let mut cum_reward = 0.0_f32;
    let mut peak_reward = 0.0_f32;
    let mut max_drawdown = 0.0_f32;
    let mut turnover = 0.0_f32;

    loop {
        let action = choose(step_idx, &obs);
        let old_q = sim.inventory();
        let result = sim.step(action);
        let dq = (sim.inventory() - old_q).abs();
        if dq > 1e-6 {
            trades += 1;
        }
        turnover += dq;
        abs_q_sum += sim.inventory().abs();
        signed_q_sum += sim.inventory();
        cum_reward += result.reward;
        if cum_reward > peak_reward {
            peak_reward = cum_reward;
        }
        max_drawdown = max_drawdown.max(peak_reward - cum_reward);
        step_idx += 1;
        obs = result.observation.clone();
        if result.done {
            return finish_eval_stats(
                &sim,
                trades,
                abs_q_sum,
                signed_q_sum,
                max_drawdown,
                turnover,
            );
        }
    }
}

/// Minimum and maximum clamped inter-tick `Δt` (seconds) exposed to continuous-time
/// recurrent policies (`decay = exp(-Δt / τ)`).
pub const MIN_TICK_DT_SECS: f32 = 0.05;
pub const MAX_TICK_DT_SECS: f32 = 60.0;

/// Run a full episode with continuous target inventory `a ∈ (-1, 1)`.
///
/// `choose` receives `(step_index, ladder_observation)`. Walking `q → a`
/// pays the WP-032 level integral.
pub fn run_episode_with_targets<F>(
    config: &MicrostructureConfig,
    seed: u64,
    mut choose: F,
) -> MicrostructureEvalStats
where
    F: FnMut(usize, &[f32]) -> f32,
{
    run_episode_with_targets_and_dt(config, seed, |step, obs, _dt| choose(step, obs))
}

/// Same as [`run_episode_with_targets`], also passing the inter-tick elapsed
/// seconds `dt_secs` (`1.0` for synthetic ticks) to `choose`.
pub fn run_episode_with_targets_and_dt<F>(
    config: &MicrostructureConfig,
    seed: u64,
    mut choose: F,
) -> MicrostructureEvalStats
where
    F: FnMut(usize, &[f32], f32) -> f32,
{
    let mut cfg = config.clone();
    cfg.seed = seed;
    let mut sim = MicrostructureSim::new(cfg);
    let _ = sim.reset();
    run_sim_with_targets(&mut sim, &mut choose)
}

/// Run a full episode over a stored [`TickTape`] (e.g. a tagged benchmark or
/// black-swan slice from ClickHouse) with continuous target inventory `a ∈ (-1, 1)`.
pub fn run_tape_episode_with_targets<F>(
    config: &MicrostructureConfig,
    tape: TickTape,
    mut choose: F,
) -> MicrostructureEvalStats
where
    F: FnMut(usize, &[f32]) -> f32,
{
    run_tape_episode_with_targets_and_dt(config, tape, |step, obs, _dt| choose(step, obs))
}

/// Same as [`run_tape_episode_with_targets`], also passing the inter-tick
/// elapsed seconds `dt_secs` derived from `TickRow::ts_ms` to `choose`.
pub fn run_tape_episode_with_targets_and_dt<F>(
    config: &MicrostructureConfig,
    tape: TickTape,
    mut choose: F,
) -> MicrostructureEvalStats
where
    F: FnMut(usize, &[f32], f32) -> f32,
{
    let mut cfg = config.clone();
    cfg.episode_steps = tape.len().max(1);
    let mut sim = MicrostructureSim::with_tape(cfg, tape);
    run_sim_with_targets(&mut sim, &mut choose)
}

fn run_sim_with_targets<F>(sim: &mut MicrostructureSim, choose: &mut F) -> MicrostructureEvalStats
where
    F: FnMut(usize, &[f32], f32) -> f32,
{
    let mut trades = 0usize;
    let mut step_idx = 0usize;
    let mut abs_q_sum = 0.0_f32;
    let mut signed_q_sum = 0.0_f32;
    let mut cum_reward = 0.0_f32;
    let mut peak_reward = 0.0_f32;
    let mut max_drawdown = 0.0_f32;
    let mut turnover = 0.0_f32;

    loop {
        let ladder = sim.ladder_observation();
        let target = choose(step_idx, &ladder, sim.last_dt_secs());
        let old_q = sim.inventory();
        let result = sim.step_target(target);
        let dq = (sim.inventory() - old_q).abs();
        if dq > 1e-6 {
            trades += 1;
        }
        turnover += dq;
        abs_q_sum += sim.inventory().abs();
        signed_q_sum += sim.inventory();
        cum_reward += result.reward;
        if cum_reward > peak_reward {
            peak_reward = cum_reward;
        }
        max_drawdown = max_drawdown.max(peak_reward - cum_reward);
        step_idx += 1;
        let _ = result.observation;
        if result.done {
            return finish_eval_stats(sim, trades, abs_q_sum, signed_q_sum, max_drawdown, turnover);
        }
    }
}

fn finish_eval_stats(
    sim: &MicrostructureSim,
    trades: usize,
    abs_q_sum: f32,
    signed_q_sum: f32,
    max_drawdown: f32,
    turnover: f32,
) -> MicrostructureEvalStats {
    let stats = sim.finish_episode();
    MicrostructureEvalStats {
        total_reward: stats.total_reward,
        steps: stats.steps,
        trades,
        final_position: stats.final_position,
        mean_abs_inventory: if stats.steps == 0 {
            0.0
        } else {
            abs_q_sum / stats.steps as f32
        },
        mean_inventory: if stats.steps == 0 {
            0.0
        } else {
            signed_q_sum / stats.steps as f32
        },
        final_inventory: sim.inventory(),
        max_drawdown,
        turnover,
    }
}

/// Absolute inventory snap for a live discrete action (Hold flattens to `0`).
pub fn discrete_target(action: Action) -> f32 {
    match action {
        Action::Hold => 0.0,
        Action::Buy => 1.0,
        Action::Sell => -1.0,
    }
}

/// Clamp a target inventory into `[-1, 1]`.
///
/// Tanh-Gaussian samples already live in `(-1, 1)`; discrete Buy/Sell snap
/// to the closed endpoints.
pub fn clamp_inventory_target(action: f32) -> f32 {
    action.clamp(-1.0, 1.0)
}

fn baseline_action(config: &MicrostructureConfig, policy: BaselinePolicy, step: usize) -> Action {
    match policy {
        BaselinePolicy::Hold => Action::Hold,
        BaselinePolicy::Long => Action::Buy,
        BaselinePolicy::Short => Action::Sell,
        BaselinePolicy::Oracle => {
            if step == 0 {
                if config.mid_drift > 0.0 {
                    Action::Buy
                } else if config.mid_drift < 0.0 {
                    Action::Sell
                } else {
                    Action::Hold
                }
            } else {
                Action::Hold
            }
        }
        BaselinePolicy::Random => {
            let mut state = config.seed.wrapping_add(step as u64 + 1);
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            match state % 3 {
                0 => Action::Hold,
                1 => Action::Buy,
                _ => Action::Sell,
            }
        }
    }
}

/// Synthetic single-instrument order book.
///
/// Discrete `{Hold,Buy,Sell}` snaps inventory to `{-1, 0, 1}`. The WP-033
/// Gaussian path walks a continuous `q ∈ (-1, 1)` via [`Self::step_target`].
#[derive(Debug, Clone)]
pub struct MicrostructureSim {
    config: MicrostructureConfig,
    window: ObservationWindow,
    mid: f64,
    inventory: f32,
    step: usize,
    rng_state: u64,
    episode_index: u64,
    episode_reward: f32,
    tape: Option<TickTape>,
    tape_half_spread_bps: Option<f32>,
    market_context: MarketContextState,
    prev_tick_ts_ms: Option<i64>,
    last_dt_secs: f32,
}

impl MicrostructureSim {
    pub fn new(config: MicrostructureConfig) -> Self {
        let mut sim = Self {
            rng_state: config.seed,
            config,
            window: ObservationWindow::new(1),
            mid: 0.0,
            inventory: 0.0,
            step: 0,
            episode_index: 0,
            episode_reward: 0.0,
            tape: None,
            tape_half_spread_bps: None,
            market_context: MarketContextState::default(),
            prev_tick_ts_ms: None,
            last_dt_secs: 1.0,
        };
        sim.window = ObservationWindow::new(sim.config.window_frames);
        let _ = sim.reset();
        sim
    }

    /// Drive the same MDP from stored ClickHouse / sim ticks (no second market model).
    pub fn with_tape(config: MicrostructureConfig, tape: TickTape) -> Self {
        let mut sim = Self::new(config);
        sim.tape = Some(tape);
        let _ = sim.reset();
        sim
    }

    pub fn config(&self) -> &MicrostructureConfig {
        &self.config
    }

    pub fn position(&self) -> i8 {
        self.inventory.round().clamp(-1.0, 1.0) as i8
    }

    /// Continuous inventory `q` used by the ladder walk and Gaussian policy.
    pub fn inventory(&self) -> f32 {
        self.inventory
    }

    pub fn mid(&self) -> f32 {
        self.mid as f32
    }

    pub fn observation(&self) -> Vec<f32> {
        self.window.flattened()
    }

    /// Parallel ladder frame (`V × [v, α_ask, α_bid, Δα, q]` + 6-D market context).
    /// Stream 7-D obs stay separate.
    pub fn ladder_observation(&self) -> Vec<f32> {
        ladder_features_with_context(&self.ladder_spec(), self.inventory, &self.market_context).0
    }

    /// Current rolling volatility estimate (`EMA(|ret_bps|)`) in basis points.
    pub fn current_vol_ema_bps(&self) -> f32 {
        self.market_context.vol_ema_bps()
    }

    /// Elapsed seconds between the previous tape tick and the current tick
    /// (clamped to `[MIN_TICK_DT_SECS, MAX_TICK_DT_SECS]`; `1.0` on reset or
    /// synthetic ticks without timestamps).
    pub fn last_dt_secs(&self) -> f32 {
        self.last_dt_secs
    }

    fn update_dt_from_ts(&mut self, ts_ms: i64) {
        if ts_ms > 0 {
            if let Some(prev) = self.prev_tick_ts_ms {
                let diff_ms = ts_ms.saturating_sub(prev);
                self.last_dt_secs =
                    (diff_ms as f32 / 1000.0).clamp(MIN_TICK_DT_SECS, MAX_TICK_DT_SECS);
            } else {
                self.last_dt_secs = 1.0;
            }
            self.prev_tick_ts_ms = Some(ts_ms);
        } else {
            self.last_dt_secs = 1.0;
        }
    }

    pub fn ladder_spec(&self) -> DepthLadderSpec {
        let mut spec = self.config.ladder_spec();
        if let Some(half_bps) = self.tape_half_spread_bps {
            if half_bps.is_finite() && half_bps > 0.0 {
                spec.delta = half_bps;
            }
        }
        spec
    }

    pub fn episode_seed(&self) -> u64 {
        self.rng_state
    }

    /// Start a new episode; returns the initial stream observation.
    pub fn reset(&mut self) -> Vec<f32> {
        self.mid = f64::from(self.config.initial_mid);
        self.inventory = 0.0;
        self.step = 0;
        self.episode_reward = 0.0;
        self.tape_half_spread_bps = None;
        self.market_context.reset();
        self.prev_tick_ts_ms = None;
        self.last_dt_secs = 1.0;
        if self.config.resample_episode_seeds {
            self.rng_state = self.config.seed.wrapping_add(self.episode_index);
            self.episode_index = self.episode_index.wrapping_add(1);
        } else {
            self.rng_state = self.config.seed;
        }
        self.window = ObservationWindow::new(self.config.window_frames);
        if let Some(tape) = &mut self.tape {
            tape.reset();
        }
        for _ in 0..self.config.window_frames.max(1) {
            self.push_depth_frame();
        }
        self.observation()
    }

    /// Apply a discrete action, advance the latent mid, and return step output.
    ///
    /// Hold keeps the current inventory; Buy/Sell snap to `±1` (WP-022).
    pub fn step(&mut self, action: Action) -> StepResult {
        let target = match action {
            Action::Hold => self.inventory,
            Action::Buy => 1.0,
            Action::Sell => -1.0,
        };
        self.step_target(target)
    }

    /// Walk inventory `q → a`, pay the WP-032 level integral (in bps), then
    /// mark mid in relative bps.
    ///
    /// `a` is clamped into `[-1, 1]`. Reward is
    /// `q_new · ((mid - old_mid) / old_mid) · 10_000 − Δcost_bps`.
    pub fn step_target(&mut self, target: f32) -> StepResult {
        let old_mid = self.mid;
        let old_q = self.inventory;
        let new_q = clamp_inventory_target(target);
        let delta_cost = self.ladder_spec().walk_cost(old_q, new_q);
        self.inventory = new_q;
        if self.tape.is_some() {
            self.advance_from_tape();
        } else {
            self.advance_mid();
            self.push_depth_frame();
        }
        let return_bps = relative_return_bps_f64(old_mid, self.mid);
        let reward = self.inventory * return_bps - delta_cost;
        self.episode_reward += reward;
        self.step += 1;
        let tape_done = self.tape.as_ref().is_some_and(|t| t.remaining() == 0);
        let done = self.step >= self.config.episode_steps || tape_done;
        StepResult {
            observation: self.observation(),
            reward,
            done,
        }
    }

    /// Consume stats when an episode ends.
    pub fn finish_episode(&self) -> MicrostructureStats {
        MicrostructureStats {
            total_reward: self.episode_reward,
            steps: self.step,
            final_mid: self.mid as f32,
            final_position: self.position(),
        }
    }

    fn advance_mid(&mut self) {
        let ret_bps = f64::from(self.config.mid_drift)
            + f64::from(self.config.mid_noise) * f64::from(self.next_unit_noise());
        let min_mid = (f64::from(self.config.initial_mid).abs() * 1e-8).max(1e-12);
        self.mid = (self.mid * (1.0 + ret_bps / f64::from(BPS_SCALE))).max(min_mid);
    }

    /// Current book as the shared [`TickRow`] (same bag written to ClickHouse).
    pub fn last_tick(&self, session_id: &str, source: &str) -> TickRow {
        TickRow::from_depth_event(
            &self.depth_event(),
            "sim",
            source,
            session_id,
            now_ts_ms() + self.step as i64,
        )
        .expect("sim depth always yields a tick")
    }

    fn advance_from_tape(&mut self) {
        let mut consumed = None;
        if let Some(tape) = &mut self.tape {
            if let Some(row) = tape.next() {
                let ts_ms = row.ts_ms;
                let mid = row.mid;
                let half_bps = if row.spread > 0.0
                    && row.mid > 0.0
                    && row.spread.is_finite()
                    && row.mid.is_finite()
                {
                    let h = (((row.spread / 2.0) / row.mid) * f64::from(BPS_SCALE)) as f32;
                    Some(h)
                } else {
                    None
                };
                let bid_qty = row.bid_qty;
                let ask_qty = row.ask_qty;
                let frame = row.to_features();
                consumed = Some((ts_ms, mid, half_bps, bid_qty, ask_qty, frame));
            }
        }
        if let Some((ts_ms, mid, half_bps_opt, bid_qty, ask_qty, frame)) = consumed {
            self.mid = mid;
            let half_bps = match half_bps_opt {
                Some(h) => {
                    self.tape_half_spread_bps = Some(h);
                    h
                }
                None => self.config.trade_cost,
            };
            self.market_context.update(mid, half_bps, bid_qty, ask_qty);
            self.update_dt_from_ts(ts_ms);
            if let Some(frame) = frame {
                self.window.push(frame);
                return;
            }
        }
        self.push_depth_frame();
    }

    fn push_depth_frame(&mut self) {
        let mut consumed = None;
        if let Some(tape) = &mut self.tape {
            if let Some(row) = tape.next() {
                let ts_ms = row.ts_ms;
                let mid = row.mid;
                let half_bps = if row.spread > 0.0
                    && row.mid > 0.0
                    && row.spread.is_finite()
                    && row.mid.is_finite()
                {
                    let h = (((row.spread / 2.0) / row.mid) * f64::from(BPS_SCALE)) as f32;
                    Some(h)
                } else {
                    None
                };
                let bid_qty = row.bid_qty;
                let ask_qty = row.ask_qty;
                let frame = row.to_features();
                consumed = Some((ts_ms, mid, half_bps, bid_qty, ask_qty, frame));
            }
        }
        if let Some((ts_ms, mid, half_bps_opt, bid_qty, ask_qty, frame)) = consumed {
            self.mid = mid;
            let half_bps = match half_bps_opt {
                Some(h) => {
                    self.tape_half_spread_bps = Some(h);
                    h
                }
                None => self.config.trade_cost,
            };
            self.market_context.update(mid, half_bps, bid_qty, ask_qty);
            self.update_dt_from_ts(ts_ms);
            if let Some(frame) = frame {
                self.window.push(frame);
                return;
            }
        }
        self.last_dt_secs = 1.0;
        let half_bps = self.ladder_spec().delta;
        let qty = f64::from(self.config.ladder_spec().rung_width());
        self.market_context.update(self.mid, half_bps, qty, qty);
        let event = self.depth_event();
        if let Some(frame) = features_from_event(&event) {
            self.window.push(frame);
        }
    }

    fn depth_event(&self) -> StreamEvent {
        let spec = self.config.ladder_spec();
        let qty = format!("{:.4}", spec.rung_width());
        let mut bids = Vec::with_capacity(spec.rung_count());
        let mut asks = Vec::with_capacity(spec.rung_count());
        let min_price = (self.mid.abs() * 1e-8).max(1e-12);
        for k in 0..spec.rung_count() {
            let extra = self.mid
                * (f64::from(spec.lambda) * f64::from(spec.rung_v(k)) / f64::from(BPS_SCALE));
            let bid = (self.mid - f64::from(self.config.half_spread) - extra).max(min_price);
            let ask = self.mid + f64::from(self.config.half_spread) + extra;
            bids.push(PriceLevel {
                price: format!("{bid}"),
                qty: qty.clone(),
            });
            asks.push(PriceLevel {
                price: format!("{ask}"),
                qty: qty.clone(),
            });
        }
        StreamEvent::Depth(DepthUpdate {
            symbol: self.config.symbol.clone(),
            bids,
            asks,
            update_id: Some(self.step as u64),
        })
    }

    fn next_unit_noise(&mut self) -> f32 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1);
        ((self.rng_state >> 32) as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

fn relative_return_bps_f64(old_mid: f64, new_mid: f64) -> f32 {
    if old_mid > 0.0 && new_mid > 0.0 && old_mid.is_finite() && new_mid.is_finite() {
        (((new_mid - old_mid) / old_mid) * f64::from(BPS_SCALE)) as f32
    } else {
        0.0
    }
}

/// Synthetic tail-event stress regimes for black-swan replay training and benchmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlackSwanScenario {
    /// Sudden gap down (~12%) with 5x spread blowout and violent partial V-bounce.
    FlashCrash,
    /// Book depth dries up (8x spread widening) with severe mean-reverting whipsaw.
    LiquidityFreeze,
    /// Vertical short-squeeze melt-up (~15%) with widening spread and jump clusters.
    MeltUpSqueeze,
}

impl BlackSwanScenario {
    pub fn as_tag(self) -> &'static str {
        match self {
            Self::FlashCrash => "flash-crash",
            Self::LiquidityFreeze => "liquidity-freeze",
            Self::MeltUpSqueeze => "melt-up-squeeze",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "flash-crash" | "flash_crash" | "crash" => Some(Self::FlashCrash),
            "liquidity-freeze" | "liquidity_freeze" | "freeze" => Some(Self::LiquidityFreeze),
            "melt-up-squeeze" | "melt_up_squeeze" | "melt-up" | "squeeze" => {
                Some(Self::MeltUpSqueeze)
            }
            _ => None,
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::FlashCrash, Self::LiquidityFreeze, Self::MeltUpSqueeze]
    }
}

/// Generate a deterministic synthetic black-swan tick tape with shock moves and
/// spread blowouts so the replay buffer can train and benchmark tail-risk handling.
pub fn generate_black_swan_ticks(
    scenario: BlackSwanScenario,
    symbol: &str,
    session_id: &str,
    steps: usize,
    base_mid: f64,
    base_half_spread: f64,
    seed: u64,
) -> Vec<TickRow> {
    let steps = steps.max(16);
    let base_mid = if base_mid > 0.0 { base_mid } else { 100.0 };
    let base_half_spread = if base_half_spread > 0.0 {
        base_half_spread
    } else {
        0.5
    };
    let start_ts = now_ts_ms();
    let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut next_noise = || -> f64 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (((state >> 32) as f64 / u32::MAX as f64) * 2.0) - 1.0
    };

    let mut mid = base_mid;
    let mut rows = Vec::with_capacity(steps + 1);
    let shock_start = steps / 4;
    let shock_end = steps / 2;

    for i in 0..=steps {
        let in_shock = i >= shock_start && i <= shock_end;
        let post_shock = i > shock_end;
        let (drift_pct, vol_pct, spread_mult, qty_scale) = match scenario {
            BlackSwanScenario::FlashCrash => {
                if in_shock {
                    let shock_len = (shock_end - shock_start).max(1) as f64;
                    (-0.14 / shock_len, 0.008, 5.0, 0.15)
                } else if post_shock {
                    let rec_len = (steps - shock_end).max(1) as f64;
                    (0.06 / rec_len, 0.005, 2.5, 0.4)
                } else {
                    (0.0, 0.001, 1.0, 1.0)
                }
            }
            BlackSwanScenario::LiquidityFreeze => {
                if in_shock {
                    let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                    (sign * 0.015, 0.012, 8.0, 0.05)
                } else if post_shock {
                    (0.0, 0.004, 3.0, 0.3)
                } else {
                    (0.0, 0.001, 1.0, 1.0)
                }
            }
            BlackSwanScenario::MeltUpSqueeze => {
                if in_shock {
                    let shock_len = (shock_end - shock_start).max(1) as f64;
                    (0.16 / shock_len, 0.009, 4.5, 0.2)
                } else if post_shock {
                    let rec_len = (steps - shock_end).max(1) as f64;
                    (-0.04 / rec_len, 0.005, 2.0, 0.5)
                } else {
                    (0.0, 0.001, 1.0, 1.0)
                }
            }
        };

        if i > 0 {
            let pct_move = drift_pct + vol_pct * next_noise();
            mid = (mid * (1.0 + pct_move)).max(base_mid * 0.05);
        }
        let min_price = (base_mid * 1e-8).max(1e-12);
        let half_spread = (base_half_spread * spread_mult).max(min_price);
        let bid = (mid - half_spread).max(min_price);
        let ask = mid + half_spread;
        let qty = (1.0_f64 * qty_scale).max(0.01);
        let event = StreamEvent::Depth(DepthUpdate {
            symbol: symbol.trim().to_ascii_uppercase(),
            bids: vec![PriceLevel {
                price: format!("{bid}"),
                qty: format!("{qty:.4}"),
            }],
            asks: vec![PriceLevel {
                price: format!("{ask}"),
                qty: format!("{qty:.4}"),
            }],
            update_id: Some(i as u64),
        });
        if let Some(row) = TickRow::from_depth_event(
            &event,
            "sim",
            &format!("black-swan:{}", scenario.as_tag()),
            session_id,
            start_ts + (i as i64) * 1000,
        ) {
            rows.push(row);
        }
    }
    rows
}

/// Summary when a tick batch crosses black-swan shock or spread thresholds.
#[derive(Debug, Clone, PartialEq)]
pub struct BlackSwanDetection {
    pub peak_return_bps: f64,
    pub peak_spread_bps: f64,
    pub reason: String,
}

/// Inspect a tick slice for black-swan behavior (large net/range mid shock or
/// extreme spread blowout). Returns `Some` when either threshold is exceeded.
pub fn detect_black_swan_anomaly(
    rows: &[TickRow],
    return_bps_threshold: f64,
    spread_bps_threshold: f64,
) -> Option<BlackSwanDetection> {
    if rows.len() < 2 {
        return None;
    }
    let mut min_mid = f64::INFINITY;
    let mut max_mid = 0.0_f64;
    let mut peak_spread_bps = 0.0_f64;

    for row in rows {
        if !row.mid.is_finite() || row.mid <= 0.0 {
            continue;
        }
        min_mid = min_mid.min(row.mid);
        max_mid = max_mid.max(row.mid);
        if row.spread.is_finite() && row.spread >= 0.0 {
            let spread_bps = (row.spread / row.mid) * 10_000.0;
            peak_spread_bps = peak_spread_bps.max(spread_bps);
        }
    }
    if !min_mid.is_finite() || min_mid <= 0.0 || max_mid <= 0.0 {
        return None;
    }
    let peak_return_bps = ((max_mid - min_mid) / min_mid) * 10_000.0;
    let mut reasons = Vec::new();
    if return_bps_threshold > 0.0 && peak_return_bps >= return_bps_threshold {
        reasons.push(format!(
            "mid_range={peak_return_bps:.1}bps>={return_bps_threshold:.1}bps"
        ));
    }
    if spread_bps_threshold > 0.0 && peak_spread_bps >= spread_bps_threshold {
        reasons.push(format!(
            "spread={peak_spread_bps:.1}bps>={spread_bps_threshold:.1}bps"
        ));
    }
    if reasons.is_empty() {
        None
    } else {
        Some(BlackSwanDetection {
            peak_return_bps,
            peak_spread_bps,
            reason: reasons.join(", "),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_observation_matches_feature_dim() {
        let sim = MicrostructureSim::new(MicrostructureConfig {
            window_frames: 2,
            ..Default::default()
        });
        assert_eq!(sim.observation().len(), FEATURES_PER_FRAME * 2);
    }

    #[test]
    fn long_position_earns_when_mid_rises() {
        let mut sim = MicrostructureSim::new(MicrostructureConfig {
            mid_drift: 5.0,
            mid_noise: 0.0,
            trade_cost: 0.0,
            episode_steps: 4,
            ..Default::default()
        });
        sim.reset();
        let r = sim.step(Action::Buy).reward;
        assert!(r > 0.0, "long should profit when mid rises: {r}");
    }

    #[test]
    fn episode_terminates_at_configured_horizon() {
        let mut sim = MicrostructureSim::new(MicrostructureConfig {
            episode_steps: 3,
            mid_noise: 0.0,
            ..Default::default()
        });
        sim.reset();
        assert!(!sim.step(Action::Hold).done);
        assert!(!sim.step(Action::Hold).done);
        assert!(sim.step(Action::Hold).done);
    }

    #[test]
    fn depth_features_include_mid_and_spread() {
        let sim = MicrostructureSim::new(MicrostructureConfig {
            initial_mid: 200.0,
            half_spread: 1.0,
            ..Default::default()
        });
        let obs = sim.observation();
        assert_eq!(obs.len(), FEATURES_PER_FRAME);
        assert!((obs[4] - 2.0).abs() < f32::EPSILON); // spread
        assert!((obs[5] - 200.0).abs() < f32::EPSILON); // mid
    }

    #[test]
    fn hold_baseline_zero_reward_on_zero_drift() {
        let config = MicrostructureConfig {
            episode_steps: 64,
            mid_noise: 0.0,
            ..Default::default()
        };
        let stats = run_baseline_episode(&config, 1000, BaselinePolicy::Hold);
        assert_eq!(stats.steps, 64);
        assert_eq!(stats.trades, 0);
        assert!((stats.total_reward).abs() < f32::EPSILON);
    }

    #[test]
    fn tape_replays_stored_mids() {
        let mut gen = MicrostructureSim::new(MicrostructureConfig {
            mid_noise: 0.0,
            mid_drift: 0.5,
            episode_steps: 4,
            ..Default::default()
        });
        gen.reset();
        let mut rows = vec![gen.last_tick("tape-test", "sim")];
        for _ in 0..4 {
            gen.step(Action::Hold);
            rows.push(gen.last_tick("tape-test", "sim"));
        }
        let expected_mid = rows.last().unwrap().mid;
        let mut replayed = MicrostructureSim::with_tape(
            MicrostructureConfig {
                mid_noise: 0.0,
                episode_steps: 8,
                ..Default::default()
            },
            TickTape::new(rows),
        );
        while !replayed.step(Action::Hold).done {}
        assert!((replayed.mid() as f64 - expected_mid).abs() < 1e-3);
    }

    #[test]
    fn oracle_matches_analytic_estimate_without_noise() {
        let config = MicrostructureConfig {
            episode_steps: 128,
            mid_drift: 0.1,
            mid_noise: 0.0,
            trade_cost: 0.5,
            resample_episode_seeds: false,
            ..Default::default()
        };
        let stats = run_baseline_episode(&config, 2000, BaselinePolicy::Oracle);
        let expected = oracle_reward_estimate(&config);
        assert!(
            (stats.total_reward - expected).abs() < 0.05,
            "{} vs {expected}",
            stats.total_reward
        );
        assert_eq!(stats.trades, 1);
        let flat = config.trade_cost + 0.5 * config.lambda;
        assert!((expected - (12.8 - flat)).abs() < 1e-5);
    }

    #[test]
    fn unit_lot_compat_matches_flat_trade_cost() {
        let config = MicrostructureConfig {
            lambda: 0.0,
            trade_cost: 0.5,
            mid_drift: 0.1,
            mid_noise: 0.0,
            episode_steps: 16,
            resample_episode_seeds: false,
            ..Default::default()
        };
        let stats = run_baseline_episode(&config, 7, BaselinePolicy::Oracle);
        let expected = oracle_reward_estimate(&config);
        assert!(
            (stats.total_reward - expected).abs() < 1e-4,
            "oracle {} vs estimate {expected} (steps={} trades={})",
            stats.total_reward,
            stats.steps,
            stats.trades
        );
        assert!((expected - (config.episode_steps as f32 * 0.1 - 0.5)).abs() < 1e-5);
    }

    #[test]
    fn buy_pays_ladder_integral_not_mid() {
        let mut sim = MicrostructureSim::new(MicrostructureConfig {
            mid_drift: 0.0,
            mid_noise: 0.0,
            trade_cost: 0.5,
            lambda: 0.25,
            episode_steps: 4,
            resample_episode_seeds: false,
            ..Default::default()
        });
        sim.reset();
        let result = sim.step(Action::Buy);
        let expected_cost = 0.5 + 0.5 * 0.25;
        assert!(
            (result.reward + expected_cost).abs() < 1e-5,
            "reward {} should be -∫α = -{expected_cost} when Δmid=0",
            result.reward
        );
        assert_eq!(sim.position(), 1);
    }

    #[test]
    fn ladder_observation_is_parallel_to_stream_features() {
        let sim = MicrostructureSim::new(MicrostructureConfig {
            window_frames: 2,
            rung_count: 4,
            rung_width: 0.5,
            lambda: 0.25,
            trade_cost: 0.5,
            resample_episode_seeds: false,
            ..Default::default()
        });
        assert_eq!(sim.observation().len(), FEATURES_PER_FRAME * 2);
        let ladder = sim.ladder_observation();
        assert_eq!(
            ladder.len(),
            4 * LADDER_FEATURES_PER_RUNG + MARKET_CONTEXT_FEATURES
        );
        assert!((ladder[3] - (0.125_f32 / 10.0).tanh()).abs() < 1e-6);
        assert!((ladder[4] - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn ladder_observation_exposes_crash_and_squeeze_momentum() {
        let cfg = MicrostructureConfig::default();
        let crash_rows = generate_black_swan_ticks(
            BlackSwanScenario::FlashCrash,
            "SYNTHUSDT",
            "crash-ctx",
            64,
            100.0,
            0.05,
            13,
        );
        let squeeze_rows = generate_black_swan_ticks(
            BlackSwanScenario::MeltUpSqueeze,
            "SYNTHUSDT",
            "squeeze-ctx",
            64,
            100.0,
            0.05,
            13,
        );
        let ctx_offset = cfg.rung_count * LADDER_FEATURES_PER_RUNG;
        let mut crash_fast = 0.0_f32;
        let mut squeeze_fast = 0.0_f32;
        run_tape_episode_with_targets(&cfg, TickTape::new(crash_rows), |step, obs| {
            if step == 28 {
                crash_fast = obs[ctx_offset + 1];
            }
            0.0
        });
        run_tape_episode_with_targets(&cfg, TickTape::new(squeeze_rows), |step, obs| {
            if step == 28 {
                squeeze_fast = obs[ctx_offset + 1];
            }
            0.0
        });
        assert!(
            crash_fast < -0.3,
            "expected negative crash momentum, got {crash_fast}"
        );
        assert!(
            squeeze_fast > 0.3,
            "expected positive squeeze momentum, got {squeeze_fast}"
        );
    }

    #[test]
    fn reset_resamples_mid_path_seeds() {
        let mut sim = MicrostructureSim::new(MicrostructureConfig {
            mid_noise: 1.0,
            mid_drift: 0.0,
            episode_steps: 2,
            resample_episode_seeds: true,
            seed: 11,
            ..Default::default()
        });
        let mut mids = Vec::new();
        for _ in 0..4 {
            sim.reset();
            sim.step(Action::Hold);
            mids.push(sim.mid());
        }
        let unique = mids
            .iter()
            .map(|m| (m * 1e4).round() as i32)
            .collect::<std::collections::BTreeSet<_>>();
        assert!(
            unique.len() > 1,
            "resampled episodes must not share one mid path: {mids:?}"
        );
    }

    #[test]
    fn step_target_pays_ladder_integral() {
        let mut sim = MicrostructureSim::new(MicrostructureConfig {
            mid_drift: 0.0,
            mid_noise: 0.0,
            trade_cost: 0.5,
            lambda: 0.25,
            episode_steps: 4,
            resample_episode_seeds: false,
            ..Default::default()
        });
        sim.reset();
        let target = 0.4;
        let expected = sim.ladder_spec().walk_cost(0.0, target);
        let result = sim.step_target(target);
        assert!((sim.inventory() - target).abs() < 1e-6);
        assert!(
            (result.reward + expected).abs() < 1e-5,
            "reward {} should be -∫α = -{expected}",
            result.reward
        );
    }

    #[test]
    fn hold_target_zero_keeps_flat_inventory() {
        let config = MicrostructureConfig {
            episode_steps: 8,
            mid_noise: 0.0,
            lambda: 0.25,
            resample_episode_seeds: false,
            ..Default::default()
        };
        let stats = run_episode_with_targets(&config, 3, |_, _| 0.0);
        assert_eq!(stats.trades, 0);
        assert!(stats.mean_abs_inventory.abs() < 1e-6);
        assert!(stats.mean_inventory.abs() < 1e-6);
        assert!(stats.turnover.abs() < 1e-6);
        assert!(stats.total_reward.abs() < 1e-6);
    }

    #[test]
    fn tape_walk_zero_one_zero_records_turnover_and_signed_mean_inventory() {
        let config = MicrostructureConfig {
            episode_steps: 8,
            mid_noise: 0.0,
            mid_drift: 0.0,
            lambda: 0.0,
            trade_cost: 0.0,
            resample_episode_seeds: false,
            ..Default::default()
        };
        let rows = generate_resampled_tick_rows(&config, "turnover-walk", 1, 8);
        assert!(rows.len() >= 2);
        let stats =
            run_tape_episode_with_targets(&config, TickTape::new(rows), |step, _| match step {
                0 => 1.0,
                1 => 0.0,
                _ => 0.0,
            });
        assert!(
            (stats.turnover - 2.0).abs() < 1e-4,
            "0→1→0 walk must accumulate turnover ≈ 2, got {}",
            stats.turnover
        );
        assert_eq!(stats.trades, 2);
        assert!(
            stats.mean_inventory.is_finite(),
            "signed mean inventory must be finite, got {}",
            stats.mean_inventory
        );
        assert!(stats.mean_inventory.abs() > 1e-6);
    }

    #[test]
    fn opposite_signed_mid_drift_oracles_produce_opposite_signed_mean_inventory() {
        let long_cfg = MicrostructureConfig {
            mid_drift: 8.0,
            mid_noise: 0.0,
            episode_steps: 16,
            resample_episode_seeds: false,
            trade_cost: 0.0,
            lambda: 0.0,
            ..Default::default()
        };
        let mut short_cfg = long_cfg.clone();
        short_cfg.mid_drift = -8.0;
        let long_stats = run_baseline_episode(&long_cfg, 11, BaselinePolicy::Oracle);
        let short_stats = run_baseline_episode(&short_cfg, 11, BaselinePolicy::Oracle);
        assert!(
            long_stats.mean_inventory > 0.5,
            "oracle long on +drift must have positive mean_q, got {}",
            long_stats.mean_inventory
        );
        assert!(
            short_stats.mean_inventory < -0.5,
            "oracle short on -drift must have negative mean_q, got {}",
            short_stats.mean_inventory
        );
        assert!(
            long_stats.mean_inventory.signum() != short_stats.mean_inventory.signum(),
            "signed mean inventory must flip with oracle direction: {} vs {}",
            long_stats.mean_inventory,
            short_stats.mean_inventory
        );
    }

    #[test]
    fn resampled_tick_rows_use_several_seeds() {
        let config = MicrostructureConfig {
            mid_noise: 0.5,
            episode_steps: 4,
            resample_episode_seeds: true,
            ..Default::default()
        };
        let rows = generate_resampled_tick_rows(&config, "ladder-test", 3, 4);
        assert!(rows.len() >= 15);
        let mids: std::collections::BTreeSet<i64> =
            rows.iter().map(|r| (r.mid * 1e4).round() as i64).collect();
        assert!(
            mids.len() > 2,
            "expected several mid values from resampled seeds, got {mids:?}"
        );
    }

    #[test]
    fn black_swan_generator_triggers_anomaly_detector() {
        for scenario in BlackSwanScenario::all() {
            let rows =
                generate_black_swan_ticks(scenario, "SYNTHUSDT", "bs-test", 64, 100.0, 0.5, 42);
            assert_eq!(rows.len(), 65);
            let detected = detect_black_swan_anomaly(&rows, 300.0, 200.0)
                .unwrap_or_else(|| panic!("scenario {:?} should trigger detector", scenario));
            assert!(detected.peak_spread_bps >= 200.0 || detected.peak_return_bps >= 300.0);
        }
    }

    #[test]
    fn noise_is_zero_mean_symmetric_and_melt_up_rallies_while_crash_drops() {
        let mut sim = MicrostructureSim::new(MicrostructureConfig {
            mid_drift: 0.0,
            mid_noise: 5.0,
            seed: 123,
            ..Default::default()
        });
        let mut sum = 0.0_f64;
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for _ in 0..2000 {
            let v = sim.next_unit_noise();
            sum += f64::from(v);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        let mean = sum / 2000.0;
        assert!(mean.abs() < 0.08, "noise must be zero-mean, got {mean}");
        assert!(
            min_v < -0.9 && max_v > 0.9,
            "noise must span [-1, 1], got [{min_v}, {max_v}]"
        );

        let crash = generate_black_swan_ticks(
            BlackSwanScenario::FlashCrash,
            "SYNTHUSDT",
            "sym-crash",
            128,
            100.0,
            0.5,
            7002,
        );
        let squeeze = generate_black_swan_ticks(
            BlackSwanScenario::MeltUpSqueeze,
            "SYNTHUSDT",
            "sym-squeeze",
            128,
            100.0,
            0.5,
            7004,
        );
        assert!(
            crash.last().unwrap().mid < 96.0,
            "flash crash must drop below 100, got {}",
            crash.last().unwrap().mid
        );
        assert!(
            squeeze.last().unwrap().mid > 106.0,
            "melt-up squeeze must rally above 100, got {}",
            squeeze.last().unwrap().mid
        );
    }

    #[test]
    fn tape_episode_reflects_spread_blowout_and_drawdown() {
        let rows = generate_black_swan_ticks(
            BlackSwanScenario::FlashCrash,
            "SYNTHUSDT",
            "bs-eval",
            48,
            100.0,
            0.5,
            7,
        );
        let config = MicrostructureConfig::default();
        // Holding long through a flash crash should incur positive max_drawdown.
        let long_stats =
            run_tape_episode_with_targets(&config, TickTape::new(rows.clone()), |_, _| 1.0);
        let hold_stats = run_tape_episode_with_targets(&config, TickTape::new(rows), |_, _| 0.0);
        assert!(
            long_stats.max_drawdown > 100.0,
            "expected bps drawdown on long in crash: {:?}",
            long_stats
        );
        assert!(hold_stats.total_reward.abs() < 1e-5);
        assert!(hold_stats.max_drawdown.abs() < 1e-5);
    }

    #[test]
    fn tape_episode_is_pair_price_magnitude_invariant() {
        let base_rows = generate_black_swan_ticks(
            BlackSwanScenario::FlashCrash,
            "SYNTHUSDT",
            "scale-base",
            48,
            100.0,
            0.05,
            19,
        );
        let scale_rows = |sym: &str, factor: f64| -> Vec<TickRow> {
            base_rows
                .iter()
                .map(|r| {
                    let mut c = r.clone();
                    c.symbol = sym.into();
                    c.price *= factor;
                    c.bid *= factor;
                    c.ask *= factor;
                    c.mid *= factor;
                    c.spread *= factor;
                    c
                })
                .collect()
        };

        let cfg = MicrostructureConfig::default();
        let mut obs_low = Vec::new();
        let mut obs_mid = Vec::new();
        let mut obs_high = Vec::new();

        let stats_low = run_tape_episode_with_targets(
            &cfg,
            TickTape::new(scale_rows("DOGEUSDT", 0.0015)),
            |step, ladder| {
                if step == 20 {
                    obs_low = ladder.to_vec();
                }
                if step < 15 {
                    0.6
                } else {
                    -0.4
                }
            },
        );
        let stats_mid = run_tape_episode_with_targets(
            &cfg,
            TickTape::new(base_rows.clone()),
            |step, ladder| {
                if step == 20 {
                    obs_mid = ladder.to_vec();
                }
                if step < 15 {
                    0.6
                } else {
                    -0.4
                }
            },
        );
        let stats_high = run_tape_episode_with_targets(
            &cfg,
            TickTape::new(scale_rows("BTCUSDT", 950.0)),
            |step, ladder| {
                if step == 20 {
                    obs_high = ladder.to_vec();
                }
                if step < 15 {
                    0.6
                } else {
                    -0.4
                }
            },
        );

        assert!(!obs_mid.is_empty());
        for i in 0..obs_mid.len() {
            assert!(
                (obs_low[i] - obs_mid[i]).abs() < 1e-3,
                "low vs mid obs[{i}]"
            );
            assert!(
                (obs_high[i] - obs_mid[i]).abs() < 1e-3,
                "high vs mid obs[{i}]"
            );
        }
        assert!(
            (stats_low.total_reward - stats_mid.total_reward).abs() < 1e-2,
            "low {} vs mid {}",
            stats_low.total_reward,
            stats_mid.total_reward
        );
        assert!(
            (stats_high.total_reward - stats_mid.total_reward).abs() < 1e-2,
            "high {} vs mid {}",
            stats_high.total_reward,
            stats_mid.total_reward
        );
        assert!((stats_low.max_drawdown - stats_mid.max_drawdown).abs() < 1e-2);
        assert!((stats_high.max_drawdown - stats_mid.max_drawdown).abs() < 1e-2);
    }

    #[test]
    fn synthetic_sim_is_initial_mid_invariant() {
        let run_for_mid = |initial_mid: f32| {
            let cfg = MicrostructureConfig {
                initial_mid,
                half_spread: initial_mid * 0.0005,
                mid_drift: 2.0,
                mid_noise: 5.0,
                trade_cost: 5.0,
                lambda: 2.5,
                episode_steps: 32,
                resample_episode_seeds: false,
                ..Default::default()
            };
            run_episode_with_targets(&cfg, 99, |step, _| if step % 4 == 0 { 0.5 } else { 0.25 })
        };
        let s_low = run_for_mid(0.05);
        let s_mid = run_for_mid(100.0);
        let s_high = run_for_mid(100_000.0);
        assert!((s_low.total_reward - s_mid.total_reward).abs() < 1e-3);
        assert!((s_high.total_reward - s_mid.total_reward).abs() < 1e-3);
    }
}
