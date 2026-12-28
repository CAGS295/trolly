//! Temporal Closed-form Continuous-time Liquid (CfC / LTC) Gaussian actor-critic
//! for the WP-034 microstructure inventory MDP.
//!
//! Unlike a stateless rung-loop encoder, each decoupled actor/critic liquid cell
//! maintains a recurrent hidden state `h_t` **across ticks within an episode**
//! (reset only on episode boundaries / `done`). At every tick `t`, the cell
//! computes an input- and state-dependent liquid time constant
//! `τ(x_t, h_{t-1}) = softplus(W_τx · proj(x_t) + W_τh · h_{t-1} + b_τ) + τ_min`
//! and integrates the closed-form LTC ODE over the actual inter-tick interval `Δt`:
//!
//! ```text
//! decay_t = exp(-Δt_t / τ_t)        ∈ (0, 1)
//! c_t     = tanh(W_dx · x'_t + W_dh · h_{t-1})
//! h_t     = decay_t * h_{t-1} + (1 - decay_t) * c_t
//! ```
//!
//! During calm noise, neurons with large `τ_t` smoothly filter whipsaw; during
//! sudden flash crashes or melt-up squeezes, fast neurons (`b_τ` down to `-2.5`,
//! `τ_min = 0.15`) and input modulation snap `h_t` to the new regime within a
//! single tick. Notably, we avoid `LayerNorm` on `x_t` and `h_t` because
//! normalizing across features erases calm-vs-shock amplitude and amplifies tiny
//! near-zero calm hidden states into full-scale actions.

use tch::{nn, nn::Module, Kind, Tensor};

use crate::hl_gauss::HlGaussSpec;

use super::config::PpoConfig;
use super::gaussian_actor_critic::{atanh, gaussian_log_prob, tanh_jacobian};

const MIN_TAU: f64 = 0.15;
const MIN_DT_SECS: f64 = 0.05;
const MAX_DT_SECS: f64 = 60.0;

/// Recurrent hidden state carried across ticks within an episode by
/// [`RungLiquidGaussian`] (reset on episode reset / `done`).
#[derive(Debug)]
pub struct TemporalLiquidState {
    pub actor_h: Tensor,
    pub critic_h: Tensor,
}

impl TemporalLiquidState {
    pub fn shallow_clone(&self) -> Self {
        Self {
            actor_h: self.actor_h.shallow_clone(),
            critic_h: self.critic_h.shallow_clone(),
        }
    }
}

/// One decoupled Closed-form Continuous-time Liquid (CfC / LTC) cell + readout.
struct TemporalLiquidCell {
    input_proj: nn::Linear,
    /// Fused `[drive_in, tau_in]` projection from `H -> 2H` (computed once over `[E, T, H]`).
    in_drive_tau: nn::Linear,
    /// Fused `[drive_rec, tau_rec]` recurrent projection from `H -> 2H`.
    rec_drive_tau: nn::Linear,
    /// Multi-timescale log-like bias on `τ` initialized across `[-2.5, 2.0]`.
    tau_bias: Tensor,
    readout: Vec<nn::Linear>,
    hidden_size: i64,
    out_dim: i64,
}

impl TemporalLiquidCell {
    fn new(p: &nn::Path, obs_dim: i64, hidden_sizes: &[i64]) -> Self {
        let hidden_size = hidden_sizes
            .first()
            .copied()
            .unwrap_or_else(|| obs_dim.max(1));
        let input_proj = nn::linear(p / "input_proj", obs_dim, hidden_size, Default::default());
        let in_drive_tau = nn::linear(
            p / "in_drive_tau",
            hidden_size,
            hidden_size * 2,
            Default::default(),
        );
        let rec_drive_tau = nn::linear(
            p / "rec_drive_tau",
            hidden_size,
            hidden_size * 2,
            Default::default(),
        );
        // Heterogeneous multi-timescale initialization: fast neurons (b_τ ≈ -2.5,
        // τ ≈ 0.23, decay ≈ 0.013 at Δt=1s) snap on tick 1 of shock onset while
        // slow neurons (b_τ ≈ +2.0, τ ≈ 2.28, decay ≈ 0.65) smoothly filter calm noise.
        let tau_bias = p.var(
            "tau_bias",
            &[hidden_size],
            nn::Init::Uniform { lo: -2.5, up: 2.0 },
        );

        let mut readout = Vec::new();
        let mut out_dim = hidden_size;
        for (i, &h) in hidden_sizes.iter().skip(1).enumerate() {
            readout.push(nn::linear(
                p / format!("readout_{i}"),
                out_dim,
                h,
                Default::default(),
            ));
            out_dim = h;
        }
        Self {
            input_proj,
            in_drive_tau,
            rec_drive_tau,
            tau_bias,
            readout,
            hidden_size,
            out_dim,
        }
    }

    fn zero_state(&self, batch: i64, device: tch::Device) -> Tensor {
        Tensor::zeros(&[batch, self.hidden_size], (Kind::Float, device))
    }

    fn apply_readout(&self, h: Tensor) -> Tensor {
        let mut feat = h;
        for layer in &self.readout {
            feat = layer.forward(&feat).tanh();
        }
        feat
    }

    /// Single-tick recurrence step over `Δt = dt_secs` seconds:
    /// `obs: [B, obs_dim]`, `h: [B, H]` -> `(features [B, out_dim], next_h [B, H])`.
    fn step_with_dt(&self, obs: &Tensor, h: &Tensor, dt_secs: f32) -> (Tensor, Tensor) {
        let x_proj = self.input_proj.forward(&obs.to_kind(Kind::Float)).tanh();
        let in_both = self.in_drive_tau.forward(&x_proj).chunk(2, -1);
        let rec_both = self.rec_drive_tau.forward(h).chunk(2, -1);
        let candidate = (&in_both[0] + &rec_both[0]).tanh();
        let tau = (&in_both[1] + &rec_both[1] + &self.tau_bias).softplus() + MIN_TAU;
        let dt = f64::from(dt_secs).clamp(MIN_DT_SECS, MAX_DT_SECS);
        let decay = (tau.reciprocal() * (-dt)).exp();
        let one_minus_decay = decay.neg() + 1.0;
        let next_h = &decay * h + &one_minus_decay * candidate;
        let feat = self.apply_readout(next_h.shallow_clone());
        (feat, next_h)
    }

    /// Full-sequence recurrence over `obs_seq: [E, T, obs_dim]` starting from zero state,
    /// integrating with per-step inter-tick intervals `dt_seq: Option<[E, T]>` (default `1.0`).
    ///
    /// Returns `features: [E, T, out_dim]`, algebraically identical to calling
    /// [`Self::step_with_dt`] for `t = 0..T`.
    fn forward_sequence_with_dt(&self, obs_seq: &Tensor, dt_seq: Option<&Tensor>) -> Tensor {
        let x = obs_seq.to_kind(Kind::Float);
        let sizes = x.size();
        let batch = sizes[0];
        let t_len = sizes[1] as usize;

        // Pre-compute input projections for the entire [E, T, ...] batch in two GEMMs.
        let x_proj = self.input_proj.forward(&x).tanh();
        let in_both = self.in_drive_tau.forward(&x_proj).chunk(2, -1);
        let drive_in_steps = in_both[0].unbind(1);
        let tau_in_steps = in_both[1].unbind(1);
        let dt_steps: Option<Vec<Tensor>> = dt_seq.map(|dts| {
            dts.to_kind(Kind::Float)
                .clamp(MIN_DT_SECS, MAX_DT_SECS)
                .unsqueeze(-1)
                .unbind(1)
        });

        let mut h = self.zero_state(batch, x.device());
        let mut hs = Vec::with_capacity(t_len);
        for t in 0..t_len {
            let rec_both = self.rec_drive_tau.forward(&h).chunk(2, -1);
            let candidate = (&drive_in_steps[t] + &rec_both[0]).tanh();
            let tau = (&tau_in_steps[t] + &rec_both[1] + &self.tau_bias).softplus() + MIN_TAU;
            let decay = match &dt_steps {
                Some(steps) => (&steps[t] * tau.reciprocal()).neg().exp(),
                None => tau.reciprocal().neg().exp(),
            };
            let one_minus_decay = decay.neg() + 1.0;
            h = &decay * &h + &one_minus_decay * candidate;
            hs.push(h.shallow_clone());
        }
        let seq_h = Tensor::stack(&hs, 1);
        self.apply_readout(seq_h)
    }
}

/// Decoupled temporal Closed-form Continuous-time Liquid (CfC / LTC)
/// tanh-Gaussian actor-critic.
pub struct RungLiquidGaussian {
    actor_cell: TemporalLiquidCell,
    critic_cell: TemporalLiquidCell,
    mu_head: nn::Linear,
    log_std_head: nn::Linear,
    value_head: nn::Linear,
    /// `Some` when the critic is an `m`-bin HL-Gauss head; `None` keeps scalar V.
    hl_gauss: Option<HlGaussSpec>,
}

/// Alias emphasizing the temporal CfC architecture carried across ticks.
pub type TemporalLiquidGaussian = RungLiquidGaussian;

impl RungLiquidGaussian {
    /// Build a decoupled temporal CfC actor-critic consuming the full `obs_dim`
    /// vector (depth ladder + trailing market context) at every tick.
    pub fn new(vs: &nn::VarStore, obs_dim: i64, _rung_count: i64, config: &PpoConfig) -> Self {
        let p = vs.root();
        let actor_cell =
            TemporalLiquidCell::new(&(&p / "cfc_actor"), obs_dim, &config.hidden_sizes);
        let critic_cell =
            TemporalLiquidCell::new(&(&p / "cfc_critic"), obs_dim, &config.hidden_sizes);

        let small_head = nn::LinearConfig {
            ws_init: nn::Init::Randn {
                mean: 0.0,
                stdev: 0.01,
            },
            bs_init: Some(nn::Init::Const(0.0)),
            ..Default::default()
        };
        let hl_gauss = if config.use_hl_gauss {
            Some(config.hl_gauss_spec())
        } else {
            None
        };
        let value_out = hl_gauss.as_ref().map(|s| s.bins as i64).unwrap_or(1);
        Self {
            mu_head: nn::linear(&p / "cfc_mu", actor_cell.out_dim, 1, small_head),
            log_std_head: nn::linear(&p / "cfc_log_std", actor_cell.out_dim, 1, small_head),
            value_head: nn::linear(
                &p / "cfc_value",
                critic_cell.out_dim,
                value_out,
                Default::default(),
            ),
            actor_cell,
            critic_cell,
            hl_gauss,
        }
    }

    /// Whether the critic emits HL-Gauss logits instead of a scalar V.
    pub fn uses_hl_gauss(&self) -> bool {
        self.hl_gauss.is_some()
    }

    /// HL-Gauss support when enabled.
    pub fn hl_gauss_spec(&self) -> Option<HlGaussSpec> {
        self.hl_gauss
    }

    /// `cfc_value` output features (`m` bins or `1`).
    pub fn value_head_out_features(&self) -> i64 {
        self.value_head.ws.size()[0]
    }

    /// Softmax-decode HL-Gauss logits via `symexp(E[z])`, or squeeze a scalar head.
    ///
    /// Output shape is the logits shape without the last dim: `[B]` or `[E, T]`.
    fn decode_value(&self, logits: &Tensor) -> Tensor {
        let Some(spec) = self.hl_gauss else {
            return logits.squeeze_dim(-1);
        };
        let probs = logits.softmax(-1, Kind::Float);
        let centers: Vec<f32> = spec.bin_centers().iter().map(|&z| z as f32).collect();
        let z = Tensor::from_slice(&centers)
            .to_kind(Kind::Float)
            .to_device(logits.device());
        let expected_z = (&probs * z).sum_dim_intlist(&[-1i64][..], false, Kind::Float);
        expected_z.sign() * (expected_z.abs().exp() - 1.0)
    }

    pub fn device(&self) -> tch::Device {
        self.mu_head.ws.device()
    }

    /// Allocate zero initial recurrent hidden states for `batch` parallel episodes.
    pub fn init_state(&self, batch: i64) -> TemporalLiquidState {
        let device = self.device();
        TemporalLiquidState {
            actor_h: self.actor_cell.zero_state(batch, device),
            critic_h: self.critic_cell.zero_state(batch, device),
        }
    }

    /// Advance one tick with explicit recurrent state and unit `Δt = 1.0`:
    /// returns `(mu [B], log_std [B], value [B], next_state)`.
    pub fn forward_step(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
    ) -> (Tensor, Tensor, Tensor, TemporalLiquidState) {
        self.forward_step_with_dt(obs, state, 1.0)
    }

    /// Advance one tick with explicit recurrent state and inter-tick elapsed
    /// seconds `dt_secs`: returns `(mu [B], log_std [B], value [B], next_state)`.
    pub fn forward_step_with_dt(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
        dt_secs: f32,
    ) -> (Tensor, Tensor, Tensor, TemporalLiquidState) {
        let (mu, log_std, value, _logits, next) =
            self.forward_step_with_dt_and_logits(obs, state, dt_secs);
        (mu, log_std, value, next)
    }

    /// Same as [`Self::forward_step_with_dt`] plus critic logits
    /// (`[B, m]` when HL-Gauss, else `[B, 1]`).
    pub fn forward_step_with_dt_and_logits(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
        dt_secs: f32,
    ) -> (Tensor, Tensor, Tensor, Tensor, TemporalLiquidState) {
        let x = obs.to_kind(Kind::Float);
        let batch = x.size()[0];
        let zero_fallback;
        let st = match state {
            Some(s) => s,
            None => {
                zero_fallback = self.init_state(batch);
                &zero_fallback
            }
        };
        let (h_actor, next_actor_h) = self.actor_cell.step_with_dt(&x, &st.actor_h, dt_secs);
        let (h_critic, next_critic_h) = self.critic_cell.step_with_dt(&x, &st.critic_h, dt_secs);
        let mu = self.mu_head.forward(&h_actor).squeeze_dim(-1);
        let log_std = self
            .log_std_head
            .forward(&h_actor)
            .squeeze_dim(-1)
            .clamp(-2.0, 0.5);
        let logits = self.value_head.forward(&h_critic);
        let value = self.decode_value(&logits);
        (
            mu,
            log_std,
            value,
            logits,
            TemporalLiquidState {
                actor_h: next_actor_h,
                critic_h: next_critic_h,
            },
        )
    }

    /// Deterministic mean action `tanh(μ)` + updated recurrent state (`Δt = 1.0`).
    pub fn mean_action_step(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
    ) -> (Tensor, TemporalLiquidState) {
        self.mean_action_step_with_dt(obs, state, 1.0)
    }

    /// Deterministic mean action `tanh(μ)` + updated recurrent state over `dt_secs`.
    pub fn mean_action_step_with_dt(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
        dt_secs: f32,
    ) -> (Tensor, TemporalLiquidState) {
        let (mu, _, _, next_state) = self.forward_step_with_dt(obs, state, dt_secs);
        (mu.tanh(), next_state)
    }

    /// Sample `a = tanh(z)` + log-prob + critic value + updated recurrent state (`Δt = 1.0`).
    pub fn action_and_log_prob_step(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
    ) -> (Tensor, Tensor, Tensor, TemporalLiquidState) {
        self.action_and_log_prob_step_with_dt(obs, state, 1.0)
    }

    /// Sample `a = tanh(z)` + log-prob + critic value + updated recurrent state over `dt_secs`.
    pub fn action_and_log_prob_step_with_dt(
        &self,
        obs: &Tensor,
        state: Option<&TemporalLiquidState>,
        dt_secs: f32,
    ) -> (Tensor, Tensor, Tensor, TemporalLiquidState) {
        let (mu, log_std, value, next_state) = self.forward_step_with_dt(obs, state, dt_secs);
        let std = log_std.exp();
        let noise = mu.randn_like();
        let pre_tanh = &mu + &std * noise;
        let action = pre_tanh.tanh();
        let log_prob = gaussian_log_prob(&pre_tanh, &mu, &log_std) - tanh_jacobian(&pre_tanh);
        (action, log_prob, value, next_state)
    }

    /// Full-episode sequence forward over `obs_seq: [E, T, obs_dim]` from zero state
    /// with unit `Δt = 1.0`: returns `(mu [E, T], log_std [E, T], values [E, T])`.
    pub fn forward_sequence(&self, obs_seq: &Tensor) -> (Tensor, Tensor, Tensor) {
        self.forward_sequence_with_dt(obs_seq, None)
    }

    /// Full-episode sequence forward over `obs_seq: [E, T, obs_dim]` with optional
    /// per-step `dt_seq: [E, T]` in seconds.
    pub fn forward_sequence_with_dt(
        &self,
        obs_seq: &Tensor,
        dt_seq: Option<&Tensor>,
    ) -> (Tensor, Tensor, Tensor) {
        let (mu, log_std, values, _logits) =
            self.forward_sequence_with_dt_and_logits(obs_seq, dt_seq);
        (mu, log_std, values)
    }

    /// Same as [`Self::forward_sequence_with_dt`] plus critic logits
    /// (`[E, T, m]` when HL-Gauss, else `[E, T, 1]`).
    pub fn forward_sequence_with_dt_and_logits(
        &self,
        obs_seq: &Tensor,
        dt_seq: Option<&Tensor>,
    ) -> (Tensor, Tensor, Tensor, Tensor) {
        let h_actor = self.actor_cell.forward_sequence_with_dt(obs_seq, dt_seq);
        let h_critic = self.critic_cell.forward_sequence_with_dt(obs_seq, dt_seq);
        let mu = self.mu_head.forward(&h_actor).squeeze_dim(-1);
        let log_std = self
            .log_std_head
            .forward(&h_actor)
            .squeeze_dim(-1)
            .clamp(-2.0, 0.5);
        let logits = self.value_head.forward(&h_critic);
        let values = self.decode_value(&logits);
        (mu, log_std, values, logits)
    }

    /// Single-pass sequence evaluation for recurrent PPO BPTT (`Δt = 1.0`).
    pub fn evaluate_sequence(
        &self,
        obs_seq: &Tensor,
        actions_seq: &Tensor,
    ) -> (Tensor, Tensor, Tensor, Tensor) {
        self.evaluate_sequence_with_dt(obs_seq, actions_seq, None)
    }

    /// Single-pass sequence evaluation for recurrent PPO BPTT with optional
    /// per-step inter-tick `dt_seq: [E, T]` in seconds:
    /// `obs_seq: [E, T, obs_dim]`, `actions_seq: [E, T]` ->
    /// `(log_probs [E, T], entropy [E, T], mu [E, T], values [E, T])`.
    pub fn evaluate_sequence_with_dt(
        &self,
        obs_seq: &Tensor,
        actions_seq: &Tensor,
        dt_seq: Option<&Tensor>,
    ) -> (Tensor, Tensor, Tensor, Tensor) {
        let (log_prob, entropy, mu, values, _logits) =
            self.evaluate_sequence_with_dt_and_logits(obs_seq, actions_seq, dt_seq);
        (log_prob, entropy, mu, values)
    }

    /// Same as [`Self::evaluate_sequence_with_dt`] plus critic logits for CE loss.
    pub fn evaluate_sequence_with_dt_and_logits(
        &self,
        obs_seq: &Tensor,
        actions_seq: &Tensor,
        dt_seq: Option<&Tensor>,
    ) -> (Tensor, Tensor, Tensor, Tensor, Tensor) {
        let (mu, log_std, values, logits) =
            self.forward_sequence_with_dt_and_logits(obs_seq, dt_seq);
        let action = actions_seq.clamp(-0.999_999, 0.999_999);
        let pre_tanh = atanh(&action);
        let log_prob = gaussian_log_prob(&pre_tanh, &mu, &log_std) - tanh_jacobian(&pre_tanh);
        let entropy = 0.5 * (1.0 + std::f64::consts::LN_2 + std::f64::consts::PI.ln()) + &log_std;
        (log_prob, entropy, mu, values, logits)
    }

    /// Single-tick stateless convenience wrapper (starts from zero hidden state).
    pub fn forward(&self, obs: &Tensor) -> (Tensor, Tensor, Tensor) {
        let (mu, log_std, value, _) = self.forward_step(obs, None);
        (mu, log_std, value)
    }

    /// Single-tick deterministic mean action from zero hidden state.
    pub fn mean_action(&self, obs: &Tensor) -> Tensor {
        let (mu, _, _) = self.forward(obs);
        mu.tanh()
    }

    /// Single-tick action sample from zero hidden state.
    pub fn action_and_log_prob(&self, obs: &Tensor) -> (Tensor, Tensor, Tensor) {
        let (action, log_prob, value, _) = self.action_and_log_prob_step(obs, None);
        (action, log_prob, value)
    }

    /// Single-tick action evaluation from zero hidden state.
    pub fn evaluate_actions(&self, obs: &Tensor, actions: &Tensor) -> (Tensor, Tensor) {
        let (mu, log_std, _) = self.forward(obs);
        let action = actions.clamp(-0.999_999, 0.999_999);
        let pre_tanh = atanh(&action);
        let log_prob = gaussian_log_prob(&pre_tanh, &mu, &log_std) - tanh_jacobian(&pre_tanh);
        let entropy = 0.5 * (1.0 + std::f64::consts::LN_2 + std::f64::consts::PI.ln()) + &log_std;
        (log_prob, entropy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::LADDER_FEATURES_PER_RUNG;
    use tch::Device;

    fn model(rungs: i64) -> (nn::VarStore, RungLiquidGaussian) {
        let vs = nn::VarStore::new(Device::Cpu);
        let obs_dim = rungs * LADDER_FEATURES_PER_RUNG as i64;
        let ac = RungLiquidGaussian::new(&vs, obs_dim, rungs, &PpoConfig::default());
        (vs, ac)
    }

    #[test]
    fn rung_liquid_does_not_repeat_flat_x() {
        let (_vs, ac) = model(4);
        let mut obs = vec![0.0_f32; 20];
        for k in 0..4 {
            obs[k * 5] = k as f32 * 0.25;
            obs[k * 5 + 3] = 0.0625;
        }
        let t = Tensor::from_slice(&obs).view([1, 20]);
        let (mu, log_std, value) = ac.forward(&t);
        assert_eq!(mu.size(), vec![1]);
        assert_eq!(log_std.size(), vec![1]);
        assert_eq!(value.size(), vec![1]);
        assert!(mu.isfinite().all().int64_value(&[]) != 0);
    }

    #[test]
    fn rung_liquid_log_prob_finite() {
        let (_vs, ac) = model(4);
        let obs = Tensor::randn(&[8, 20], (Kind::Float, Device::Cpu));
        let (action, log_prob, _) = ac.action_and_log_prob(&obs);
        assert!(action.abs().max().double_value(&[]) < 1.0);
        assert!(log_prob.isfinite().all().int64_value(&[]) != 0);
        let (eval_lp, entropy) = ac.evaluate_actions(&obs, &action);
        assert!(eval_lp.isfinite().all().int64_value(&[]) != 0);
        assert!(entropy.isfinite().all().int64_value(&[]) != 0);
    }

    #[test]
    fn rung_liquid_consumes_trailing_market_context() {
        let vs = nn::VarStore::new(Device::Cpu);
        let rungs = 4_i64;
        let obs_dim = rungs * LADDER_FEATURES_PER_RUNG as i64 + 6;
        let ac = RungLiquidGaussian::new(&vs, obs_dim, rungs, &PpoConfig::default());
        let mut a = vec![0.0_f32; obs_dim as usize];
        let mut b = vec![0.0_f32; obs_dim as usize];
        a[20] = 0.9;
        a[21] = 0.8;
        b[20] = -0.9;
        b[21] = -0.8;
        let ta = Tensor::from_slice(&a).view([1, obs_dim]);
        let tb = Tensor::from_slice(&b).view([1, obs_dim]);
        let ma = ac.mean_action(&ta).double_value(&[]);
        let mb = ac.mean_action(&tb).double_value(&[]);
        assert!(
            (ma - mb).abs() > 1e-6,
            "mean action must react to market context: {ma} vs {mb}"
        );
    }

    #[test]
    fn temporal_liquid_step_and_sequence_outputs_match_exactly() {
        let vs = nn::VarStore::new(Device::Cpu);
        let obs_dim = 26_i64;
        let ac = RungLiquidGaussian::new(&vs, obs_dim, 4, &PpoConfig::default());
        let obs_seq = Tensor::randn(&[3, 12, obs_dim], (Kind::Float, Device::Cpu));

        let (seq_mu, seq_log_std, seq_val) = ac.forward_sequence(&obs_seq);
        assert_eq!(seq_mu.size(), vec![3, 12]);
        assert_eq!(seq_log_std.size(), vec![3, 12]);
        assert_eq!(seq_val.size(), vec![3, 12]);

        let mut state = ac.init_state(3);
        let mut step_mus = Vec::new();
        let mut step_log_stds = Vec::new();
        let mut step_vals = Vec::new();
        for t in 0..12 {
            let obs_t = obs_seq.select(1, t);
            let (mu, ls, val, next) = ac.forward_step(&obs_t, Some(&state));
            step_mus.push(mu);
            step_log_stds.push(ls);
            step_vals.push(val);
            state = next;
        }
        let mus = Tensor::stack(&step_mus, 1);
        let lss = Tensor::stack(&step_log_stds, 1);
        let vals = Tensor::stack(&step_vals, 1);

        let mu_err = (&seq_mu - &mus).abs().max().double_value(&[]);
        let ls_err = (&seq_log_std - &lss).abs().max().double_value(&[]);
        let val_err = (&seq_val - &vals).abs().max().double_value(&[]);
        assert!(mu_err < 1e-5, "step vs sequence mu mismatch: {mu_err}");
        assert!(ls_err < 1e-5, "step vs sequence log_std mismatch: {ls_err}");
        assert!(val_err < 1e-5, "step vs sequence value mismatch: {val_err}");
    }

    #[test]
    fn temporal_liquid_carries_memory_across_ticks() {
        let vs = nn::VarStore::new(Device::Cpu);
        let obs_dim = 26_i64;
        let ac = RungLiquidGaussian::new(&vs, obs_dim, 4, &PpoConfig::default());
        let crash_obs = Tensor::full(&[1, obs_dim], -0.8, (Kind::Float, Device::Cpu));
        let squeeze_obs = Tensor::full(&[1, obs_dim], 0.8, (Kind::Float, Device::Cpu));
        let neutral_obs = Tensor::zeros(&[1, obs_dim], (Kind::Float, Device::Cpu));

        let mut st_crash = ac.init_state(1);
        let mut st_squeeze = ac.init_state(1);
        for _ in 0..4 {
            let (_, next_c) = ac.mean_action_step(&crash_obs, Some(&st_crash));
            let (_, next_s) = ac.mean_action_step(&squeeze_obs, Some(&st_squeeze));
            st_crash = next_c;
            st_squeeze = next_s;
        }
        // Identical current observation must produce different actions depending on prior regime history.
        let (a_after_crash, _) = ac.mean_action_step(&neutral_obs, Some(&st_crash));
        let (a_after_squeeze, _) = ac.mean_action_step(&neutral_obs, Some(&st_squeeze));
        let diff = (a_after_crash.double_value(&[]) - a_after_squeeze.double_value(&[])).abs();
        assert!(
            diff > 1e-5,
            "temporal liquid must distinguish crash vs squeeze history on identical current obs: diff={diff}"
        );
    }

    #[test]
    fn temporal_liquid_variable_dt_step_matches_sequence_and_scales_decay() {
        let vs = nn::VarStore::new(Device::Cpu);
        let obs_dim = 26_i64;
        let ac = RungLiquidGaussian::new(&vs, obs_dim, 4, &PpoConfig::default());
        let obs_seq = Tensor::randn(&[1, 8, obs_dim], (Kind::Float, Device::Cpu));
        let dts_vec: [f32; 8] = [1.0, 0.1, 0.25, 2.5, 0.05, 8.0, 1.0, 0.5];
        let dt_seq = Tensor::from_slice(&dts_vec).view([1, 8]);

        let (seq_mu, seq_ls, seq_val) = ac.forward_sequence_with_dt(&obs_seq, Some(&dt_seq));
        let mut state = ac.init_state(1);
        let mut step_mus = Vec::new();
        let mut step_lss = Vec::new();
        let mut step_vals = Vec::new();
        for (t, &dt) in dts_vec.iter().enumerate() {
            let obs_t = obs_seq.select(1, t as i64);
            let (mu, ls, val, next) = ac.forward_step_with_dt(&obs_t, Some(&state), dt);
            step_mus.push(mu);
            step_lss.push(ls);
            step_vals.push(val);
            state = next;
        }
        let mus = Tensor::stack(&step_mus, 1);
        let lss = Tensor::stack(&step_lss, 1);
        let vals = Tensor::stack(&step_vals, 1);

        let mu_err = (&seq_mu - &mus).abs().max().double_value(&[]);
        let ls_err = (&seq_ls - &lss).abs().max().double_value(&[]);
        let val_err = (&seq_val - &vals).abs().max().double_value(&[]);
        assert!(mu_err < 1e-5, "variable-dt mu mismatch: {mu_err}");
        assert!(ls_err < 1e-5, "variable-dt log_std mismatch: {ls_err}");
        assert!(val_err < 1e-5, "variable-dt value mismatch: {val_err}");

        // Larger Δt must decay prior state faster than tiny Δt on identical input.
        let shock = Tensor::full(&[1, obs_dim], 1.0, (Kind::Float, Device::Cpu));
        let calm = Tensor::full(&[1, obs_dim], -1.0, (Kind::Float, Device::Cpu));
        let (_, _, _, st_after_shock) = ac.forward_step_with_dt(&shock, None, 1.0);
        let (_, _, _, st_short) = ac.forward_step_with_dt(&calm, Some(&st_after_shock), 0.1);
        let (_, _, _, st_long) = ac.forward_step_with_dt(&calm, Some(&st_after_shock), 10.0);
        let dist_short = (&st_short.actor_h - &st_after_shock.actor_h)
            .abs()
            .mean(Kind::Float)
            .double_value(&[]);
        let dist_long = (&st_long.actor_h - &st_after_shock.actor_h)
            .abs()
            .mean(Kind::Float)
            .double_value(&[]);
        assert!(
            dist_long > dist_short,
            "larger dt must move hidden state further from prior state: long={dist_long} short={dist_short}"
        );
    }

    fn hl_gauss_config() -> PpoConfig {
        PpoConfig {
            use_hl_gauss: true,
            ..PpoConfig::default()
        }
    }

    #[test]
    fn hl_gauss_value_head_is_m_bins_but_decoded_value_stays_scalar() {
        let vs = nn::VarStore::new(Device::Cpu);
        let obs_dim = 20_i64;
        let ac = RungLiquidGaussian::new(&vs, obs_dim, 4, &hl_gauss_config());
        assert!(ac.uses_hl_gauss());
        assert_eq!(ac.value_head_out_features(), 51);
        let obs = Tensor::randn(&[3, obs_dim], (Kind::Float, Device::Cpu));
        let (mu, log_std, value) = ac.forward(&obs);
        assert_eq!(mu.size(), vec![3]);
        assert_eq!(log_std.size(), vec![3]);
        assert_eq!(value.size(), vec![3]);
        let (_, _, _, logits, _) = ac.forward_step_with_dt_and_logits(&obs, None, 1.0);
        assert_eq!(logits.size(), vec![3, 51]);
        let obs_seq = Tensor::randn(&[2, 5, obs_dim], (Kind::Float, Device::Cpu));
        let (seq_mu, _, seq_val, seq_logits) =
            ac.forward_sequence_with_dt_and_logits(&obs_seq, None);
        assert_eq!(seq_mu.size(), vec![2, 5]);
        assert_eq!(seq_val.size(), vec![2, 5]);
        assert_eq!(seq_logits.size(), vec![2, 5, 51]);
    }

    #[test]
    fn hl_gauss_value_head_checkpoint_round_trip() {
        let cfg = hl_gauss_config();
        let obs_dim = 20_i64;
        let vs_orig = nn::VarStore::new(Device::Cpu);
        let ac_orig = RungLiquidGaussian::new(&vs_orig, obs_dim, 4, &cfg);
        assert_eq!(ac_orig.value_head_out_features(), 51);
        let obs = Tensor::randn(&[2, obs_dim], (Kind::Float, Device::Cpu));
        let (mu_b, ls_b, val_b, logits_b, _) =
            ac_orig.forward_step_with_dt_and_logits(&obs, None, 1.0);

        let path = std::env::temp_dir().join(format!(
            "trolly_gym_hl_gauss_cfc_value_{}.safetensors",
            std::process::id()
        ));
        vs_orig.save(&path).expect("save HL-Gauss checkpoint");

        let mut vs_new = nn::VarStore::new(Device::Cpu);
        let ac_new = RungLiquidGaussian::new(&vs_new, obs_dim, 4, &cfg);
        vs_new.load(&path).expect("load HL-Gauss checkpoint");
        let (mu_a, ls_a, val_a, logits_a, _) =
            ac_new.forward_step_with_dt_and_logits(&obs, None, 1.0);

        let mu_err = (&mu_b - &mu_a).abs().max().double_value(&[]);
        let ls_err = (&ls_b - &ls_a).abs().max().double_value(&[]);
        let val_err = (&val_b - &val_a).abs().max().double_value(&[]);
        let logit_err = (&logits_b - &logits_a).abs().max().double_value(&[]);
        assert!(mu_err < 1e-6, "HL-Gauss mu mismatch after load: {mu_err}");
        assert!(
            ls_err < 1e-6,
            "HL-Gauss log_std mismatch after load: {ls_err}"
        );
        assert!(
            val_err < 1e-6,
            "HL-Gauss decoded V mismatch after load: {val_err}"
        );
        assert!(
            logit_err < 1e-6,
            "HL-Gauss 51-way logits mismatch after load: {logit_err}"
        );
        assert_eq!(logits_a.size(), vec![2, 51]);
        let _ = std::fs::remove_file(&path);
    }
}
