//! WoLF-PPO path for the WP-033 tanh-Gaussian inventory policy.
//!
//! On-policy transitions store `action: f32` (target inventory). Matrix-game
//! self-play and live `PolicyProvider` stay on the categorical 3-logit path.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tch::{nn, nn::OptimizerConfig, Device, Kind, Tensor};

use crate::hl_gauss::{fill_hl_gauss_target_probs_f32, HlGaussSpec};
use crate::ppo::{
    GaussianActorCritic, PpoConfig, RolloutBatch, RungLiquidGaussian, TemporalLiquidState,
    WolfPpoConfig,
};
use crate::replay::{
    slice_bench_score, SliceBenchmarkResult, SliceSamplingPolicy, TickSliceReplayBuffer,
};
use crate::sim::{
    clamp_inventory_target, run_episode_with_targets, run_tape_episode_with_targets,
    run_tape_episode_with_targets_and_dt, MicrostructureConfig, MicrostructureSim,
    MicrostructureStats,
};

use super::checkpoint::{
    load_checkpoint, resolve_inference_checkpoint, save_checkpoint,
    save_checkpoint_with_fingerprint, BEST_CHECKPOINT, FINAL_CHECKPOINT, LATEST_CHECKPOINT,
};
use super::driver::TrainMetrics;
use super::rollout::{compute_gae, OnPolicyTransition, StepOutput};

/// Scale factor mapping raw bps rewards into percentage points (`100 bps = 1.0`)
/// for GAE / critic stability. Evaluation rewards remain in unscaled bps.
pub const GAUSSIAN_REWARD_SCALE: f32 = 0.01;

/// Global gradient-norm clip threshold for continuous Gaussian PPO updates.
pub const GAUSSIAN_MAX_GRAD_NORM: f64 = 0.5;

/// Gentle L2 penalty on pre-tanh `μ` so `tanh(μ)` cannot saturate into dead
/// boundary plateaus (`|μ| >> 5`, `d(tanh)/dμ ≈ 0`).
pub const GAUSSIAN_MU_REG_COEF: f64 = 5e-3;

/// Temporal smoothness penalty on tick-to-tick `μ_t - μ_{t-1}` changes.
///
/// Disabled (`0.0`) after SIM `P1/P2` showed a global `(μ_t - μ_{t-1})²` term
/// gives zero penalty to a stuck constant `q = ±1` sign lock while penalizing
/// decisive `0 -> ±1` shock transitions.
pub const GAUSSIAN_MU_SMOOTH_COEF: f64 = 0.0;

/// Default cosine LR decay horizon (in PPO updates) for recurrent temporal CfC
/// liquid training so a 3600s weekday slice (~9k updates) finishes cosine
/// decay without basin oscillation. SIM `P3-a2` held full LR through the
/// post-peak collapse because 40% of 20,000 = 8,000.
pub const DEFAULT_LIQUID_LR_DECAY_UPDATES: usize = 9_000;

/// Fraction of `lr_decay_updates` held at full `1.0` LR scale before cosine
/// decay begins so early training retains full momentum to escape one-sided
/// saddle basins (SIM `P3`: `db0f9a5` broke out around update 4,000; 40% of
/// 9,000 = 3,600 still covers that window).
pub const LIQUID_LR_HOLD_FRACTION: f64 = 0.40;

/// Floor multiplier for cosine LR annealing (`lr_min = base_lr * MIN_LR_SCALE`).
pub const MIN_LR_SCALE: f64 = 0.15;

/// Cosine learning-rate scale in `[min_scale, 1.0]` over `decay_updates`.
/// Returns `1.0` when `decay_updates == 0` (decay disabled).
pub fn cosine_lr_scale(update: usize, decay_updates: usize, min_scale: f64) -> f64 {
    if decay_updates == 0 {
        return 1.0;
    }
    let floor = min_scale.clamp(0.01, 1.0);
    let progress = (update as f64 / decay_updates as f64).clamp(0.0, 1.0);
    floor + 0.5 * (1.0 - floor) * (1.0 + (std::f64::consts::PI * progress).cos())
}

/// Hold-then-cosine LR scale: keeps `1.0` for the first `hold_fraction` of
/// `decay_updates`, then cosine-anneals smoothly down to `min_scale`.
pub fn delayed_cosine_lr_scale(
    update: usize,
    decay_updates: usize,
    hold_fraction: f64,
    min_scale: f64,
) -> f64 {
    if decay_updates == 0 {
        return 1.0;
    }
    let hold_updates = ((decay_updates as f64) * hold_fraction.clamp(0.0, 0.9)).round() as usize;
    if update <= hold_updates {
        return 1.0;
    }
    let tail = decay_updates.saturating_sub(hold_updates).max(1);
    cosine_lr_scale(update - hold_updates, tail, min_scale)
}

/// Default number of episodes pooled into each PPO batch so every update
/// normalizes advantages and gradients across a mix of calm and tail regimes.
pub const DEFAULT_EPISODES_PER_UPDATE: usize = 8;

/// Default inventory risk aversion applied during training reward shaping
/// (`r_train = r_pnl - c * q^2 * risk_bps - HOLD_COST * |q|`).
///
/// Kept at `0.25` (the proven `+342.7` Merton shock-sizing scale; SIM `P4`
/// showed `c = 1.0` crushed shock `mean_|q|` to `0.035`), paired with a gentle
/// linear calm holding cost (`DEFAULT_INVENTORY_HOLD_COST_BPS = 0.75`) so
/// `|q| = 1` still costs `> 1 bps/tick` on calm zero-drift markets without
/// paralyzing shock sizing. Evaluations remain pure unshaped PnL.
pub const DEFAULT_INVENTORY_RISK_AVERSION: f32 = 0.25;

/// Linear per-tick `|q|` holding cost in bps (training shaping only).
///
/// At `|q| = 1` on calm 5 bps half-spread zero-vol tape, total penalty is
/// `0.75 + 0.25 * 1.25 = 1.0625 bps/tick` (> 1 bps/tick), strictly worse than
/// Hold (`q = 0`) while taking `< 4%` of a 20 bps/tick shock move.
pub const DEFAULT_INVENTORY_HOLD_COST_BPS: f32 = 0.75;

/// True when the declared reset counter still has slices remaining.
///
/// Prefer [`crate::gaussian_reset::prepare_gaussian_reset`] at resume time:
/// `train.env` only declares the request; the host decrements a local counter.
pub fn reset_gaussian_checkpoint_requested() -> bool {
    crate::gaussian_reset::reset_gaussian_checkpoint_requested()
}

/// Compute the inventory penalty in bps used for training reward shaping
/// (evaluation rewards stay unshaped PnL).
///
/// When `risk_aversion > 0`: quadratic `c * q² * max(vol_ema, 0.25 * half_spread)`
/// plus linear `DEFAULT_INVENTORY_HOLD_COST_BPS * |q|`. `risk_aversion == 0`
/// disables shaping entirely (returns 0).
pub fn inventory_risk_penalty_bps(
    inventory: f32,
    vol_ema_bps: f32,
    half_spread_bps: f32,
    risk_aversion: f32,
) -> f32 {
    if risk_aversion <= 0.0 || !risk_aversion.is_finite() {
        return 0.0;
    }
    let q = if inventory.is_finite() {
        inventory
    } else {
        0.0
    };
    let risk_bps = vol_ema_bps.max(0.0).max(half_spread_bps.max(0.0) * 0.25);
    let quadratic = if risk_bps.is_finite() && risk_bps > 0.0 {
        risk_aversion * q * q * risk_bps
    } else {
        0.0
    };
    quadratic + DEFAULT_INVENTORY_HOLD_COST_BPS * q.abs()
}

/// Recommended WoLF-PPO hyperparameters for the continuous Gaussian ladder policy.
///
/// Uses Adam (essential for continuous-action PPO), standard continuous-PPO
/// learning rates (`alpha_lose = 3e-4`, `alpha_win = 7.5e-5`), a 64×64 hidden
/// trunk, and an entropy bonus of `0.02` so the policy explores across calm and
/// black-swan regimes without collapsing to `±1`.
pub fn gaussian_microstructure_wolf_config() -> WolfPpoConfig {
    let alpha_lose = 3e-4;
    WolfPpoConfig {
        ppo: PpoConfig {
            clip_epsilon: 0.2,
            entropy_coef: 0.02,
            value_coef: 0.5,
            ppo_epochs: 4,
            hidden_sizes: vec![64, 64],
            lr: alpha_lose,
            use_adam: true,
            ..Default::default()
        },
        alpha_lose,
        alpha_win: alpha_lose / 4.0,
        payoff_window: 100,
    }
}

/// Default per-epoch `approx_kl` early-stop threshold for temporal CfC SPO
/// updates (`WP-239`, CleanRL / SpinningUp convention).
pub const DEFAULT_GAUSSIAN_TARGET_KL: f64 = 0.015;

/// Recurrent-tuned WoLF-PPO hyperparameters for the temporal CfC / LTC Gaussian
/// policy (`gaussian_liquid`).
///
/// Uses Simple Policy Optimization (`use_spo = true`, arXiv:2401.16025v9) plus
/// per-epoch KL early-stopping (`target_kl = Some(0.015)`) to keep 128-step
/// BPTT inside a smooth trust region, and a scalar `smooth_l1` critic
/// (`use_hl_gauss = false`) after SIM `P3-a5` (WP-258): the 51-bin HL-Gauss
/// head trained (vloss 2.05→0.09) but the actor stayed in the always-short
/// saddle. Optional HL-Gauss remains behind `PpoConfig::use_hl_gauss`.
pub fn gaussian_liquid_wolf_config() -> WolfPpoConfig {
    let alpha_lose = 2.5e-4;
    WolfPpoConfig {
        ppo: PpoConfig {
            clip_epsilon: 0.2,
            entropy_coef: 0.02,
            value_coef: 0.5,
            ppo_epochs: 4,
            hidden_sizes: vec![64, 64],
            lr: alpha_lose,
            use_adam: true,
            use_spo: true,
            target_kl: Some(DEFAULT_GAUSSIAN_TARGET_KL),
            use_hl_gauss: false,
            ..Default::default()
        },
        alpha_lose,
        alpha_win: alpha_lose / 4.0,
        payoff_window: 100,
    }
}

/// Architecture-matched WoLF-PPO defaults (`Mlp` vs recurrent `LiquidRungs`).
pub fn gaussian_wolf_config_for(architecture: GaussianArchitecture) -> WolfPpoConfig {
    match architecture {
        GaussianArchitecture::Mlp => gaussian_microstructure_wolf_config(),
        GaussianArchitecture::LiquidRungs => gaussian_liquid_wolf_config(),
    }
}

/// Host fossils of the old 3-logit unit-lot microstructure policy.
///
/// Do not resume these weights: the Gaussian ladder head cannot load them.
pub const RETIRED_UNIT_LOT_MICROSTRUCTURE: &str = "_retired_unit_lot_microstructure";

/// Checkpoint architecture directory for the Gaussian MLP ladder policy.
pub const GAUSSIAN_MLP_ARCH: &str = "gaussian_mlp";

/// Checkpoint architecture directory for the WP-034 Liquid-on-rungs Gaussian.
pub const GAUSSIAN_LIQUID_ARCH: &str = "gaussian_liquid";

/// Function-approximator kind for the continuous inventory policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GaussianArchitecture {
    /// Flattened-ladder MLP (WP-033).
    Mlp,
    /// Liquid unrolled along rungs `v` (WP-034).
    LiquidRungs,
}

impl Default for GaussianArchitecture {
    fn default() -> Self {
        Self::Mlp
    }
}

/// Shared tanh-Gaussian actor used by the ladder trainer.
pub enum GaussianPolicy {
    Mlp(GaussianActorCritic),
    LiquidRungs(RungLiquidGaussian),
}

impl GaussianPolicy {
    pub fn device(&self) -> Device {
        match self {
            Self::Mlp(m) => m.device(),
            Self::LiquidRungs(m) => m.device(),
        }
    }

    pub fn is_recurrent(&self) -> bool {
        matches!(self, Self::LiquidRungs(_))
    }

    pub fn init_state(&self, batch: i64) -> Option<TemporalLiquidState> {
        match self {
            Self::Mlp(_) => None,
            Self::LiquidRungs(m) => Some(m.init_state(batch)),
        }
    }

    pub fn mean_action(&self, obs: &Tensor) -> Tensor {
        match self {
            Self::Mlp(m) => m.mean_action(obs),
            Self::LiquidRungs(m) => m.mean_action(obs),
        }
    }

    pub fn mean_action_step(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
    ) -> (Tensor, Option<TemporalLiquidState>) {
        self.mean_action_step_with_dt(obs, state, 1.0)
    }

    pub fn mean_action_step_with_dt(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
        dt_secs: f32,
    ) -> (Tensor, Option<TemporalLiquidState>) {
        match self {
            Self::Mlp(m) => (m.mean_action(obs), None),
            Self::LiquidRungs(m) => {
                let (action, next) = m.mean_action_step_with_dt(obs, state, dt_secs);
                (action, Some(next))
            }
        }
    }

    pub fn action_and_log_prob(&self, obs: &Tensor) -> (Tensor, Tensor, Tensor) {
        match self {
            Self::Mlp(m) => m.action_and_log_prob(obs),
            Self::LiquidRungs(m) => m.action_and_log_prob(obs),
        }
    }

    pub fn action_and_log_prob_step(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
    ) -> (Tensor, Tensor, Tensor, Option<TemporalLiquidState>) {
        self.action_and_log_prob_step_with_dt(obs, state, 1.0)
    }

    pub fn action_and_log_prob_step_with_dt(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
        dt_secs: f32,
    ) -> (Tensor, Tensor, Tensor, Option<TemporalLiquidState>) {
        match self {
            Self::Mlp(m) => {
                let (a, lp, v) = m.action_and_log_prob(obs);
                (a, lp, v, None)
            }
            Self::LiquidRungs(m) => {
                let (a, lp, v, next) = m.action_and_log_prob_step_with_dt(obs, state, dt_secs);
                (a, lp, v, Some(next))
            }
        }
    }

    pub fn evaluate_actions(&self, obs: &Tensor, actions: &Tensor) -> (Tensor, Tensor) {
        match self {
            Self::Mlp(m) => m.evaluate_actions(obs, actions),
            Self::LiquidRungs(m) => m.evaluate_actions(obs, actions),
        }
    }

    pub fn evaluate_sequence(
        &self,
        obs_seq: &Tensor,
        actions_seq: &Tensor,
    ) -> (Tensor, Tensor, Tensor, Tensor) {
        self.evaluate_sequence_with_dt(obs_seq, actions_seq, None)
    }

    pub fn evaluate_sequence_with_dt(
        &self,
        obs_seq: &Tensor,
        actions_seq: &Tensor,
        dt_seq: Option<&Tensor>,
    ) -> (Tensor, Tensor, Tensor, Tensor) {
        match self {
            Self::Mlp(m) => m.evaluate_sequence(obs_seq, actions_seq),
            Self::LiquidRungs(m) => m.evaluate_sequence_with_dt(obs_seq, actions_seq, dt_seq),
        }
    }

    pub fn forward(&self, obs: &Tensor) -> (Tensor, Tensor, Tensor) {
        match self {
            Self::Mlp(m) => m.forward(obs),
            Self::LiquidRungs(m) => m.forward(obs),
        }
    }

    /// HL-Gauss support when the liquid critic is categorical; `None` for MLP.
    pub fn hl_gauss_spec(&self) -> Option<HlGaussSpec> {
        match self {
            Self::Mlp(_) => None,
            Self::LiquidRungs(m) => m.hl_gauss_spec(),
        }
    }
}

/// Padded episode-sequence PPO batch (`[E, T_max, ...]`) with a valid-step mask
/// (`1.0` for real steps, `0.0` for trailing padding) and per-step inter-tick
/// `dts` (seconds) for exact continuous-time recurrent BPTT.
pub struct GaussianSequenceBatch {
    pub observations: Tensor,
    pub actions: Tensor,
    pub old_log_probs: Tensor,
    pub returns: Tensor,
    pub advantages: Tensor,
    pub mask: Tensor,
    pub dts: Tensor,
}

/// `true` when `path` is under the retired unit-lot fossil tree.
pub fn is_retired_unit_lot_dir(path: impl AsRef<Path>) -> bool {
    path.as_ref().components().any(|c| {
        c.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(RETIRED_UNIT_LOT_MICROSTRUCTURE)
    })
}

/// Continuous-action transition; GAE reuses the discrete helper via a shim.
#[derive(Debug, Clone)]
pub struct ContinuousOnPolicyTransition {
    pub observation: Vec<f32>,
    pub action: f32,
    pub log_prob: f32,
    pub value: f32,
    pub reward: f32,
    pub done: bool,
    pub dt_secs: f32,
}

/// Collects `horizon` tanh-Gaussian transitions (`action: f32`).
pub struct GaussianRolloutCollector {
    transitions: Vec<ContinuousOnPolicyTransition>,
    horizon: usize,
    gamma: f64,
    gae_lambda: f64,
}

impl GaussianRolloutCollector {
    pub fn new(horizon: usize, gamma: f64, gae_lambda: f64) -> Self {
        Self {
            transitions: Vec::with_capacity(horizon),
            horizon,
            gamma,
            gae_lambda,
        }
    }

    pub fn clear(&mut self) {
        self.transitions.clear();
    }

    pub fn collect<F>(
        &mut self,
        actor_critic: &GaussianPolicy,
        initial_obs: Vec<f32>,
        mut env_step: F,
    ) where
        F: FnMut(Vec<f32>, f32) -> StepOutput,
    {
        self.transitions.clear();
        let obs_dim = initial_obs.len() as i64;
        let mut current_obs = initial_obs;
        let mut state = actor_critic.init_state(1);

        for _ in 0..self.horizon {
            let obs_t = Tensor::from_slice(&current_obs)
                .unsqueeze(0)
                .to_kind(Kind::Float)
                .to_device(actor_critic.device());

            let (action, log_prob, value_t, next_state) = {
                let _no_grad = tch::no_grad_guard();
                actor_critic.action_and_log_prob_step(&obs_t, state.as_ref())
            };

            let action_f = clamp_inventory_target(action.double_value(&[]) as f32);
            let log_prob_f = log_prob.double_value(&[]) as f32;
            let value_f = value_t.double_value(&[]) as f32;

            let out = env_step(current_obs.clone(), action_f);
            self.transitions.push(ContinuousOnPolicyTransition {
                observation: current_obs,
                action: action_f,
                log_prob: log_prob_f,
                value: value_f,
                reward: out.reward * GAUSSIAN_REWARD_SCALE,
                done: out.done,
                dt_secs: 1.0,
            });

            state = if out.done {
                actor_critic.init_state(1)
            } else {
                next_state
            };

            current_obs = out.next_observation;
            if current_obs.len() != obs_dim as usize {
                current_obs = vec![0.0_f32; obs_dim as usize];
            }
        }
    }

    /// Append one complete episode (up to `max_steps`, stopping early on `done`)
    /// into the current rollout buffer, carrying recurrent hidden state across ticks.
    ///
    /// Marks the final transition of the episode `done = true` so GAE and BPTT
    /// reset cleanly across episode boundaries in multi-episode batches.
    pub fn append_episode<F>(
        &mut self,
        actor_critic: &GaussianPolicy,
        initial_obs: Vec<f32>,
        max_steps: usize,
        mut env_step: F,
    ) -> usize
    where
        F: FnMut(Vec<f32>, f32) -> StepOutput,
    {
        self.append_episode_with_dt(actor_critic, initial_obs, 1.0, max_steps, |obs, act| {
            (env_step(obs, act), 1.0)
        })
    }

    /// Same as [`Self::append_episode`], threading real per-tick elapsed seconds
    /// `dt_secs` into continuous-time recurrent policies and storing it for exact
    /// sequence BPTT.
    pub fn append_episode_with_dt<F>(
        &mut self,
        actor_critic: &GaussianPolicy,
        initial_obs: Vec<f32>,
        initial_dt_secs: f32,
        max_steps: usize,
        mut env_step: F,
    ) -> usize
    where
        F: FnMut(Vec<f32>, f32) -> (StepOutput, f32),
    {
        let steps_cap = max_steps.max(1);
        let obs_dim = initial_obs.len();
        let mut current_obs = initial_obs;
        let mut current_dt = if initial_dt_secs.is_finite() && initial_dt_secs > 0.0 {
            initial_dt_secs
        } else {
            1.0
        };
        let mut state = actor_critic.init_state(1);
        let mut collected = 0usize;

        for step_idx in 0..steps_cap {
            let obs_t = Tensor::from_slice(&current_obs)
                .unsqueeze(0)
                .to_kind(Kind::Float)
                .to_device(actor_critic.device());

            let (action, log_prob, value_t, next_state) = {
                let _no_grad = tch::no_grad_guard();
                actor_critic.action_and_log_prob_step_with_dt(&obs_t, state.as_ref(), current_dt)
            };

            let action_f = clamp_inventory_target(action.double_value(&[]) as f32);
            let log_prob_f = log_prob.double_value(&[]) as f32;
            let value_f = value_t.double_value(&[]) as f32;

            let (out, next_dt) = env_step(current_obs.clone(), action_f);
            let is_last = out.done || step_idx + 1 >= steps_cap;
            self.transitions.push(ContinuousOnPolicyTransition {
                observation: current_obs,
                action: action_f,
                log_prob: log_prob_f,
                value: value_f,
                reward: out.reward * GAUSSIAN_REWARD_SCALE,
                done: is_last,
                dt_secs: current_dt,
            });
            collected += 1;
            if out.done {
                break;
            }
            state = next_state;
            current_dt = if next_dt.is_finite() && next_dt > 0.0 {
                next_dt
            } else {
                1.0
            };
            current_obs = out.next_observation;
            if current_obs.len() != obs_dim {
                current_obs = vec![0.0_f32; obs_dim];
            }
        }
        collected
    }

    /// Pack collected transitions into padded `[E, T_max, ...]` episode sequences
    /// with per-episode GAE, valid-step mask, and per-step `dts` for recurrent BPTT.
    pub fn into_sequence_batch_on(
        &self,
        bootstrap_value: f32,
        device: Device,
    ) -> GaussianSequenceBatch {
        let total = self.transitions.len();
        assert!(
            total > 0,
            "GaussianRolloutCollector: no transitions collected"
        );

        let obs_dim = self.transitions[0].observation.len();
        let mut episodes: Vec<&[ContinuousOnPolicyTransition]> = Vec::new();
        let mut start = 0usize;
        for (i, tr) in self.transitions.iter().enumerate() {
            if tr.done || i + 1 == total {
                episodes.push(&self.transitions[start..=i]);
                start = i + 1;
            }
        }

        let num_ep = episodes.len();
        let max_len = episodes.iter().map(|ep| ep.len()).max().unwrap_or(1);

        let mut obs_buf = vec![0.0_f32; num_ep * max_len * obs_dim];
        let mut act_buf = vec![0.0_f32; num_ep * max_len];
        let mut lp_buf = vec![0.0_f32; num_ep * max_len];
        let mut ret_buf = vec![0.0_f32; num_ep * max_len];
        let mut adv_buf = vec![0.0_f32; num_ep * max_len];
        let mut mask_buf = vec![0.0_f32; num_ep * max_len];
        let mut dt_buf = vec![1.0_f32; num_ep * max_len];

        for (e, ep) in episodes.iter().enumerate() {
            let shims: Vec<OnPolicyTransition> = ep
                .iter()
                .map(|tr| OnPolicyTransition {
                    observation: tr.observation.clone(),
                    action: 0,
                    log_prob: tr.log_prob,
                    value: tr.value,
                    reward: tr.reward,
                    done: tr.done,
                })
                .collect();
            let ep_boot = if ep.last().is_some_and(|tr| tr.done) {
                0.0
            } else {
                bootstrap_value
            };
            let (returns, advantages) = compute_gae(&shims, ep_boot, self.gamma, self.gae_lambda);

            for (t, tr) in ep.iter().enumerate() {
                let idx = e * max_len + t;
                let obs_off = idx * obs_dim;
                obs_buf[obs_off..obs_off + obs_dim].copy_from_slice(&tr.observation);
                act_buf[idx] = tr.action;
                lp_buf[idx] = tr.log_prob;
                ret_buf[idx] = returns[t];
                adv_buf[idx] = advantages[t];
                mask_buf[idx] = 1.0;
                dt_buf[idx] = tr.dt_secs;
            }
        }

        let e_i64 = num_ep as i64;
        let t_i64 = max_len as i64;
        GaussianSequenceBatch {
            observations: Tensor::from_slice(&obs_buf)
                .reshape(&[e_i64, t_i64, obs_dim as i64])
                .to_kind(Kind::Float)
                .to_device(device),
            actions: Tensor::from_slice(&act_buf)
                .reshape(&[e_i64, t_i64])
                .to_kind(Kind::Float)
                .to_device(device),
            old_log_probs: Tensor::from_slice(&lp_buf)
                .reshape(&[e_i64, t_i64])
                .to_kind(Kind::Float)
                .to_device(device),
            returns: Tensor::from_slice(&ret_buf)
                .reshape(&[e_i64, t_i64])
                .to_kind(Kind::Float)
                .to_device(device),
            advantages: Tensor::from_slice(&adv_buf)
                .reshape(&[e_i64, t_i64])
                .to_kind(Kind::Float)
                .to_device(device),
            mask: Tensor::from_slice(&mask_buf)
                .reshape(&[e_i64, t_i64])
                .to_kind(Kind::Float)
                .to_device(device),
            dts: Tensor::from_slice(&dt_buf)
                .reshape(&[e_i64, t_i64])
                .to_kind(Kind::Float)
                .to_device(device),
        }
    }

    pub fn into_batch_on(&self, bootstrap_value: f32, device: Device) -> RolloutBatch {
        let t = self.transitions.len();
        assert!(t > 0, "GaussianRolloutCollector: no transitions collected");

        let shims: Vec<OnPolicyTransition> = self
            .transitions
            .iter()
            .map(|tr| OnPolicyTransition {
                observation: tr.observation.clone(),
                action: 0,
                log_prob: tr.log_prob,
                value: tr.value,
                reward: tr.reward,
                done: tr.done,
            })
            .collect();
        let (returns, advantages) =
            compute_gae(&shims, bootstrap_value, self.gamma, self.gae_lambda);

        let obs_dim = self.transitions[0].observation.len() as i64;
        let obs_flat: Vec<f32> = self
            .transitions
            .iter()
            .flat_map(|tr| tr.observation.iter().copied())
            .collect();
        let actions_vec: Vec<f32> = self.transitions.iter().map(|tr| tr.action).collect();
        let log_probs_vec: Vec<f32> = self.transitions.iter().map(|tr| tr.log_prob).collect();

        RolloutBatch {
            observations: Tensor::from_slice(&obs_flat)
                .reshape(&[t as i64, obs_dim])
                .to_kind(Kind::Float)
                .to_device(device),
            actions: Tensor::from_slice(&actions_vec)
                .to_kind(Kind::Float)
                .to_device(device),
            old_log_probs: Tensor::from_slice(&log_probs_vec)
                .to_kind(Kind::Float)
                .to_device(device),
            returns: Tensor::from_slice(&returns)
                .to_kind(Kind::Float)
                .to_device(device),
            advantages: Tensor::from_slice(&advantages)
                .to_kind(Kind::Float)
                .to_device(device),
        }
    }

    pub fn len(&self) -> usize {
        self.transitions.len()
    }
}

/// Per-element policy surrogate **loss** (negated objective) for either:
/// - **SPO** (`use_spo == true`, Xie et al. arXiv:2401.16025v9):
///   `-(r * A - (|A| / (2 * eps)) * (r - 1)^2)` — smooth quadratic trust-region
///   penalty whose gradient pulls ratios back toward `1 + sign(A) * eps` even
///   when `|r - 1| > eps`.
/// - **PPO-Clip** (`use_spo == false`): `-min(r * A, clip(r, 1-eps, 1+eps) * A)`.
pub fn policy_surrogate_loss(
    ratio: &Tensor,
    adv: &Tensor,
    clip_epsilon: f64,
    use_spo: bool,
) -> Tensor {
    if use_spo {
        let eps = clip_epsilon.max(1e-6);
        let penalty = adv.abs() * (ratio - 1.0).square() / (2.0 * eps);
        -(ratio * adv - penalty)
    } else {
        let surr1 = ratio * adv;
        let surr2 = ratio.clamp(1.0 - clip_epsilon, 1.0 + clip_epsilon) * adv;
        -surr1.min_other(&surr2)
    }
}

/// Soft-target cross-entropy between critic logits `[..., m]` and HL-Gauss
/// targets of `returns` `[...]`. Optional `mask` is `[E, T]` (1 = valid).
fn hl_gauss_cross_entropy(
    logits: &Tensor,
    returns: &Tensor,
    spec: HlGaussSpec,
    mask: Option<&Tensor>,
) -> Tensor {
    let targets = hl_gauss_targets_tensor(returns, spec);
    let log_p = logits.log_softmax(-1, Kind::Float);
    let ce = -(&targets * log_p).sum_dim_intlist(&[-1i64][..], false, Kind::Float);
    match mask {
        Some(m) => {
            let denom = m.sum(Kind::Float).clamp_min(1.0);
            (ce * m).sum(Kind::Float) / denom
        }
        None => ce.mean(Kind::Float),
    }
}

fn hl_gauss_targets_tensor(returns: &Tensor, spec: HlGaussSpec) -> Tensor {
    let device = returns.device();
    let shape = returns.size();
    let n = shape.iter().copied().product::<i64>().max(0) as usize;
    let m = spec.bins.max(1);
    let flat = returns.flatten(0, -1);
    let mut buf = vec![0.0_f32; n * m];
    for i in 0..n {
        let y = flat.double_value(&[i as i64]);
        fill_hl_gauss_target_probs_f32(&spec, y, &mut buf[i * m..(i + 1) * m]);
    }
    let mut out_shape = shape;
    out_shape.push(m as i64);
    Tensor::from_slice(&buf)
        .reshape(&out_shape)
        .to_kind(Kind::Float)
        .to_device(device)
}

/// Schulman unbiased KL estimator `E[(r - 1) - log(r)]` over valid entries.
pub fn approx_kl_from_log_ratio(log_ratio: &Tensor, mask: Option<&Tensor>) -> f64 {
    let _no_grad = tch::no_grad_guard();
    let kl_elem = log_ratio.exp() - 1.0 - log_ratio;
    let mean_kl = match mask {
        Some(m) => {
            let denom = m.sum(Kind::Float).clamp_min(1.0);
            (&kl_elem * m).sum(Kind::Float) / denom
        }
        None => kl_elem.mean(Kind::Float),
    };
    f64::try_from(mean_kl).unwrap_or(0.0).max(0.0)
}

/// PPO/SPO trainer whose actor is a tanh-Gaussian MLP or Temporal CfC Liquid policy.
pub struct GaussianPpoTrainer {
    pub vs: nn::VarStore,
    pub actor_critic: GaussianPolicy,
    pub config: PpoConfig,
    pub optimizer: nn::Optimizer,
    /// Last epoch's `approx_kl` recorded during the most recent policy update.
    pub last_approx_kl: f64,
    /// Number of PPO/SPO epochs executed in the most recent policy update (may
    /// be `< ppo_epochs` when KL early-stopping triggers).
    pub last_epochs_run: usize,
}

impl GaussianPpoTrainer {
    pub fn new_on_device(
        obs_dim: i64,
        config: PpoConfig,
        architecture: GaussianArchitecture,
        rung_count: i64,
        device: Device,
    ) -> Self {
        let vs = nn::VarStore::new(device);
        let actor_critic = match architecture {
            GaussianArchitecture::Mlp => {
                GaussianPolicy::Mlp(GaussianActorCritic::new(&vs, obs_dim, &config))
            }
            GaussianArchitecture::LiquidRungs => GaussianPolicy::LiquidRungs(
                RungLiquidGaussian::new(&vs, obs_dim, rung_count, &config),
            ),
        };
        let optimizer = if config.use_adam {
            nn::Adam::default()
                .build(&vs, config.lr)
                .expect("build Adam optimizer")
        } else {
            nn::Sgd::default()
                .build(&vs, config.lr)
                .expect("build SGD optimizer")
        };
        Self {
            vs,
            actor_critic,
            config,
            optimizer,
            last_approx_kl: 0.0,
            last_epochs_run: 0,
        }
    }

    pub fn device(&self) -> Device {
        self.vs.device()
    }

    pub fn set_lr(&mut self, lr: f64) {
        self.optimizer.set_lr(lr);
    }

    pub fn policy_update(&mut self, batch: &RolloutBatch) -> f64 {
        // Normalize advantages per batch so policy gradients stay unit-scaled
        // across both quiet stablecoin episodes (~1 bps) and black-swan shocks (~1000 bps).
        let adv = if batch.advantages.size().first().copied().unwrap_or(0) > 1 {
            let mean = batch.advantages.mean(Kind::Float);
            let std = batch.advantages.std(false);
            (&batch.advantages - mean) / (std + 1e-8)
        } else {
            batch.advantages.shallow_clone()
        };

        let mut total_loss = 0.0_f64;
        let mut epochs_run = 0usize;
        let mut last_kl = 0.0_f64;
        for epoch in 0..self.config.ppo_epochs {
            let (log_probs, entropy) = self
                .actor_critic
                .evaluate_actions(&batch.observations, &batch.actions);
            let log_ratio = &log_probs - &batch.old_log_probs;
            let kl = approx_kl_from_log_ratio(&log_ratio, None);
            last_kl = kl;
            if epoch > 0 {
                if let Some(limit) = self.config.target_kl {
                    if limit > 0.0 && kl > limit {
                        break;
                    }
                }
            }
            let (mu, values, logits) = match &self.actor_critic {
                GaussianPolicy::LiquidRungs(net) if self.config.use_hl_gauss => {
                    let (mu, _, values, logits, _) =
                        net.forward_step_with_dt_and_logits(&batch.observations, None, 1.0);
                    (mu, values, Some(logits))
                }
                _ => {
                    let (mu, _, values) = self.actor_critic.forward(&batch.observations);
                    (mu, values, None)
                }
            };

            let ratio = log_ratio.exp();
            let policy_loss =
                policy_surrogate_loss(&ratio, &adv, self.config.clip_epsilon, self.config.use_spo)
                    .mean(Kind::Float);
            // HL-Gauss CE on the liquid critic; MLP (and HL-Gauss-off) stays
            // Smooth L1 so extreme black-swan residuals stay bounded.
            let value_loss = match (logits.as_ref(), self.actor_critic.hl_gauss_spec()) {
                (Some(lg), Some(spec)) => hl_gauss_cross_entropy(lg, &batch.returns, spec, None),
                _ => values.smooth_l1_loss(&batch.returns, tch::Reduction::Mean, 1.0),
            };
            let entropy_bonus = entropy.mean(Kind::Float);
            let mu_reg = mu.square().mean(Kind::Float) * GAUSSIAN_MU_REG_COEF;
            let loss = &policy_loss + self.config.value_coef * &value_loss
                - self.config.entropy_coef * &entropy_bonus
                + mu_reg;

            self.optimizer
                .backward_step_clip_norm(&loss, GAUSSIAN_MAX_GRAD_NORM);
            total_loss += f64::try_from(loss.detach()).unwrap_or(f64::NAN);
            epochs_run += 1;
        }
        self.last_approx_kl = last_kl;
        self.last_epochs_run = epochs_run;
        total_loss / epochs_run.max(1) as f64
    }

    /// Single-pass masked episode-sequence PPO/SPO update (`[E, T_max]`), supporting
    /// exact full-episode BPTT for temporal CfC liquid policies and fast single-pass
    /// evaluation for MLP policies.
    pub fn policy_update_sequence(&mut self, batch: &GaussianSequenceBatch) -> f64 {
        let mask_sum = batch.mask.sum(Kind::Float).clamp_min(1.0);
        let valid_count = mask_sum.double_value(&[]);
        let adv = if valid_count > 1.0 {
            let mean = (&batch.advantages * &batch.mask).sum(Kind::Float) / &mask_sum;
            let centered = (&batch.advantages - &mean) * &batch.mask;
            let var = centered.square().sum(Kind::Float) / &mask_sum;
            let std = (var + 1e-8).sqrt();
            centered / std
        } else {
            &batch.advantages * &batch.mask
        };

        let t_len = batch.observations.size()[1];
        let mut total_loss = 0.0_f64;
        let mut epochs_run = 0usize;
        let mut last_kl = 0.0_f64;
        for epoch in 0..self.config.ppo_epochs {
            let (log_probs, entropy, mu, values, logits) = match &self.actor_critic {
                GaussianPolicy::LiquidRungs(net) if self.config.use_hl_gauss => {
                    let (lp, ent, mu, val, lg) = net.evaluate_sequence_with_dt_and_logits(
                        &batch.observations,
                        &batch.actions,
                        Some(&batch.dts),
                    );
                    (lp, ent, mu, val, Some(lg))
                }
                _ => {
                    let (lp, ent, mu, val) = self.actor_critic.evaluate_sequence_with_dt(
                        &batch.observations,
                        &batch.actions,
                        Some(&batch.dts),
                    );
                    (lp, ent, mu, val, None)
                }
            };

            let log_ratio = (&log_probs - &batch.old_log_probs) * &batch.mask;
            let kl = approx_kl_from_log_ratio(&log_ratio, Some(&batch.mask));
            last_kl = kl;
            if epoch > 0 {
                if let Some(limit) = self.config.target_kl {
                    if limit > 0.0 && kl > limit {
                        break;
                    }
                }
            }

            let ratio = log_ratio.exp();
            let surr_loss =
                policy_surrogate_loss(&ratio, &adv, self.config.clip_epsilon, self.config.use_spo);
            let policy_loss = (surr_loss * &batch.mask).sum(Kind::Float) / &mask_sum;

            let value_loss = match (logits.as_ref(), self.actor_critic.hl_gauss_spec()) {
                (Some(lg), Some(spec)) => {
                    hl_gauss_cross_entropy(lg, &batch.returns, spec, Some(&batch.mask))
                }
                _ => {
                    let v_err = values.smooth_l1_loss(&batch.returns, tch::Reduction::None, 1.0);
                    (v_err * &batch.mask).sum(Kind::Float) / &mask_sum
                }
            };
            let entropy_bonus = (&entropy * &batch.mask).sum(Kind::Float) / &mask_sum;
            let mu_reg =
                (mu.square() * &batch.mask).sum(Kind::Float) / &mask_sum * GAUSSIAN_MU_REG_COEF;
            let mu_smooth = if t_len > 1 {
                let diff = mu.narrow(1, 1, t_len - 1) - mu.narrow(1, 0, t_len - 1);
                let pair_mask =
                    batch.mask.narrow(1, 1, t_len - 1) * batch.mask.narrow(1, 0, t_len - 1);
                let pair_sum = pair_mask.sum(Kind::Float).clamp_min(1.0);
                (diff.square() * &pair_mask).sum(Kind::Float) / &pair_sum * GAUSSIAN_MU_SMOOTH_COEF
            } else {
                Tensor::from(0.0_f32).to_device(mu.device())
            };
            let loss = &policy_loss + self.config.value_coef * &value_loss
                - self.config.entropy_coef * &entropy_bonus
                + mu_reg
                + mu_smooth;

            self.optimizer
                .backward_step_clip_norm(&loss, GAUSSIAN_MAX_GRAD_NORM);
            total_loss += f64::try_from(loss.detach()).unwrap_or(f64::NAN);
            epochs_run += 1;
        }
        self.last_approx_kl = last_kl;
        self.last_epochs_run = epochs_run;
        total_loss / epochs_run.max(1) as f64
    }
}

/// WoLF dual-rate wrapper around [`GaussianPpoTrainer`].
pub struct GaussianWolfPpoTrainer {
    pub inner: GaussianPpoTrainer,
    config: WolfPpoConfig,
    payoff_history: std::collections::VecDeque<f64>,
    rolling_avg_payoff: f64,
    current_payoff: f64,
    lr_scale: f64,
}

impl GaussianWolfPpoTrainer {
    pub fn new_on_device(
        obs_dim: i64,
        config: WolfPpoConfig,
        architecture: GaussianArchitecture,
        rung_count: i64,
        device: Device,
    ) -> Self {
        let inner = GaussianPpoTrainer::new_on_device(
            obs_dim,
            config.ppo.clone(),
            architecture,
            rung_count,
            device,
        );
        Self {
            inner,
            config,
            payoff_history: std::collections::VecDeque::new(),
            rolling_avg_payoff: 0.0,
            current_payoff: 0.0,
            lr_scale: 1.0,
        }
    }

    pub fn device(&self) -> Device {
        self.inner.device()
    }

    pub fn is_winning(&self) -> bool {
        self.current_payoff > self.rolling_avg_payoff
    }

    /// Set a multiplicative annealing scale on both `alpha_win` and `alpha_lose`.
    pub fn set_lr_scale(&mut self, scale: f64) {
        if scale.is_finite() && scale > 0.0 {
            self.lr_scale = scale;
        }
    }

    pub fn active_lr(&self) -> f64 {
        let base = if self.is_winning() {
            self.config.alpha_win
        } else {
            self.config.alpha_lose
        };
        base * self.lr_scale
    }

    pub fn policy_update(&mut self, batch: &RolloutBatch, episode_return: f64) -> f64 {
        self.record_payoff_and_set_lr(episode_return);
        self.inner.policy_update(batch)
    }

    pub fn policy_update_sequence(
        &mut self,
        batch: &GaussianSequenceBatch,
        episode_return: f64,
    ) -> f64 {
        self.record_payoff_and_set_lr(episode_return);
        self.inner.policy_update_sequence(batch)
    }

    fn record_payoff_and_set_lr(&mut self, episode_return: f64) {
        self.current_payoff = episode_return;
        self.payoff_history.push_back(episode_return);
        if self.payoff_history.len() > self.config.payoff_window {
            self.payoff_history.pop_front();
        }
        let n = self.payoff_history.len() as f64;
        self.rolling_avg_payoff = self.payoff_history.iter().sum::<f64>() / n;
        let lr = self.active_lr();
        self.inner.set_lr(lr);
    }
}

/// Driver config for the Gaussian ladder job (no discrete `num_actions`).
#[derive(Debug, Clone)]
pub struct GaussianTrainDriverConfig {
    pub obs_dim: i64,
    pub horizon: usize,
    pub gamma: f64,
    pub gae_lambda: f64,
    pub architecture: GaussianArchitecture,
    pub rung_count: i64,
}

impl Default for GaussianTrainDriverConfig {
    fn default() -> Self {
        Self {
            obs_dim: crate::sim::ladder_obs_dim(8),
            horizon: 64,
            gamma: 0.99,
            gae_lambda: 0.95,
            architecture: GaussianArchitecture::Mlp,
            rung_count: 8,
        }
    }
}

/// Collect-then-update driver for the tanh-Gaussian inventory policy.
pub struct GaussianWolfPpoTrainDriver {
    pub trainer: GaussianWolfPpoTrainer,
    collector: GaussianRolloutCollector,
    total_steps: usize,
}

impl GaussianWolfPpoTrainDriver {
    pub fn new_on_device(
        driver_config: GaussianTrainDriverConfig,
        wolf_config: WolfPpoConfig,
        device: Device,
    ) -> Self {
        let collector = GaussianRolloutCollector::new(
            driver_config.horizon,
            driver_config.gamma,
            driver_config.gae_lambda,
        );
        let trainer = GaussianWolfPpoTrainer::new_on_device(
            driver_config.obs_dim,
            wolf_config,
            driver_config.architecture,
            driver_config.rung_count,
            device,
        );
        Self {
            trainer,
            collector,
            total_steps: 0,
        }
    }

    pub fn actor_critic(&self) -> &GaussianPolicy {
        &self.trainer.inner.actor_critic
    }

    pub fn train_step<F>(
        &mut self,
        initial_obs: Vec<f32>,
        env_step: F,
        bootstrap_value: f32,
    ) -> TrainMetrics
    where
        F: FnMut(Vec<f32>, f32) -> StepOutput,
    {
        let ac = &self.trainer.inner.actor_critic;
        self.collector.collect(ac, initial_obs, env_step);
        let steps = self.collector.len();
        self.total_steps += steps;
        let batch = self
            .collector
            .into_sequence_batch_on(bootstrap_value, self.trainer.device());
        let (value_loss, entropy) =
            gaussian_sequence_diagnostics(&self.trainer.inner.actor_critic, &batch);
        let mask_sum = batch.mask.sum(Kind::Float).clamp_min(1.0);
        let episode_return =
            ((&batch.returns * &batch.mask).sum(Kind::Float) / &mask_sum).double_value(&[]);
        let active_lr = self.trainer.active_lr();
        let policy_loss = self.trainer.policy_update_sequence(&batch, episode_return);
        TrainMetrics {
            policy_loss,
            value_loss,
            entropy,
            nes_distance: None,
            active_lr,
            steps_collected: steps,
        }
    }

    /// Collect `episodes` independent episodes into one mixed-regime PPO sequence
    /// batch (`[E, T_max]`) and apply a single WoLF-PPO update across all transitions.
    pub fn train_episodes<F>(&mut self, episodes: usize, mut collect_one: F) -> TrainMetrics
    where
        F: FnMut(&GaussianPolicy, &mut GaussianRolloutCollector),
    {
        self.collector.clear();
        let ac = &self.trainer.inner.actor_critic;
        for _ in 0..episodes.max(1) {
            collect_one(ac, &mut self.collector);
        }
        let steps = self.collector.len();
        self.total_steps += steps;
        let batch = self
            .collector
            .into_sequence_batch_on(0.0, self.trainer.device());
        let (value_loss, entropy) =
            gaussian_sequence_diagnostics(&self.trainer.inner.actor_critic, &batch);
        let mask_sum = batch.mask.sum(Kind::Float).clamp_min(1.0);
        let episode_return =
            ((&batch.returns * &batch.mask).sum(Kind::Float) / &mask_sum).double_value(&[]);
        let active_lr = self.trainer.active_lr();
        let policy_loss = self.trainer.policy_update_sequence(&batch, episode_return);
        TrainMetrics {
            policy_loss,
            value_loss,
            entropy,
            nes_distance: None,
            active_lr,
            steps_collected: steps,
        }
    }
}

fn gaussian_sequence_diagnostics(ac: &GaussianPolicy, batch: &GaussianSequenceBatch) -> (f64, f64) {
    let _g = tch::no_grad_guard();
    let (_, entropy, _, values) =
        ac.evaluate_sequence_with_dt(&batch.observations, &batch.actions, Some(&batch.dts));
    let mask_sum = batch.mask.sum(Kind::Float).clamp_min(1.0);
    let v_err = values.smooth_l1_loss(&batch.returns, tch::Reduction::None, 1.0);
    let value_loss = ((v_err * &batch.mask).sum(Kind::Float) / &mask_sum).double_value(&[]);
    let entropy_mean = ((&entropy * &batch.mask).sum(Kind::Float) / &mask_sum).double_value(&[]);
    (value_loss, entropy_mean)
}

/// Training configuration for the Gaussian ladder microstructure job.
#[derive(Debug, Clone)]
pub struct GaussianMicrostructureTrainConfig {
    pub sim: MicrostructureConfig,
    pub driver: GaussianTrainDriverConfig,
    pub wolf: WolfPpoConfig,
    pub num_updates: usize,
    pub checkpoint_dir: Option<PathBuf>,
    pub device: Device,
    pub data_window: String,
    /// Optional ClickHouse-fed tagged slice replay buffer (oversamples
    /// `black-swan` slices and holds out `benchmark` slices).
    pub replay_buffer: Option<TickSliceReplayBuffer>,
    /// Number of independent episodes pooled into each PPO batch (mixed-regime updates).
    pub episodes_per_update: usize,
    /// Volatility-scaled quadratic inventory risk aversion for training shaping
    /// (`0.0` disables shaping; evaluations remain pure unshaped PnL in bps).
    pub risk_aversion: f32,
    /// Cosine LR decay horizon in PPO updates (`0` disables LR annealing).
    pub lr_decay_updates: usize,
}

impl Default for GaussianMicrostructureTrainConfig {
    fn default() -> Self {
        let sim = MicrostructureConfig::default();
        Self {
            driver: GaussianTrainDriverConfig {
                obs_dim: sim.ladder_obs_dim(),
                horizon: sim.episode_steps,
                rung_count: sim.rung_count as i64,
                ..Default::default()
            },
            sim,
            wolf: gaussian_microstructure_wolf_config(),
            num_updates: 3,
            checkpoint_dir: None,
            device: Device::Cpu,
            data_window: "sim:gaussian-ladder".into(),
            replay_buffer: None,
            episodes_per_update: DEFAULT_EPISODES_PER_UPDATE,
            risk_aversion: DEFAULT_INVENTORY_RISK_AVERSION,
            lr_decay_updates: 0,
        }
    }
}

/// Held-out mean-action eval vs Hold (`a = 0`).
#[derive(Debug, Clone)]
pub struct GaussianMeanActionEval {
    pub mean_action_reward: f32,
    pub hold_reward: f32,
    pub mean_abs_inventory: f32,
    pub hold_mean_abs_inventory: f32,
    /// Signed mean inventory of the mean-action policy (WP-237 sign-lock diagnostic).
    pub mean_inventory: f32,
}

/// Long-lived Gaussian ladder session. Refuses retired unit-lot checkpoints.
pub struct GaussianMicrostructureTrainSession {
    driver: GaussianWolfPpoTrainDriver,
    sim_config: MicrostructureConfig,
    horizon: usize,
    episodes_per_update: usize,
    risk_aversion: f32,
    lr_decay_updates: usize,
    data_window: String,
    config_fingerprint: String,
    replay_buffer: Option<TickSliceReplayBuffer>,
    rng_state: u64,
    tag_sample_counts: BTreeMap<String, usize>,
    symbol_sample_counts: BTreeMap<String, usize>,
    pub update_count: usize,
    /// True when this session did not load `latest.safetensors` (fresh weights).
    pub started_fresh: bool,
}

impl GaussianMicrostructureTrainSession {
    pub fn new(config: &GaussianMicrostructureTrainConfig) -> Self {
        let episodes_per_update = config.episodes_per_update.max(1);
        let risk_aversion = if config.risk_aversion.is_finite() {
            config.risk_aversion.max(0.0)
        } else {
            0.0
        };
        Self {
            driver: GaussianWolfPpoTrainDriver::new_on_device(
                config.driver.clone(),
                config.wolf.clone(),
                config.device,
            ),
            sim_config: config.sim.clone(),
            horizon: config.driver.horizon.max(1),
            episodes_per_update,
            risk_aversion,
            lr_decay_updates: config.lr_decay_updates,
            data_window: config.data_window.clone(),
            config_fingerprint: {
                let rank_policy = config
                    .replay_buffer
                    .as_ref()
                    .map(|buf| buf.policy().clone())
                    .unwrap_or_else(SliceSamplingPolicy::default);
                format!(
                    "gaussian {:?} hidden={:?} seed={} lambda={} ep={} risk={:.3} lr_decay={} hl_gauss={} rank_alpha={:.2} rank_d={:.2} rank_tau={:.2}",
                    config.driver.architecture,
                    config.wolf.ppo.hidden_sizes,
                    config.sim.seed,
                    config.sim.lambda,
                    episodes_per_update,
                    risk_aversion,
                    config.lr_decay_updates,
                    config.wolf.ppo.use_hl_gauss,
                    rank_policy.rank_alpha,
                    rank_policy.priority_mix_d,
                    rank_policy.priority_ema_tau
                )
            },
            replay_buffer: config.replay_buffer.clone(),
            rng_state: config.sim.seed.wrapping_add(0x517C_C1B7_2722_0A95),
            tag_sample_counts: BTreeMap::new(),
            symbol_sample_counts: BTreeMap::new(),
            update_count: 0,
            started_fresh: true,
        }
    }

    pub fn resume_from(
        checkpoint_dir: impl AsRef<Path>,
        config: &GaussianMicrostructureTrainConfig,
    ) -> Self {
        let checkpoint_dir = checkpoint_dir.as_ref();
        std::fs::create_dir_all(checkpoint_dir).expect("create gaussian checkpoint dir");
        let mut session = Self::new(config);
        if is_retired_unit_lot_dir(checkpoint_dir) {
            return session;
        }
        let decision = crate::gaussian_reset::prepare_gaussian_reset(
            checkpoint_dir,
            &session.config_fingerprint,
        );
        println!(
            "gaussian reset remaining={} requested={} reset={}",
            decision.remaining, decision.requested_slices, decision.reset
        );
        if decision.reset {
            println!(
                "TROLLY_RESET_GAUSSIAN_SLICES: starting fresh gaussian weights (skipping checkpoints under {})",
                checkpoint_dir.display()
            );
            crate::trainer_state::clear_trainer_state(checkpoint_dir);
            return session;
        }
        if let Some(path) = resolve_inference_checkpoint(checkpoint_dir) {
            if !is_retired_unit_lot_dir(&path) {
                match load_checkpoint(&mut session.driver.trainer.inner.vs, &path) {
                    Ok(()) => {
                        println!("resumed gaussian weights from {}", path.display());
                        session.started_fresh = false;
                        if let Some(state) =
                            crate::trainer_state::load_trainer_state(checkpoint_dir)
                        {
                            session.update_count = state.update_count;
                            println!(
                                "resumed gaussian update_count={} best_updates={}",
                                state.update_count, state.best_updates
                            );
                        }
                    }
                    Err(err) => {
                        eprintln!(
                            "warn: starting fresh gaussian weights because checkpoint {} is incompatible ({err})",
                            path.display()
                        );
                    }
                }
            }
        }
        session
    }

    pub fn actor_critic(&self) -> &GaussianPolicy {
        self.driver.actor_critic()
    }

    /// Number of training episodes sampled from slices carrying each tag.
    pub fn tag_sample_counts(&self) -> &BTreeMap<String, usize> {
        &self.tag_sample_counts
    }

    /// Number of training episodes sampled from slices for each pair symbol.
    pub fn symbol_sample_counts(&self) -> &BTreeMap<String, usize> {
        &self.symbol_sample_counts
    }

    pub fn train_step(&mut self) -> (TrainMetrics, MicrostructureStats) {
        let lr_scale = delayed_cosine_lr_scale(
            self.update_count,
            self.lr_decay_updates,
            LIQUID_LR_HOLD_FRACTION,
            MIN_LR_SCALE,
        );
        self.driver.trainer.set_lr_scale(lr_scale);

        let sim_config = &self.sim_config;
        let horizon = self.horizon;
        let risk_aversion = self.risk_aversion;
        let episodes = self.episodes_per_update.max(1);
        let replay_buffer = &self.replay_buffer;
        let rng_state = &mut self.rng_state;
        let symbol_sample_counts = &mut self.symbol_sample_counts;
        let tag_sample_counts = &mut self.tag_sample_counts;
        let mut last_stats = MicrostructureStats::default();
        let mut sampled_slice_ids: Vec<String> = Vec::with_capacity(episodes);

        let metrics = self.driver.train_episodes(episodes, |ac, collector| {
            let mut sim = if let Some(buf) = replay_buffer {
                if let Some((slice, window_tape)) =
                    buf.sample_train_window(sim_config.episode_steps + 1, rng_state)
                {
                    sampled_slice_ids.push(slice.slice_id.clone());
                    *symbol_sample_counts
                        .entry(slice.symbol.clone())
                        .or_insert(0) += 1;
                    for tag in &slice.tags {
                        *tag_sample_counts.entry(tag.clone()).or_insert(0) += 1;
                    }
                    MicrostructureSim::with_tape(sim_config.clone(), window_tape)
                } else {
                    MicrostructureSim::new(sim_config.clone())
                }
            } else {
                let mut ep_cfg = sim_config.clone();
                if ep_cfg.resample_episode_seeds {
                    *rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    ep_cfg.seed = *rng_state;
                }
                MicrostructureSim::new(ep_cfg)
            };
            let _ = sim.reset();
            let init_obs = sim.ladder_observation();
            let init_dt = sim.last_dt_secs();
            collector.append_episode_with_dt(ac, init_obs, init_dt, horizon, |_, action| {
                let result = sim.step_target(action);
                let penalty = inventory_risk_penalty_bps(
                    sim.inventory(),
                    sim.current_vol_ema_bps(),
                    sim.ladder_spec().delta,
                    risk_aversion,
                );
                let shaped_reward = result.reward - penalty;
                if result.done {
                    last_stats = sim.finish_episode();
                }
                (
                    StepOutput {
                        next_observation: sim.ladder_observation(),
                        reward: shaped_reward,
                        done: result.done,
                    },
                    sim.last_dt_secs(),
                )
            });
        });

        if let Some(buf) = &self.replay_buffer {
            for slice_id in &sampled_slice_ids {
                buf.update_priority(slice_id, metrics.value_loss);
            }
        }

        self.update_count += 1;
        (metrics, last_stats)
    }

    /// Held-out **mean-action** eval vs Hold (`a = 0`), not last in-episode reward.
    pub fn evaluate_mean_action(&self, seeds: &[u64]) -> GaussianMeanActionEval {
        evaluate_gaussian_mean_action(self.actor_critic(), &self.sim_config, seeds)
    }

    /// Last update's `approx_kl` from the underlying PPO/SPO trainer.
    pub fn last_approx_kl(&self) -> f64 {
        self.driver.trainer.inner.last_approx_kl
    }

    /// Deterministic mean-action vs Hold eval across every tagged benchmark slice
    /// in the loaded ClickHouse replay buffer (including black-swan benchmarks).
    pub fn evaluate_benchmarks(&self) -> Vec<SliceBenchmarkResult> {
        let Some(buf) = &self.replay_buffer else {
            return Vec::new();
        };
        evaluate_gaussian_benchmarks(self.actor_critic(), &self.sim_config, buf)
    }

    /// Deterministic eval across ONLY the `benchmark-evolve` partition (used for
    /// `best.safetensors` selection; never touches frozen `benchmark-holdout`).
    pub fn evaluate_evolve_benchmarks(&self) -> Vec<SliceBenchmarkResult> {
        let Some(buf) = &self.replay_buffer else {
            return Vec::new();
        };
        evaluate_gaussian_benchmarks_for_slices(
            self.actor_critic(),
            &self.sim_config,
            &buf.evolve_benchmark_slices(),
        )
    }

    /// Deterministic eval across ONLY the frozen `benchmark-holdout` partition
    /// (called at run end ONLY after `best.safetensors` is restored).
    pub fn evaluate_holdout_benchmarks(&self) -> Vec<SliceBenchmarkResult> {
        let Some(buf) = &self.replay_buffer else {
            return Vec::new();
        };
        evaluate_gaussian_benchmarks_for_slices(
            self.actor_critic(),
            &self.sim_config,
            &buf.holdout_benchmark_slices(),
        )
    }

    pub fn save_checkpoint(&self, checkpoint_dir: &Path, save_numbered: bool) {
        if is_retired_unit_lot_dir(checkpoint_dir) {
            return;
        }
        std::fs::create_dir_all(checkpoint_dir).expect("create checkpoint dir");
        if save_numbered {
            let path = checkpoint_dir.join(format!("update_{}.safetensors", self.update_count - 1));
            save_checkpoint(&self.driver.trainer.inner.vs, &path)
                .expect("save numbered gaussian checkpoint");
        }
        let latest = checkpoint_dir.join(LATEST_CHECKPOINT);
        save_checkpoint_with_fingerprint(
            &self.driver.trainer.inner.vs,
            &latest,
            &self.data_window,
            &self.config_fingerprint,
        )
        .expect("save latest gaussian checkpoint + fingerprint");
        crate::trainer_state::persist_update_count(checkpoint_dir, self.update_count);
    }

    /// Save the current weights as `best.safetensors` (+ fingerprint sidecar).
    pub fn save_best_checkpoint(&self, checkpoint_dir: &Path) {
        if is_retired_unit_lot_dir(checkpoint_dir) {
            return;
        }
        std::fs::create_dir_all(checkpoint_dir).expect("create checkpoint dir");
        let best = checkpoint_dir.join(BEST_CHECKPOINT);
        save_checkpoint_with_fingerprint(
            &self.driver.trainer.inner.vs,
            &best,
            &self.data_window,
            &self.config_fingerprint,
        )
        .expect("save best gaussian checkpoint + fingerprint");
        crate::trainer_state::persist_update_count(checkpoint_dir, self.update_count);
    }

    /// Restore `best.safetensors` into the active model weights if present.
    pub fn load_best_checkpoint(&mut self, checkpoint_dir: &Path) -> Result<bool, String> {
        if is_retired_unit_lot_dir(checkpoint_dir) {
            return Ok(false);
        }
        let best = checkpoint_dir.join(BEST_CHECKPOINT);
        if !best.exists() {
            return Ok(false);
        }
        load_checkpoint(&mut self.driver.trainer.inner.vs, &best).map_err(|e| e.to_string())?;
        Ok(true)
    }

    pub fn finalize_checkpoints(&self, checkpoint_dir: &Path) {
        if is_retired_unit_lot_dir(checkpoint_dir) {
            return;
        }
        let latest = checkpoint_dir.join(LATEST_CHECKPOINT);
        if !latest.exists() {
            return;
        }
        std::fs::copy(&latest, checkpoint_dir.join(FINAL_CHECKPOINT))
            .expect("copy final checkpoint");
    }
}

/// Mean-action (`tanh(μ)`) eval versus always-Hold `a = 0`.
pub fn evaluate_gaussian_mean_action(
    actor_critic: &GaussianPolicy,
    config: &MicrostructureConfig,
    seeds: &[u64],
) -> GaussianMeanActionEval {
    let obs_dim = config.ladder_obs_dim();
    let mut policy_rewards = Vec::new();
    let mut policy_abs_q = Vec::new();
    let mut policy_signed_q = Vec::new();
    let mut hold_rewards = Vec::new();
    let mut hold_abs_q = Vec::new();

    for &seed in seeds {
        let mut state = actor_critic.init_state(1);
        let stats = run_episode_with_targets(config, seed, |_, ladder| {
            let (action, next) =
                mean_action_step_from_obs(actor_critic, ladder, obs_dim, state.as_ref(), 1.0);
            state = next;
            action
        });
        policy_rewards.push(stats.total_reward);
        policy_abs_q.push(stats.mean_abs_inventory);
        policy_signed_q.push(stats.mean_inventory);

        let hold = run_episode_with_targets(config, seed, |_, _| 0.0);
        hold_rewards.push(hold.total_reward);
        hold_abs_q.push(hold.mean_abs_inventory);
    }

    GaussianMeanActionEval {
        mean_action_reward: mean_f32(&policy_rewards),
        hold_reward: mean_f32(&hold_rewards),
        mean_abs_inventory: mean_f32(&policy_abs_q),
        hold_mean_abs_inventory: mean_f32(&hold_abs_q),
        mean_inventory: mean_f32(&policy_signed_q),
    }
}

/// Deterministic mean-action (`tanh(μ)`) vs Hold (`a = 0`) across tagged benchmark slices.
pub fn evaluate_gaussian_benchmarks(
    actor_critic: &GaussianPolicy,
    config: &MicrostructureConfig,
    buffer: &TickSliceReplayBuffer,
) -> Vec<SliceBenchmarkResult> {
    evaluate_gaussian_benchmarks_for_slices(actor_critic, config, &buffer.benchmark_slices())
}

/// Deterministic mean-action (`tanh(μ)`) vs Hold (`a = 0`) across an explicit
/// slice subset (e.g. `benchmark-evolve` vs frozen `benchmark-holdout`).
pub fn evaluate_gaussian_benchmarks_for_slices(
    actor_critic: &GaussianPolicy,
    config: &MicrostructureConfig,
    slices: &[&crate::replay::TaggedTickSlice],
) -> Vec<SliceBenchmarkResult> {
    let obs_dim = config.ladder_obs_dim();
    let mut results = Vec::new();
    for slice in slices {
        let mut policy_tape = slice.tape.clone();
        policy_tape.reset();
        let mut state = actor_critic.init_state(1);
        let policy_stats =
            run_tape_episode_with_targets_and_dt(config, policy_tape, |_, ladder, dt_secs| {
                let (action, next) = mean_action_step_from_obs(
                    actor_critic,
                    ladder,
                    obs_dim,
                    state.as_ref(),
                    dt_secs,
                );
                state = next;
                action
            });
        let mut hold_tape = slice.tape.clone();
        hold_tape.reset();
        let hold_stats = run_tape_episode_with_targets(config, hold_tape, |_, _| 0.0);
        let excess = policy_stats.total_reward - hold_stats.total_reward;
        results.push(SliceBenchmarkResult {
            slice_id: slice.slice_id.clone(),
            symbol: slice.symbol.clone(),
            tags: slice.tags.clone(),
            ticks: slice.tape.len(),
            mean_action_reward: policy_stats.total_reward,
            hold_reward: hold_stats.total_reward,
            excess_reward: excess,
            mean_abs_inventory: policy_stats.mean_abs_inventory,
            mean_inventory: policy_stats.mean_inventory,
            turnover: policy_stats.turnover,
            trades: policy_stats.trades,
            max_drawdown: policy_stats.max_drawdown,
            bench_score: slice_bench_score(excess),
        });
    }
    results
}

fn mean_action_step_from_obs(
    ac: &GaussianPolicy,
    obs: &[f32],
    obs_dim: i64,
    state: Option<&TemporalLiquidState>,
    dt_secs: f32,
) -> (f32, Option<TemporalLiquidState>) {
    let t = Tensor::from_slice(obs)
        .to_device(ac.device())
        .to_kind(Kind::Float)
        .view([1, obs_dim]);
    let _g = tch::no_grad_guard();
    let (a, next) = ac.mean_action_step_with_dt(&t, state, dt_secs);
    (clamp_inventory_target(a.double_value(&[]) as f32), next)
}

fn mean_f32(values: &[f32]) -> f32 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f32>() / values.len() as f32
    }
}

/// Short train + mean-action eval (torch smoke).
pub fn run_gaussian_ladder_train(
    config: GaussianMicrostructureTrainConfig,
) -> (Vec<TrainMetrics>, GaussianMeanActionEval, PathBuf) {
    let checkpoint_dir = config.checkpoint_dir.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("trolly_gym_gaussian_{}", std::process::id()))
    });
    let mut session = GaussianMicrostructureTrainSession::resume_from(&checkpoint_dir, &config);
    let mut metrics_log = Vec::with_capacity(config.num_updates);
    for _ in 0..config.num_updates {
        let (metrics, _) = session.train_step();
        metrics_log.push(metrics);
        session.save_checkpoint(&checkpoint_dir, false);
    }
    let eval = session.evaluate_mean_action(&[1000, 1001, 1002]);
    let _ = crate::gaussian_reset::consume_gaussian_reset_slice(&checkpoint_dir);
    (metrics_log, eval, checkpoint_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ppo::WolfPpoConfig;

    #[test]
    fn retired_dir_is_detected() {
        assert!(is_retired_unit_lot_dir(
            "checkpoints/gpu_train_orchestrator/_retired_unit_lot_microstructure/mlp"
        ));
        assert!(!is_retired_unit_lot_dir(
            "checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp"
        ));
    }

    #[test]
    fn gaussian_log_prob_and_short_ladder_train_eval() {
        let sim = MicrostructureConfig {
            episode_steps: 16,
            window_frames: 1,
            rung_count: 4,
            lambda: 0.25,
            resample_episode_seeds: true,
            mid_noise: 0.1,
            ..Default::default()
        };
        let dir =
            std::env::temp_dir().join(format!("trolly_gym_gaussian_smoke_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = GaussianMicrostructureTrainConfig {
            driver: GaussianTrainDriverConfig {
                obs_dim: sim.ladder_obs_dim(),
                horizon: 16,
                ..Default::default()
            },
            sim: sim.clone(),
            wolf: WolfPpoConfig {
                ppo: PpoConfig {
                    ppo_epochs: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
            num_updates: 2,
            checkpoint_dir: Some(dir.clone()),
            device: Device::Cpu,
            data_window: "test:gaussian".into(),
            replay_buffer: None,
            episodes_per_update: 2,
            risk_aversion: DEFAULT_INVENTORY_RISK_AVERSION,
            lr_decay_updates: 0,
        };
        let (metrics, eval, _) = run_gaussian_ladder_train(config);
        assert_eq!(metrics.len(), 2);
        assert!(metrics.last().unwrap().policy_loss.is_finite());
        assert!(eval.mean_action_reward.is_finite());
        assert!(eval.hold_reward.is_finite());
        assert!(eval.mean_abs_inventory.is_finite());
        assert!(eval.mean_abs_inventory <= 1.0 + 1e-5);
        assert!(eval.hold_mean_abs_inventory.abs() < 1e-5);
        assert!(dir.join(LATEST_CHECKPOINT).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn planted_lambda_hold_is_mean_reverting() {
        let sim = MicrostructureConfig {
            episode_steps: 8,
            lambda: 0.25,
            mid_noise: 0.0,
            resample_episode_seeds: false,
            ..Default::default()
        };
        let vs = nn::VarStore::new(Device::Cpu);
        let ac = GaussianPolicy::Mlp(GaussianActorCritic::new(
            &vs,
            sim.ladder_obs_dim(),
            &PpoConfig::default(),
        ));
        let eval = evaluate_gaussian_mean_action(&ac, &sim, &[7]);
        assert!(eval.hold_mean_abs_inventory.abs() < 1e-5);
        assert!(eval.mean_abs_inventory >= 0.0 && eval.mean_abs_inventory <= 1.0);
    }

    #[test]
    fn liquid_on_rungs_short_train_eval() {
        let sim = MicrostructureConfig {
            episode_steps: 12,
            window_frames: 1,
            rung_count: 4,
            lambda: 0.25,
            resample_episode_seeds: true,
            mid_noise: 0.05,
            ..Default::default()
        };
        let dir =
            std::env::temp_dir().join(format!("trolly_gym_gaussian_liquid_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = GaussianMicrostructureTrainConfig {
            driver: GaussianTrainDriverConfig {
                obs_dim: sim.ladder_obs_dim(),
                horizon: 12,
                architecture: GaussianArchitecture::LiquidRungs,
                rung_count: sim.rung_count as i64,
                ..Default::default()
            },
            sim,
            wolf: WolfPpoConfig {
                ppo: PpoConfig {
                    ppo_epochs: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
            num_updates: 2,
            checkpoint_dir: Some(dir.clone()),
            device: Device::Cpu,
            data_window: "test:gaussian-liquid".into(),
            replay_buffer: None,
            episodes_per_update: 2,
            risk_aversion: DEFAULT_INVENTORY_RISK_AVERSION,
            lr_decay_updates: 0,
        };
        let (metrics, eval, _) = run_gaussian_ladder_train(config);
        assert_eq!(metrics.len(), 2);
        assert!(metrics.last().unwrap().policy_loss.is_finite());
        assert!(eval.mean_action_reward.is_finite());
        assert!(eval.hold_mean_abs_inventory.abs() < 1e-5);
        assert!(dir.join(LATEST_CHECKPOINT).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn black_swan_training_stays_bounded_and_unsatisfied_from_saturation() {
        use crate::replay::{SliceSamplingPolicy, TaggedTickSlice, TickSliceReplayBuffer};
        use crate::sim::{generate_black_swan_ticks, BlackSwanScenario};
        use crate::ticks::TickTape;

        let mut buf = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
        for (idx, scenario) in BlackSwanScenario::all().into_iter().enumerate() {
            let rows = generate_black_swan_ticks(
                scenario,
                "SYNTHUSDT",
                &format!("stab-{idx}"),
                64,
                100.0,
                0.5,
                100 + idx as u64,
            );
            buf.push(
                TaggedTickSlice::new(format!("train-bs-{idx}"), "SYNTHUSDT", TickTape::new(rows))
                    .with_tags(["black-swan"]),
            );
        }

        let sim = MicrostructureConfig {
            episode_steps: 64,
            ..Default::default()
        };
        for arch in [GaussianArchitecture::Mlp, GaussianArchitecture::LiquidRungs] {
            let cfg = GaussianMicrostructureTrainConfig {
                sim: sim.clone(),
                driver: GaussianTrainDriverConfig {
                    obs_dim: sim.ladder_obs_dim(),
                    horizon: sim.episode_steps,
                    architecture: arch,
                    rung_count: sim.rung_count as i64,
                    ..Default::default()
                },
                wolf: gaussian_microstructure_wolf_config(),
                num_updates: 12,
                checkpoint_dir: None,
                device: Device::Cpu,
                data_window: "test:bs-stability".into(),
                replay_buffer: Some(buf.clone()),
                episodes_per_update: 4,
                risk_aversion: DEFAULT_INVENTORY_RISK_AVERSION,
                lr_decay_updates: DEFAULT_LIQUID_LR_DECAY_UPDATES,
            };
            let mut session = GaussianMicrostructureTrainSession::new(&cfg);
            let mut max_loss = 0.0_f64;
            for _ in 0..cfg.num_updates {
                let (m, _) = session.train_step();
                assert!(m.policy_loss.is_finite(), "{arch:?} non-finite loss");
                assert!(m.value_loss.is_finite(), "{arch:?} non-finite value_loss");
                assert_eq!(
                    m.steps_collected,
                    sim.episode_steps * cfg.episodes_per_update
                );
                max_loss = max_loss.max(m.policy_loss.abs());
            }
            // Previously exploded to 50,000–178,000 with raw MSE + unnormalized advantages.
            assert!(
                max_loss < 200.0,
                "{arch:?} loss exploded on black-swan slices: {max_loss}"
            );
            let eval = session.evaluate_mean_action(&[1000, 1001, 1002]);
            assert!(
                eval.mean_abs_inventory < 0.99,
                "{arch:?} saturated to boundary ±1: mean_|q|={}",
                eval.mean_abs_inventory
            );
        }
    }

    #[test]
    fn inventory_risk_penalty_scales_quadratically_and_penalizes_high_vol() {
        assert_eq!(inventory_risk_penalty_bps(1.0, 100.0, 50.0, 0.0), 0.0);
        assert_eq!(inventory_risk_penalty_bps(0.0, 160.0, 400.0, 0.25), 0.0);
        // Quadratic in q: q=0.5 pays 1/4 of q=1.0; linear |q| hold cost is extra.
        let p_full = inventory_risk_penalty_bps(1.0, 80.0, 50.0, 0.25);
        let p_half = inventory_risk_penalty_bps(0.5, 80.0, 50.0, 0.25);
        assert!((p_full - 20.0 - DEFAULT_INVENTORY_HOLD_COST_BPS).abs() < 1e-5);
        assert!((p_half - 5.0 - 0.5 * DEFAULT_INVENTORY_HOLD_COST_BPS).abs() < 1e-5);
        // Spread blowout floor applies even before vol_ema ramps up.
        let p_spread = inventory_risk_penalty_bps(-1.0, 0.0, 400.0, 0.25);
        assert!((p_spread - 25.0 - DEFAULT_INVENTORY_HOLD_COST_BPS).abs() < 1e-5);
    }

    #[test]
    fn inventory_risk_penalty_full_inventory_on_calm_vol_is_at_least_one_bps() {
        let p = inventory_risk_penalty_bps(1.0, 0.0, 5.0, DEFAULT_INVENTORY_RISK_AVERSION);
        assert!(
            p >= 1.0,
            "calm |q|=1 must cost >= 1 bps/tick under shaping, got {p}"
        );
    }

    #[test]
    fn zero_drift_shaped_full_inventory_costs_more_than_hold() {
        let config = MicrostructureConfig {
            mid_drift: 0.0,
            mid_noise: 0.0,
            trade_cost: 0.0,
            lambda: 0.0,
            episode_steps: 24,
            resample_episode_seeds: false,
            ..Default::default()
        };
        let shaped = |target: f32| {
            let mut sim = MicrostructureSim::new(config.clone());
            let _ = sim.reset();
            let mut total = 0.0_f32;
            for _ in 0..config.episode_steps {
                let result = sim.step_target(target);
                let penalty = inventory_risk_penalty_bps(
                    sim.inventory(),
                    sim.current_vol_ema_bps(),
                    sim.ladder_spec().delta,
                    DEFAULT_INVENTORY_RISK_AVERSION,
                );
                total += result.reward - penalty;
                if result.done {
                    break;
                }
            }
            total
        };
        let hold = shaped(0.0);
        let locked = shaped(1.0);
        assert!(
            locked < hold,
            "shaped |q|=1 must cost strictly more than Hold on zero-drift: locked={locked} hold={hold}"
        );
    }

    #[test]
    fn best_checkpoint_save_and_restore_round_trips_exact_weights() {
        let sim = MicrostructureConfig {
            episode_steps: 8,
            rung_count: 4,
            ..Default::default()
        };
        let dir =
            std::env::temp_dir().join(format!("trolly_gym_gaussian_best_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = GaussianMicrostructureTrainConfig {
            sim: sim.clone(),
            driver: GaussianTrainDriverConfig {
                obs_dim: sim.ladder_obs_dim(),
                horizon: 8,
                rung_count: 4,
                ..Default::default()
            },
            checkpoint_dir: Some(dir.clone()),
            episodes_per_update: 2,
            ..Default::default()
        };
        let mut session = GaussianMicrostructureTrainSession::new(&cfg);
        let probe_obs = Tensor::zeros(&[1, sim.ladder_obs_dim()], (Kind::Float, Device::Cpu));
        let action_before = {
            let _g = tch::no_grad_guard();
            session
                .actor_critic()
                .mean_action(&probe_obs)
                .double_value(&[])
        };
        session.save_best_checkpoint(&dir);
        assert!(dir.join(BEST_CHECKPOINT).exists());

        // Mutate weights with several updates, then verify load_best_checkpoint restores them.
        for _ in 0..4 {
            let _ = session.train_step();
        }
        assert!(session.load_best_checkpoint(&dir).unwrap());
        let action_restored = {
            let _g = tch::no_grad_guard();
            session
                .actor_critic()
                .mean_action(&probe_obs)
                .double_value(&[])
        };
        assert!(
            (action_before - action_restored).abs() < 1e-6,
            "best checkpoint did not restore weights: {action_before} vs {action_restored}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temporal_liquid_rollout_matches_sequence_log_prob_ratio_one() {
        let sim_cfg = MicrostructureConfig {
            episode_steps: 10,
            rung_count: 4,
            mid_noise: 5.0,
            ..Default::default()
        };
        let obs_dim = sim_cfg.ladder_obs_dim();
        let vs = nn::VarStore::new(Device::Cpu);
        let ac = GaussianPolicy::LiquidRungs(RungLiquidGaussian::new(
            &vs,
            obs_dim,
            sim_cfg.rung_count as i64,
            &gaussian_microstructure_wolf_config().ppo,
        ));
        let mut collector = GaussianRolloutCollector::new(10, 0.99, 0.95);
        // Collect two variable-length episodes (6 steps and 10 steps) to verify padding + mask + BPTT alignment.
        for (ep_seed, ep_steps) in [(11_u64, 6_usize), (22_u64, 10_usize)] {
            let mut cfg = sim_cfg.clone();
            cfg.seed = ep_seed;
            cfg.episode_steps = ep_steps;
            let mut sim = MicrostructureSim::new(cfg);
            let _ = sim.reset();
            collector.append_episode(&ac, sim.ladder_observation(), ep_steps, |_, a| {
                let res = sim.step_target(a);
                StepOutput {
                    next_observation: sim.ladder_observation(),
                    reward: res.reward,
                    done: res.done,
                }
            });
        }

        let batch = collector.into_sequence_batch_on(0.0, Device::Cpu);
        assert_eq!(batch.observations.size(), vec![2, 10, obs_dim]);
        assert!((batch.mask.sum(Kind::Float).double_value(&[]) - 16.0).abs() < 1e-6);

        let _g = tch::no_grad_guard();
        let (eval_lp, _, _, _) = ac.evaluate_sequence(&batch.observations, &batch.actions);
        let ratio = ((&eval_lp - &batch.old_log_probs) * &batch.mask).exp();
        let max_err = ((&ratio - 1.0).abs() * &batch.mask).max().double_value(&[]);
        assert!(
            max_err < 1e-4,
            "epoch-0 recurrent PPO ratio must be 1.0 across variable-length episodes, max_err={max_err}"
        );
    }

    #[test]
    fn temporal_liquid_variable_dt_tape_rollout_matches_sequence_ratio_one() {
        use crate::sim::{generate_black_swan_ticks, BlackSwanScenario};
        use crate::ticks::TickTape;

        let mut rows = generate_black_swan_ticks(
            BlackSwanScenario::FlashCrash,
            "SYNTHUSDT",
            "var-dt-test",
            12,
            100.0,
            0.5,
            42,
        );
        // Assign irregular real-world inter-tick intervals (100ms bursts .. 4s lulls).
        let offsets_ms: [i64; 12] = [
            0, 150, 250, 1250, 1300, 5300, 5600, 6600, 6650, 9650, 10150, 11150,
        ];
        let base_ts = rows[0].ts_ms;
        for (row, off) in rows.iter_mut().zip(offsets_ms.iter()) {
            row.ts_ms = base_ts + *off;
        }

        let sim_cfg = MicrostructureConfig {
            episode_steps: 10,
            rung_count: 4,
            ..Default::default()
        };
        let obs_dim = sim_cfg.ladder_obs_dim();
        let vs = nn::VarStore::new(Device::Cpu);
        let ac = GaussianPolicy::LiquidRungs(RungLiquidGaussian::new(
            &vs,
            obs_dim,
            sim_cfg.rung_count as i64,
            &gaussian_liquid_wolf_config().ppo,
        ));
        let mut sim = MicrostructureSim::with_tape(sim_cfg, TickTape::new(rows));
        let _ = sim.reset();
        let mut collector = GaussianRolloutCollector::new(10, 0.99, 0.95);
        let init_obs = sim.ladder_observation();
        let init_dt = sim.last_dt_secs();
        collector.append_episode_with_dt(&ac, init_obs, init_dt, 10, |_, a| {
            let res = sim.step_target(a);
            (
                StepOutput {
                    next_observation: sim.ladder_observation(),
                    reward: res.reward,
                    done: res.done,
                },
                sim.last_dt_secs(),
            )
        });

        let batch = collector.into_sequence_batch_on(0.0, Device::Cpu);
        let dt_min = batch.dts.min().double_value(&[]);
        let dt_max = batch.dts.max().double_value(&[]);
        assert!(
            dt_min < 0.2 && dt_max > 2.0,
            "expected irregular tape dts, got [{dt_min}, {dt_max}]"
        );

        let _g = tch::no_grad_guard();
        let (eval_lp, _, _, _) =
            ac.evaluate_sequence_with_dt(&batch.observations, &batch.actions, Some(&batch.dts));
        let ratio = ((&eval_lp - &batch.old_log_probs) * &batch.mask).exp();
        let max_err = ((&ratio - 1.0).abs() * &batch.mask).max().double_value(&[]);
        assert!(
            max_err < 1e-4,
            "variable-dt rollout vs sequence PPO ratio must be 1.0, max_err={max_err}"
        );
    }

    #[test]
    fn cosine_lr_scale_and_arch_wolf_configs_behave_as_expected() {
        assert!((cosine_lr_scale(0, 0, MIN_LR_SCALE) - 1.0).abs() < 1e-9);
        assert!((cosine_lr_scale(0, 1000, MIN_LR_SCALE) - 1.0).abs() < 1e-9);
        assert!((cosine_lr_scale(500, 1000, MIN_LR_SCALE) - 0.575).abs() < 1e-6);
        assert!((cosine_lr_scale(1000, 1000, MIN_LR_SCALE) - MIN_LR_SCALE).abs() < 1e-9);
        assert!((cosine_lr_scale(5000, 1000, MIN_LR_SCALE) - MIN_LR_SCALE).abs() < 1e-9);

        // Hold-then-cosine stays at 1.0 across the initial hold window, then anneals.
        assert!((delayed_cosine_lr_scale(0, 1000, 0.4, MIN_LR_SCALE) - 1.0).abs() < 1e-9);
        assert!((delayed_cosine_lr_scale(400, 1000, 0.4, MIN_LR_SCALE) - 1.0).abs() < 1e-9);
        assert!((delayed_cosine_lr_scale(700, 1000, 0.4, MIN_LR_SCALE) - 0.575).abs() < 1e-6);
        assert!(
            (delayed_cosine_lr_scale(1000, 1000, 0.4, MIN_LR_SCALE) - MIN_LR_SCALE).abs() < 1e-9
        );

        // WP-246 / SIM P3-a3: 9k horizon still holds full LR through update 3600
        // (40% of 9000) and is fully decayed at the weekday-slice end.
        assert_eq!(DEFAULT_LIQUID_LR_DECAY_UPDATES, 9_000);
        assert!((delayed_cosine_lr_scale(3600, 9_000, 0.40, MIN_LR_SCALE) - 1.0).abs() < 1e-9);
        assert!(
            (delayed_cosine_lr_scale(9000, 9_000, 0.40, MIN_LR_SCALE) - MIN_LR_SCALE).abs() < 1e-9
        );

        let mlp = gaussian_wolf_config_for(GaussianArchitecture::Mlp);
        let liq = gaussian_wolf_config_for(GaussianArchitecture::LiquidRungs);
        assert!(liq.alpha_lose < mlp.alpha_lose);
        assert!(liq.alpha_win < mlp.alpha_win);
        assert!(
            !gaussian_liquid_wolf_config().ppo.use_hl_gauss,
            "liquid wolf config uses scalar smooth_l1 after P3-a5"
        );
        assert!(
            !gaussian_microstructure_wolf_config().ppo.use_hl_gauss,
            "MLP wolf config must keep a scalar critic"
        );
        assert_eq!(gaussian_liquid_wolf_config().ppo.hl_gauss_bins, 51);
        assert!(!PpoConfig::default().use_hl_gauss);
    }

    struct ResetEnvGuard {
        prev_toggle: Option<String>,
        prev_slices: Option<String>,
    }

    impl ResetEnvGuard {
        fn set(value: &str) -> Self {
            let prev_toggle = std::env::var("TROLLY_RESET_GAUSSIAN_CHECKPOINT").ok();
            let prev_slices = std::env::var("TROLLY_RESET_GAUSSIAN_SLICES").ok();
            // SAFETY: tests that mutate these env vars hold `RESET_ENV_LOCK` for the
            // process, and Drop restores the previous values.
            unsafe {
                std::env::set_var("TROLLY_RESET_GAUSSIAN_CHECKPOINT", value);
                std::env::remove_var("TROLLY_RESET_GAUSSIAN_SLICES");
            }
            Self {
                prev_toggle,
                prev_slices,
            }
        }
    }

    impl Drop for ResetEnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.prev_toggle {
                    Some(v) => std::env::set_var("TROLLY_RESET_GAUSSIAN_CHECKPOINT", v),
                    None => std::env::remove_var("TROLLY_RESET_GAUSSIAN_CHECKPOINT"),
                }
                match &self.prev_slices {
                    Some(v) => std::env::set_var("TROLLY_RESET_GAUSSIAN_SLICES", v),
                    None => std::env::remove_var("TROLLY_RESET_GAUSSIAN_SLICES"),
                }
            }
        }
    }

    #[test]
    fn reset_gaussian_checkpoint_env_accepts_truthy_values() {
        let _lock = crate::gaussian_reset::RESET_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        {
            let _g = ResetEnvGuard::set("1");
            assert!(reset_gaussian_checkpoint_requested());
        }
        {
            let _g = ResetEnvGuard::set("TRUE");
            assert!(reset_gaussian_checkpoint_requested());
        }
        {
            let _g = ResetEnvGuard::set("Yes");
            assert!(reset_gaussian_checkpoint_requested());
        }
        {
            let _g = ResetEnvGuard::set("0");
            assert!(!reset_gaussian_checkpoint_requested());
        }
        {
            let _g = ResetEnvGuard::set("false");
            assert!(!reset_gaussian_checkpoint_requested());
        }
    }

    #[test]
    fn resume_from_skips_latest_when_reset_env_set() {
        let _lock = crate::gaussian_reset::RESET_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let sim = MicrostructureConfig {
            episode_steps: 8,
            rung_count: 4,
            resample_episode_seeds: false,
            ..Default::default()
        };
        let dir = std::env::temp_dir().join(format!(
            "trolly_gym_gaussian_reset_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = GaussianMicrostructureTrainConfig {
            sim: sim.clone(),
            driver: GaussianTrainDriverConfig {
                obs_dim: sim.ladder_obs_dim(),
                horizon: 8,
                rung_count: 4,
                ..Default::default()
            },
            checkpoint_dir: Some(dir.clone()),
            episodes_per_update: 1,
            ..Default::default()
        };
        let mut trained = GaussianMicrostructureTrainSession::new(&cfg);
        let _ = trained.train_step();
        trained.save_checkpoint(&dir, false);
        assert!(dir.join(LATEST_CHECKPOINT).exists());

        let probe = Tensor::zeros(&[1, sim.ladder_obs_dim()], (Kind::Float, Device::Cpu));
        let mu_of = |session: &GaussianMicrostructureTrainSession| {
            let _g = tch::no_grad_guard();
            session.actor_critic().mean_action(&probe).double_value(&[])
        };
        let trained_mu = mu_of(&trained);

        {
            let _g = ResetEnvGuard::set("0");
            let resumed = GaussianMicrostructureTrainSession::resume_from(&dir, &cfg);
            assert!(
                !resumed.started_fresh,
                "unset reset must load best/latest safetensors"
            );
            assert!(
                (mu_of(&resumed) - trained_mu).abs() < 1e-5,
                "resume without reset must restore trained mu"
            );
            assert_eq!(
                resumed.update_count, trained.update_count,
                "resume must restore persisted update_count for the LR schedule"
            );
        }
        {
            let _g = ResetEnvGuard::set("1");
            let fresh = GaussianMicrostructureTrainSession::resume_from(&dir, &cfg);
            assert!(
                fresh.started_fresh,
                "reset env must skip latest.safetensors"
            );
            assert!(
                (mu_of(&fresh) - trained_mu).abs() > 1e-6,
                "fresh session must not reuse the locked checkpoint mu ({trained_mu})"
            );
            crate::gaussian_reset::consume_gaussian_reset_slice(&dir);
            let resumed = GaussianMicrostructureTrainSession::resume_from(&dir, &cfg);
            assert!(
                !resumed.started_fresh,
                "after the host counter hits 0, resume must load the checkpoint"
            );
            assert!(
                (mu_of(&resumed) - trained_mu).abs() < 1e-5,
                "consumed reset counter must restore trained mu"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spo_provides_restoring_gradient_outside_clip_band_where_ppo_zeros_it() {
        let eps = 0.2;
        let adv = Tensor::from_slice(&[1.0_f32]);

        // Ratio r = 1.6 > 1 + eps = 1.2 with positive advantage A = +1.0.
        let r_ppo = Tensor::from_slice(&[1.6_f32]).set_requires_grad(true);
        let loss_ppo = policy_surrogate_loss(&r_ppo, &adv, eps, false).sum(Kind::Float);
        loss_ppo.backward();
        let g_ppo = f64::try_from(r_ppo.grad()).unwrap();
        assert!(
            g_ppo.abs() < 1e-6,
            "PPO-Clip must zero gradient past 1+eps, got {g_ppo}"
        );

        let r_spo = Tensor::from_slice(&[1.6_f32]).set_requires_grad(true);
        let loss_spo = policy_surrogate_loss(&r_spo, &adv, eps, true).sum(Kind::Float);
        loss_spo.backward();
        let g_spo = f64::try_from(r_spo.grad()).unwrap();
        // d(-f_spo)/dr = -A + (|A|/eps)*(r - 1) = -1 + 5*0.6 = +2.0 > 0, so
        // gradient descent decreases r back toward 1 + eps = 1.2.
        assert!(
            (g_spo - 2.0).abs() < 1e-4,
            "SPO must push out-of-band ratio back toward 1+eps (expected +2.0, got {g_spo})"
        );
    }

    #[test]
    fn kl_early_stopping_aborts_remaining_epochs_when_target_kl_exceeded() {
        let obs_dim = 6_i64;
        let mut cfg = gaussian_liquid_wolf_config().ppo;
        cfg.ppo_epochs = 4;
        cfg.lr = 0.05; // Deliberately large step to jump KL on epoch 0
        cfg.target_kl = Some(1e-6);
        let mut trainer = GaussianPpoTrainer::new_on_device(
            obs_dim,
            cfg,
            GaussianArchitecture::Mlp,
            3,
            Device::Cpu,
        );

        let n = 16_i64;
        let obs = Tensor::randn(&[n, obs_dim], (Kind::Float, Device::Cpu));
        let actions = Tensor::zeros(&[n], (Kind::Float, Device::Cpu));
        let old_log_probs = {
            let _g = tch::no_grad_guard();
            trainer.actor_critic.evaluate_actions(&obs, &actions).0
        };
        let returns = Tensor::ones(&[n], (Kind::Float, Device::Cpu));
        let advantages = Tensor::randn(&[n], (Kind::Float, Device::Cpu));
        let batch = RolloutBatch {
            observations: obs,
            actions,
            old_log_probs,
            returns,
            advantages,
        };

        let loss = trainer.policy_update(&batch);
        assert!(loss.is_finite());
        assert_eq!(
            trainer.last_epochs_run, 1,
            "KL early-stop must abort after epoch 0 once approx_kl ({}) > target_kl",
            trainer.last_approx_kl
        );
        assert!(trainer.last_approx_kl > 1e-6);
    }
}
