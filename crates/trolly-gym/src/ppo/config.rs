//! Hyperparameter structs for PPO and WoLF-PPO.

use crate::hl_gauss::{
    HlGaussSpec, DEFAULT_HL_GAUSS_BINS, DEFAULT_HL_GAUSS_SIGMA_SCALE, DEFAULT_HL_GAUSS_V_MAX,
    DEFAULT_HL_GAUSS_V_MIN,
};

/// Actor-critic network architecture used by PPO trainers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorCriticArchitecture {
    /// Existing shared MLP trunk with policy and value heads.
    Mlp,
    /// Liquid neural network cell with policy and value heads.
    Liquid,
}

impl Default for ActorCriticArchitecture {
    fn default() -> Self {
        Self::Mlp
    }
}

/// PPO hyperparameters.
///
/// Defaults match a small-MLP regime suitable for matrix-game experiments:
/// hidden [20, 20], SGD, ε = 0.2, c1 = 0.5, c2 = 0.01.
#[derive(Debug, Clone)]
pub struct PpoConfig {
    /// Clipping parameter ε — bounds the policy ratio in L^CLIP (PPO Eq. 1).
    pub clip_epsilon: f64,
    /// Entropy bonus coefficient c2. Higher values encourage exploration.
    pub entropy_coef: f64,
    /// Value loss coefficient c1.
    pub value_coef: f64,
    /// Gradient update epochs per rollout batch.
    pub ppo_epochs: usize,
    /// Actor-critic architecture. Defaults to the existing MLP.
    pub architecture: ActorCriticArchitecture,
    /// Hidden layer sizes for the shared actor-critic network.
    ///
    /// For [`ActorCriticArchitecture::Mlp`], every entry is a tanh MLP layer.
    /// For [`ActorCriticArchitecture::Liquid`], the first entry is the liquid
    /// state width and any remaining entries are tanh readout layers.
    /// Default `[20, 20]` per Ratcliffe et al. matrix-game experiments.
    pub hidden_sizes: Vec<i64>,
    /// Fixed Euler-style liquid cell steps per forward pass.
    ///
    /// Ignored by the MLP architecture.
    pub liquid_steps: usize,
    /// Base learning rate (PPO only; WoLF-PPO overrides with dual rates).
    pub lr: f64,
    /// Use Adam optimizer when true; SGD is the default.
    pub use_adam: bool,
    /// Use Simple Policy Optimization (SPO, arXiv:2401.16025v9) quadratic
    /// trust-region surrogate `r*A - (|A|/(2*eps))*(r-1)^2` instead of PPO-Clip.
    pub use_spo: bool,
    /// Optional per-epoch `approx_kl` early-stop ceiling (e.g. `Some(0.015)`).
    /// When exceeded after epoch 0, remaining PPO epochs abort cleanly.
    pub target_kl: Option<f64>,
    /// Use an HL-Gauss categorical critic (`Linear(H, m)` softmax over `symlog`
    /// bins) instead of a scalar `smooth_l1` value head. Default `false` so
    /// matrix-game MLP PPO is unchanged; `gaussian_liquid_wolf_config` enables it.
    pub use_hl_gauss: bool,
    /// Number of HL-Gauss bins `m` (odd; inclusive of endpoints). Ignored unless
    /// [`Self::use_hl_gauss`].
    pub hl_gauss_bins: usize,
    /// Inclusive lower edge of the `symlog` support.
    pub hl_gauss_v_min: f64,
    /// Inclusive upper edge of the `symlog` support.
    pub hl_gauss_v_max: f64,
    /// Gaussian CDF smoothing width as a multiple of bin spacing (`sigma = scale * delta`).
    pub hl_gauss_sigma_scale: f64,
}

impl Default for PpoConfig {
    fn default() -> Self {
        Self {
            clip_epsilon: 0.2,
            entropy_coef: 0.01,
            value_coef: 0.5,
            ppo_epochs: 4,
            architecture: ActorCriticArchitecture::Mlp,
            hidden_sizes: vec![20, 20],
            liquid_steps: 4,
            lr: 0.01,
            use_adam: false,
            use_spo: false,
            target_kl: None,
            use_hl_gauss: false,
            hl_gauss_bins: DEFAULT_HL_GAUSS_BINS,
            hl_gauss_v_min: DEFAULT_HL_GAUSS_V_MIN,
            hl_gauss_v_max: DEFAULT_HL_GAUSS_V_MAX,
            hl_gauss_sigma_scale: DEFAULT_HL_GAUSS_SIGMA_SCALE,
        }
    }
}

impl PpoConfig {
    /// HL-Gauss support derived from these knobs (`bins` floored at 2).
    pub fn hl_gauss_spec(&self) -> HlGaussSpec {
        HlGaussSpec {
            bins: self.hl_gauss_bins.max(2),
            v_min: self.hl_gauss_v_min,
            v_max: self.hl_gauss_v_max,
            sigma_scale: self.hl_gauss_sigma_scale,
        }
    }
}

/// WoLF-PPO hyperparameters (Ratcliffe et al., IEEE CoG 2019, paper_176).
///
/// WoLF (Win-or-Learn-Fast) extends PPO with dual learning rates selected by
/// comparing the current episode payoff against a rolling average estimate of
/// the Nash-Equilibrium Seeking (NES) payoff:
///
/// - **α_WIN**: used when `current_payoff > rolling_avg` (winning regime).
///   Smaller rate to converge at equilibrium.
/// - **α_LOSE**: used otherwise (losing regime).
///   Larger rate to adapt and escape suboptimal strategies.
///
/// Ratio constraint: `α_WIN = α_LOSE / 4`.
#[derive(Debug, Clone)]
pub struct WolfPpoConfig {
    /// Base PPO config (actor-critic architecture and loss coefficients).
    pub ppo: PpoConfig,
    /// Learning rate when losing (current payoff ≤ rolling estimate).
    pub alpha_lose: f64,
    /// Learning rate when winning (current payoff > rolling estimate).
    /// Must satisfy `alpha_win = alpha_lose / 4`.
    pub alpha_win: f64,
    /// Rolling window length for the NES payoff estimate.
    pub payoff_window: usize,
}

impl Default for WolfPpoConfig {
    fn default() -> Self {
        let alpha_lose = 0.01;
        Self {
            ppo: PpoConfig::default(),
            alpha_lose,
            alpha_win: alpha_lose / 4.0,
            payoff_window: 100,
        }
    }
}

impl WolfPpoConfig {
    /// Set `alpha_lose`; derives `alpha_win = alpha_lose / 4` automatically.
    pub fn with_alpha_lose(mut self, alpha_lose: f64) -> Self {
        self.alpha_lose = alpha_lose;
        self.alpha_win = alpha_lose / 4.0;
        self
    }
}
