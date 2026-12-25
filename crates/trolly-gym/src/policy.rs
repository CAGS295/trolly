//! Policy providers for stream-backed environment stepping.

use std::path::Path;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Mutex,
};

use trolly_strategy::SignedTargetDeadband;

use crate::action::Action;
use crate::safetensors_policy::SafetensorsGaussianPolicy;

#[cfg(feature = "torch")]
use std::path::PathBuf;

/// Deadzone used by [`Action::quantize_inventory`] when none is supplied.
pub const DEFAULT_INVENTORY_DEADZONE: f32 = 0.25;

/// Sticky `|Δa|` floor applied after `tanh(μ)` / decoded mean and before
/// [`Action::quantize_inventory`].
///
/// Suppresses calm `|Δa| = 0.05` jitter so demo orders do not churn, but still
/// lets a `0 → ±0.8` shock through (`0.8 > 0.15`).
pub const DEFAULT_TURNOVER_MIN_DELTA: f32 = 0.15;

/// Errors from [`decode_gaussian_mean_output`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GaussianMeanDecodeError {
    Empty,
    UnexpectedLen(usize),
    NonFinite,
}

impl std::fmt::Display for GaussianMeanDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "ONNX Gaussian μ head returned no outputs"),
            Self::UnexpectedLen(len) => write!(
                f,
                "ONNX Gaussian μ head returned {len} values; expected [1] or [1,1]"
            ),
            Self::NonFinite => write!(f, "ONNX Gaussian μ is not finite"),
        }
    }
}

impl std::error::Error for GaussianMeanDecodeError {}

/// Decode a static Gaussian μ head (`[1]` or flattened `[1,1]`).
///
/// The first value is clamped to `(-1, 1)` so WP-035 quantization sees the
/// same inventory target as the torch mean-action path.
pub fn decode_gaussian_mean_output(output: &[f32]) -> Result<f32, GaussianMeanDecodeError> {
    if output.is_empty() {
        return Err(GaussianMeanDecodeError::Empty);
    }
    if output.len() > 2 {
        return Err(GaussianMeanDecodeError::UnexpectedLen(output.len()));
    }
    let mean = output[0];
    if !mean.is_finite() {
        return Err(GaussianMeanDecodeError::NonFinite);
    }
    Ok(crate::sim::clamp_inventory_target(mean))
}

/// Injectable action provider for [`crate::Env`] stepping.
pub trait PolicyProvider {
    fn act(&self, obs: &[f32]) -> Action;

    /// Choose side and an optional non-primary dispatch symbol.
    ///
    /// Default keeps [`PolicyProvider::act`] on the primary Env pair so
    /// existing Hold / 3-logit / Gaussian providers stay unchanged. Override
    /// to `Action::dispatch` a tracked extra symbol. Qty stays
    /// `EnvConfig.default_qty`; side is `Buy` / `Sell` / `Hold`.
    fn decide(&self, obs: &[f32]) -> crate::action::ActionDecision {
        crate::action::ActionDecision {
            action: self.act(obs),
            symbol: None,
        }
    }

    /// Clear recurrent hidden state, wall-clock `Δt`, and the turnover deadband.
    ///
    /// Call on session start and live websocket (re)connect. Default is a no-op
    /// so Hold / 3-logit / closure providers stay unchanged. Do not call between
    /// `TapeHop` iterations in one demo session.
    fn reset_state(&self) {}
}

/// Pin every decision from `inner` onto one tracked observation symbol.
///
/// Used by `execute policy-demo --dispatch-symbol`. Unknown names still fall
/// back to the primary Env pair inside [`crate::Env::step`].
#[derive(Debug, Clone)]
pub struct DispatchSymbolPolicy<'a, P: ?Sized> {
    inner: &'a P,
    symbol: String,
}

impl<'a, P: PolicyProvider + ?Sized> DispatchSymbolPolicy<'a, P> {
    pub fn new(inner: &'a P, symbol: impl Into<String>) -> Self {
        Self {
            inner,
            symbol: symbol.into(),
        }
    }

    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    pub fn inner(&self) -> &'a P {
        self.inner
    }
}

impl<P: PolicyProvider + ?Sized> PolicyProvider for DispatchSymbolPolicy<'_, P> {
    fn act(&self, obs: &[f32]) -> Action {
        self.inner.act(obs)
    }

    fn decide(&self, obs: &[f32]) -> crate::action::ActionDecision {
        crate::action::ActionDecision {
            action: self.inner.act(obs),
            symbol: Some(self.symbol.clone()),
        }
    }

    fn reset_state(&self) {
        self.inner.reset_state();
    }
}

/// Wrap a target-inventory source and quantize onto `{Hold,Buy,Sell}`.
///
/// Used to join WP-033/WP-034 Gaussian `a ∈ (-1, 1)` onto the live
/// [`Action::dispatch`] path without a parallel order builder.
#[derive(Debug, Clone)]
pub struct QuantizeInventoryPolicy<F> {
    choose_target: F,
    hold_deadzone: f32,
}

impl<F> QuantizeInventoryPolicy<F>
where
    F: Fn(&[f32]) -> f32,
{
    pub fn new(choose_target: F, hold_deadzone: f32) -> Self {
        Self {
            choose_target,
            hold_deadzone,
        }
    }
}

impl<F> PolicyProvider for QuantizeInventoryPolicy<F>
where
    F: Fn(&[f32]) -> f32,
{
    fn act(&self, obs: &[f32]) -> Action {
        Action::quantize_inventory((self.choose_target)(obs), self.hold_deadzone)
    }
}

/// Mean-action source with a sticky signed-target turnover guard.
///
/// Applies [`SignedTargetDeadband`] after the mean is clamped to `(-1, 1)` and
/// before [`Action::quantize_inventory`]. Unit tests cover this wrapper without
/// libtorch; recorded-mean / live Gaussian paths use the same filter.
pub struct DeadbandedMeanPolicy<F> {
    mean: F,
    hold_deadzone: f32,
    deadband: Mutex<SignedTargetDeadband>,
}

impl<F> DeadbandedMeanPolicy<F>
where
    F: Fn(&[f32]) -> f32,
{
    pub fn new(mean: F, hold_deadzone: f32, turnover_min_delta: f32) -> Self {
        Self {
            mean,
            hold_deadzone,
            deadband: Mutex::new(SignedTargetDeadband::new(turnover_min_delta)),
        }
    }

    pub fn with_turnover_min_delta(self, min_delta: f32) -> Self {
        Self {
            mean: self.mean,
            hold_deadzone: self.hold_deadzone,
            deadband: Mutex::new(SignedTargetDeadband::new(min_delta)),
        }
    }
}

impl<F> PolicyProvider for DeadbandedMeanPolicy<F>
where
    F: Fn(&[f32]) -> f32,
{
    fn act(&self, obs: &[f32]) -> Action {
        let raw = crate::sim::clamp_inventory_target((self.mean)(obs));
        let filtered = filter_signed_target(&self.deadband, raw);
        Action::quantize_inventory(filtered, self.hold_deadzone)
    }

    fn reset_state(&self) {
        reset_signed_target(&self.deadband);
    }
}

fn filter_signed_target(deadband: &Mutex<SignedTargetDeadband>, target: f32) -> f32 {
    match deadband.lock() {
        Ok(mut guard) => guard.filter(target),
        Err(_) => target,
    }
}

fn reset_signed_target(deadband: &Mutex<SignedTargetDeadband>) {
    if let Ok(mut guard) = deadband.lock() {
        guard.reset();
    }
}

/// Default policy that never changes inventory.
#[derive(Debug, Default, Clone, Copy)]
pub struct HoldPolicy;

impl PolicyProvider for HoldPolicy {
    fn act(&self, _obs: &[f32]) -> Action {
        Action::Hold
    }
}

/// Parse a recorded tanh-Gaussian mean-action vector (`a ∈ [-1, 1]`).
///
/// Accepts comma- and/or whitespace-separated floats. Used by the offline
/// `execute policy-demo` path so Gaussian inventory can be quantized without
/// libtorch.
pub fn parse_mean_action_targets(spec: &str) -> Result<Vec<f32>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("empty mean-action vector".into());
    }
    trimmed
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse::<f32>()
                .map_err(|err| format!("invalid mean action {part:?}: {err}"))
        })
        .collect()
}

/// Replay a recorded mean-action tape and quantize onto `{Hold,Buy,Sell}`.
///
/// Each [`PolicyProvider::act`] call consumes the next target. Exhausted tapes
/// hold (`a = 0`). This is the default-build stand-in for a
/// `microstructure/gaussian_mlp` mean-action eval.
#[derive(Debug)]
pub struct RecordedMeanActionPolicy {
    targets: Vec<f32>,
    next: AtomicUsize,
    hold_deadzone: f32,
    deadband: Mutex<SignedTargetDeadband>,
}

impl RecordedMeanActionPolicy {
    pub fn new(targets: impl Into<Vec<f32>>, hold_deadzone: f32) -> Self {
        Self {
            targets: targets.into(),
            next: AtomicUsize::new(0),
            hold_deadzone,
            deadband: Mutex::new(SignedTargetDeadband::new(DEFAULT_TURNOVER_MIN_DELTA)),
        }
    }

    pub fn parse(spec: &str, hold_deadzone: f32) -> Result<Self, String> {
        Ok(Self::new(parse_mean_action_targets(spec)?, hold_deadzone))
    }

    pub fn with_turnover_min_delta(self, min_delta: f32) -> Self {
        Self {
            targets: self.targets,
            next: self.next,
            hold_deadzone: self.hold_deadzone,
            deadband: Mutex::new(SignedTargetDeadband::new(min_delta)),
        }
    }

    pub fn hold_deadzone(&self) -> f32 {
        self.hold_deadzone
    }

    fn next_target(&self) -> f32 {
        let idx = self.next.fetch_add(1, Ordering::Relaxed);
        self.targets.get(idx).copied().unwrap_or(0.0)
    }
}

impl PolicyProvider for RecordedMeanActionPolicy {
    fn act(&self, _obs: &[f32]) -> Action {
        let raw = crate::sim::clamp_inventory_target(self.next_target());
        let filtered = filter_signed_target(&self.deadband, raw);
        Action::quantize_inventory(filtered, self.hold_deadzone)
    }

    fn reset_state(&self) {
        self.next.store(0, Ordering::Relaxed);
        reset_signed_target(&self.deadband);
    }
}

impl<F> PolicyProvider for F
where
    F: Fn(&[f32]) -> Action,
{
    fn act(&self, obs: &[f32]) -> Action {
        self(obs)
    }
}

/// Runtime policy choice for offline execution harnesses.
///
/// Default builds always have the safe hold branch. Torch builds can replace it
/// with a checkpoint-backed actor-critic loaded from `latest.safetensors`. ONNX
/// Runtime builds can load an exported actor model for inference without
/// linking libtorch.
pub enum CheckpointOrHoldPolicy {
    Hold(HoldPolicy),
    QuantizedMean(RecordedMeanActionPolicy),
    SafetensorsGaussian(SafetensorsGaussianPolicy),
    #[cfg(feature = "torch")]
    Checkpoint(CheckpointPolicy),
    #[cfg(feature = "torch")]
    GaussianCheckpoint(GaussianCheckpointPolicy),
    #[cfg(feature = "ort")]
    Onnx(crate::onnx::OnnxPolicy),
    #[cfg(feature = "ort")]
    OnnxGaussian(crate::onnx::OnnxGaussianMeanPolicy),
}

impl CheckpointOrHoldPolicy {
    pub fn hold() -> Self {
        Self::Hold(HoldPolicy)
    }

    pub fn quantized_mean(policy: RecordedMeanActionPolicy) -> Self {
        Self::QuantizedMean(policy)
    }

    pub fn from_mean_actions(targets: impl Into<Vec<f32>>, hold_deadzone: f32) -> Self {
        Self::QuantizedMean(RecordedMeanActionPolicy::new(targets, hold_deadzone))
    }

    pub fn from_mean_actions_csv(spec: &str, hold_deadzone: f32) -> Result<Self, String> {
        RecordedMeanActionPolicy::parse(spec, hold_deadzone).map(Self::QuantizedMean)
    }

    /// Gym-free Temporal CfC / Gaussian MLP from `best`/`latest`/`final`
    /// `.safetensors` (no libtorch).
    pub fn from_safetensors_gaussian_dir(
        dir: impl AsRef<Path>,
        hold_deadzone: f32,
    ) -> Result<Self, String> {
        SafetensorsGaussianPolicy::from_dir(dir, hold_deadzone).map(Self::SafetensorsGaussian)
    }

    #[cfg(feature = "torch")]
    pub fn checkpoint(policy: CheckpointPolicy) -> Self {
        Self::Checkpoint(policy)
    }

    #[cfg(feature = "torch")]
    pub fn gaussian_checkpoint(policy: GaussianCheckpointPolicy) -> Self {
        Self::GaussianCheckpoint(policy)
    }

    #[cfg(feature = "torch")]
    pub fn from_latest_gaussian_checkpoint_dir(
        dir: impl AsRef<Path>,
        hold_deadzone: f32,
    ) -> Result<Self, String> {
        GaussianCheckpointPolicy::from_latest_checkpoint_dir(dir, hold_deadzone)
            .map(Self::GaussianCheckpoint)
    }

    #[cfg(feature = "ort")]
    pub fn onnx(policy: crate::onnx::OnnxPolicy) -> Self {
        Self::Onnx(policy)
    }

    #[cfg(feature = "torch")]
    pub fn from_latest_checkpoint_dir(
        dir: impl AsRef<Path>,
        obs_dim: i64,
        config: crate::ppo::PpoConfig,
    ) -> Result<Self, String> {
        CheckpointPolicy::from_latest_checkpoint_dir(dir, obs_dim, config).map(Self::Checkpoint)
    }

    #[cfg(feature = "ort")]
    pub fn from_onnx_model(
        path: impl AsRef<std::path::Path>,
        obs_dim: i64,
    ) -> Result<Self, crate::onnx::OnnxPolicyError> {
        crate::onnx::OnnxPolicy::from_model(path, obs_dim).map(Self::Onnx)
    }

    #[cfg(feature = "ort")]
    pub fn onnx_gaussian(policy: crate::onnx::OnnxGaussianMeanPolicy) -> Self {
        Self::OnnxGaussian(policy)
    }

    #[cfg(feature = "ort")]
    pub fn from_onnx_gaussian_model(
        path: impl AsRef<std::path::Path>,
        obs_dim: i64,
        hold_deadzone: f32,
    ) -> Result<Self, crate::onnx::OnnxPolicyError> {
        crate::onnx::OnnxGaussianMeanPolicy::from_model(path, obs_dim, hold_deadzone)
            .map(Self::OnnxGaussian)
    }

    /// Override the sticky `|Δa|` turnover floor on Gaussian mean-action paths.
    pub fn with_turnover_min_delta(self, min_delta: f32) -> Self {
        match self {
            Self::QuantizedMean(policy) => {
                Self::QuantizedMean(policy.with_turnover_min_delta(min_delta))
            }
            Self::SafetensorsGaussian(policy) => {
                Self::SafetensorsGaussian(policy.with_turnover_min_delta(min_delta))
            }
            #[cfg(feature = "torch")]
            Self::GaussianCheckpoint(policy) => {
                Self::GaussianCheckpoint(policy.with_turnover_min_delta(min_delta))
            }
            #[cfg(feature = "ort")]
            Self::OnnxGaussian(policy) => {
                Self::OnnxGaussian(policy.with_turnover_min_delta(min_delta))
            }
            other => other,
        }
    }
}

impl Default for CheckpointOrHoldPolicy {
    fn default() -> Self {
        Self::hold()
    }
}

impl PolicyProvider for CheckpointOrHoldPolicy {
    fn act(&self, obs: &[f32]) -> Action {
        match self {
            Self::Hold(policy) => policy.act(obs),
            Self::QuantizedMean(policy) => policy.act(obs),
            Self::SafetensorsGaussian(policy) => policy.act(obs),
            #[cfg(feature = "torch")]
            Self::Checkpoint(policy) => policy.act(obs),
            #[cfg(feature = "torch")]
            Self::GaussianCheckpoint(policy) => policy.act(obs),
            #[cfg(feature = "ort")]
            Self::Onnx(policy) => policy.act(obs),
            #[cfg(feature = "ort")]
            Self::OnnxGaussian(policy) => policy.act(obs),
        }
    }

    fn reset_state(&self) {
        match self {
            Self::Hold(policy) => policy.reset_state(),
            Self::QuantizedMean(policy) => policy.reset_state(),
            Self::SafetensorsGaussian(policy) => policy.reset_state(),
            #[cfg(feature = "torch")]
            Self::Checkpoint(policy) => policy.reset_state(),
            #[cfg(feature = "torch")]
            Self::GaussianCheckpoint(policy) => policy.reset_state(),
            #[cfg(feature = "ort")]
            Self::Onnx(policy) => policy.reset_state(),
            #[cfg(feature = "ort")]
            Self::OnnxGaussian(policy) => policy.reset_state(),
        }
    }
}

/// Policy backed by a saved torch actor-critic checkpoint.
#[cfg(feature = "torch")]
pub struct CheckpointPolicy {
    _vs: tch::nn::VarStore,
    model: crate::ppo::ActorCritic,
    obs_dim: i64,
}

#[cfg(feature = "torch")]
impl CheckpointPolicy {
    /// Load the inference checkpoint from a directory, preferring
    /// `best.safetensors` then `latest.safetensors`.
    pub fn from_latest_checkpoint_dir(
        dir: impl AsRef<Path>,
        obs_dim: i64,
        config: crate::ppo::PpoConfig,
    ) -> Result<Self, String> {
        let dir = dir.as_ref();
        let path = crate::train::resolve_inference_checkpoint(dir)
            .ok_or_else(|| format!("no inference checkpoint found in {}", dir.display()))?;
        Self::from_checkpoint(path, obs_dim, config)
    }

    /// Load a concrete actor-critic checkpoint.
    pub fn from_checkpoint(
        path: impl Into<PathBuf>,
        obs_dim: i64,
        config: crate::ppo::PpoConfig,
    ) -> Result<Self, String> {
        let path = path.into();
        let mut vs = tch::nn::VarStore::new(tch::Device::Cpu);
        let model = crate::ppo::ActorCritic::new(&vs, obs_dim, Action::COUNT, &config);
        crate::train::load_checkpoint(&mut vs, &path)
            .map_err(|err| format!("load checkpoint {}: {err}", path.display()))?;
        Ok(Self {
            _vs: vs,
            model,
            obs_dim,
        })
    }
}

#[cfg(feature = "torch")]
impl PolicyProvider for CheckpointPolicy {
    fn act(&self, obs: &[f32]) -> Action {
        let mut padded = vec![0.0_f32; self.obs_dim.max(0) as usize];
        for (dst, src) in padded.iter_mut().zip(obs.iter().copied()) {
            *dst = src;
        }
        let input = tch::Tensor::from_slice(&padded).view([1, self.obs_dim]);
        let _guard = tch::no_grad_guard();
        let (logits, _) = self.model.forward(&input);
        Action::from_index(logits.argmax(-1, false).int64_value(&[0]))
    }
}

/// Tanh-Gaussian ladder checkpoint (`microstructure/gaussian_mlp` or
/// `gaussian_liquid`). Mean action `tanh(μ)` is quantized via WP-035.
#[cfg(feature = "torch")]
pub struct GaussianCheckpointPolicy {
    _vs: tch::nn::VarStore,
    model: crate::train::GaussianPolicy,
    state: Mutex<(
        Option<crate::ppo::TemporalLiquidState>,
        Option<std::time::Instant>,
    )>,
    deadband: Mutex<SignedTargetDeadband>,
    obs_dim: i64,
    hold_deadzone: f32,
}

#[cfg(feature = "torch")]
impl GaussianCheckpointPolicy {
    /// Load the inference checkpoint from a Gaussian ladder directory.
    ///
    /// Prefers `best.safetensors` then `latest.safetensors`. Refuses
    /// `_retired_unit_lot_microstructure`. Architecture is inferred
    /// from the path (`gaussian_liquid` vs default `gaussian_mlp`).
    pub fn from_latest_checkpoint_dir(
        dir: impl AsRef<Path>,
        hold_deadzone: f32,
    ) -> Result<Self, String> {
        let dir = dir.as_ref();
        if crate::train::is_retired_unit_lot_dir(dir) {
            return Err(format!(
                "refusing retired unit-lot checkpoint {}",
                dir.display()
            ));
        }
        let path = crate::train::resolve_inference_checkpoint(dir)
            .ok_or_else(|| format!("no inference checkpoint found in {}", dir.display()))?;
        Self::from_checkpoint(path, gaussian_architecture_from_path(dir), hold_deadzone)
    }

    pub fn from_checkpoint(
        path: impl Into<PathBuf>,
        architecture: crate::train::GaussianArchitecture,
        hold_deadzone: f32,
    ) -> Result<Self, String> {
        let path = path.into();
        if crate::train::is_retired_unit_lot_dir(&path) {
            return Err(format!(
                "refusing retired unit-lot checkpoint {}",
                path.display()
            ));
        }
        let sim = crate::sim::MicrostructureConfig::default();
        let obs_dim = sim.ladder_obs_dim();
        let mut vs = tch::nn::VarStore::new(tch::Device::Cpu);
        let config = crate::train::gaussian_wolf_config_for(architecture).ppo;
        let model = match architecture {
            crate::train::GaussianArchitecture::Mlp => crate::train::GaussianPolicy::Mlp(
                crate::ppo::GaussianActorCritic::new(&vs, obs_dim, &config),
            ),
            crate::train::GaussianArchitecture::LiquidRungs => {
                crate::train::GaussianPolicy::LiquidRungs(crate::ppo::RungLiquidGaussian::new(
                    &vs,
                    obs_dim,
                    sim.rung_count as i64,
                    &config,
                ))
            }
        };
        crate::train::load_checkpoint(&mut vs, &path)
            .map_err(|err| format!("load gaussian checkpoint {}: {err}", path.display()))?;
        let initial_state = model.init_state(1);
        Ok(Self {
            _vs: vs,
            model,
            state: Mutex::new((initial_state, None)),
            deadband: Mutex::new(SignedTargetDeadband::new(DEFAULT_TURNOVER_MIN_DELTA)),
            obs_dim,
            hold_deadzone,
        })
    }

    pub fn with_turnover_min_delta(self, min_delta: f32) -> Self {
        Self {
            _vs: self._vs,
            model: self.model,
            state: self.state,
            deadband: Mutex::new(SignedTargetDeadband::new(min_delta)),
            obs_dim: self.obs_dim,
            hold_deadzone: self.hold_deadzone,
        }
    }

    /// Reset recurrent temporal-liquid hidden state, wall-clock Instant, and
    /// the turnover deadband (session start / websocket reconnect).
    pub fn reset_state(&self) {
        if let Ok(mut guard) = self.state.lock() {
            *guard = (self.model.init_state(1), None);
        }
        reset_signed_target(&self.deadband);
    }
}

#[cfg(feature = "torch")]
fn gaussian_architecture_from_path(path: &Path) -> crate::train::GaussianArchitecture {
    let text = path.to_string_lossy();
    if text.contains(crate::train::GAUSSIAN_LIQUID_ARCH) {
        crate::train::GaussianArchitecture::LiquidRungs
    } else {
        crate::train::GaussianArchitecture::Mlp
    }
}

#[cfg(feature = "torch")]
impl PolicyProvider for GaussianCheckpointPolicy {
    fn act(&self, obs: &[f32]) -> Action {
        let mut padded = vec![0.0_f32; self.obs_dim.max(0) as usize];
        for (dst, src) in padded.iter_mut().zip(obs.iter().copied()) {
            *dst = src;
        }
        let input = tch::Tensor::from_slice(&padded).view([1, self.obs_dim]);
        let _guard = tch::no_grad_guard();
        let target = if let Ok(mut guard) = self.state.lock() {
            let now = std::time::Instant::now();
            let dt_secs = match guard.1 {
                Some(prev) => now
                    .duration_since(prev)
                    .as_secs_f32()
                    .clamp(crate::sim::MIN_TICK_DT_SECS, crate::sim::MAX_TICK_DT_SECS),
                None => 1.0,
            };
            let (a, next) = self
                .model
                .mean_action_step_with_dt(&input, guard.0.as_ref(), dt_secs);
            guard.0 = next;
            guard.1 = Some(now);
            a.double_value(&[]) as f32
        } else {
            self.model.mean_action(&input).double_value(&[]) as f32
        };
        let target = crate::sim::clamp_inventory_target(target);
        let target = filter_signed_target(&self.deadband, target);
        Action::quantize_inventory(target, self.hold_deadzone)
    }

    fn reset_state(&self) {
        GaussianCheckpointPolicy::reset_state(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_policy_returns_hold() {
        assert_eq!(HoldPolicy.act(&[1.0, 2.0]), Action::Hold);
    }

    #[test]
    fn checkpoint_or_hold_defaults_to_hold() {
        let policy = CheckpointOrHoldPolicy::default();
        assert_eq!(policy.act(&[1.0, 2.0]), Action::Hold);
    }

    #[test]
    fn quantize_inventory_policy_maps_targets() {
        let policy = QuantizeInventoryPolicy::new(|obs: &[f32]| obs[0], 0.25);
        assert_eq!(policy.act(&[0.1]), Action::Hold);
        assert_eq!(policy.act(&[0.4]), Action::Buy);
        assert_eq!(policy.act(&[-0.4]), Action::Sell);
    }

    #[test]
    fn dispatch_symbol_policy_pins_decide_and_keeps_side() {
        let inner = QuantizeInventoryPolicy::new(|obs: &[f32]| obs[0], 0.25);
        let policy = DispatchSymbolPolicy::new(&inner, "ETHUSDT");
        let decision = policy.decide(&[0.4]);
        assert_eq!(decision.action, Action::Buy);
        assert_eq!(decision.symbol.as_deref(), Some("ETHUSDT"));
        assert_eq!(policy.act(&[-0.4]), Action::Sell);
    }

    #[test]
    fn recorded_mean_actions_quantize_in_order() {
        let policy =
            RecordedMeanActionPolicy::parse("0.8,-0.8,0.05", DEFAULT_INVENTORY_DEADZONE).unwrap();
        assert_eq!(policy.act(&[0.0]), Action::Buy);
        assert_eq!(policy.act(&[0.0]), Action::Sell);
        assert_eq!(policy.act(&[0.0]), Action::Hold);
        assert_eq!(policy.act(&[0.0]), Action::Hold);
    }

    #[test]
    fn parse_mean_action_targets_rejects_empty() {
        assert!(parse_mean_action_targets("  ").is_err());
        assert!(parse_mean_action_targets("0.8,nope").is_err());
    }

    #[test]
    fn checkpoint_or_hold_from_mean_actions_csv() {
        let policy =
            CheckpointOrHoldPolicy::from_mean_actions_csv("0.9", DEFAULT_INVENTORY_DEADZONE)
                .unwrap();
        assert_eq!(policy.act(&[]), Action::Buy);
    }

    #[test]
    fn decode_gaussian_mean_accepts_scalar_and_row() {
        assert_eq!(decode_gaussian_mean_output(&[0.8]).unwrap(), 0.8);
        assert_eq!(decode_gaussian_mean_output(&[0.8, 0.0]).unwrap(), 0.8);
        assert_eq!(decode_gaussian_mean_output(&[1.5]).unwrap(), 1.0);
        assert_eq!(decode_gaussian_mean_output(&[-2.0]).unwrap(), -1.0);
    }

    #[test]
    fn decode_gaussian_mean_rejects_empty_logits_and_nan() {
        assert_eq!(
            decode_gaussian_mean_output(&[]).unwrap_err(),
            GaussianMeanDecodeError::Empty
        );
        assert_eq!(
            decode_gaussian_mean_output(&[0.1, 0.2, 0.3]).unwrap_err(),
            GaussianMeanDecodeError::UnexpectedLen(3)
        );
        assert_eq!(
            decode_gaussian_mean_output(&[f32::NAN]).unwrap_err(),
            GaussianMeanDecodeError::NonFinite
        );
    }

    #[test]
    fn decode_gaussian_mean_quantizes_through_wp035() {
        let buy = Action::quantize_inventory(
            decode_gaussian_mean_output(&[0.8]).unwrap(),
            DEFAULT_INVENTORY_DEADZONE,
        );
        let hold = Action::quantize_inventory(
            decode_gaussian_mean_output(&[0.05]).unwrap(),
            DEFAULT_INVENTORY_DEADZONE,
        );
        let sell = Action::quantize_inventory(
            decode_gaussian_mean_output(&[-0.8]).unwrap(),
            DEFAULT_INVENTORY_DEADZONE,
        );
        assert_eq!(buy, Action::Buy);
        assert_eq!(hold, Action::Hold);
        assert_eq!(sell, Action::Sell);
    }

    #[test]
    fn closure_policy_can_return_actions() {
        let policy = |obs: &[f32]| {
            if obs.first().copied().unwrap_or_default() > 0.0 {
                Action::Buy
            } else {
                Action::Sell
            }
        };
        assert_eq!(policy.act(&[1.0]), Action::Buy);
        assert_eq!(policy.act(&[-1.0]), Action::Sell);
    }

    #[cfg(feature = "torch")]
    #[test]
    fn checkpoint_policy_loads_latest_and_acts() {
        use crate::ppo::{ActorCritic, PpoConfig};
        use crate::train::{save_checkpoint, LATEST_CHECKPOINT};
        use tch::{nn, Device};

        let obs_dim = 7_i64;
        let config = PpoConfig::default();
        let vs = nn::VarStore::new(Device::Cpu);
        let _model = ActorCritic::new(&vs, obs_dim, Action::COUNT, &config);

        let dir = std::env::temp_dir().join(format!(
            "trolly_gym_checkpoint_policy_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        save_checkpoint(&vs, dir.join(LATEST_CHECKPOINT)).unwrap();

        let policy = CheckpointPolicy::from_latest_checkpoint_dir(&dir, obs_dim, config).unwrap();
        let action = policy.act(&vec![0.0; obs_dim as usize]);
        assert!(matches!(action, Action::Hold | Action::Buy | Action::Sell));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "torch")]
    #[test]
    fn from_latest_checkpoint_dir_prefers_best_when_both_exist() {
        use crate::ppo::{ActorCritic, PpoConfig};
        use crate::train::{
            resolve_inference_checkpoint, save_checkpoint, BEST_CHECKPOINT, LATEST_CHECKPOINT,
        };
        use tch::{nn, Device};

        let obs_dim = 7_i64;
        let config = PpoConfig::default();
        let vs = nn::VarStore::new(Device::Cpu);
        let _model = ActorCritic::new(&vs, obs_dim, Action::COUNT, &config);

        let dir = std::env::temp_dir().join(format!(
            "trolly_gym_checkpoint_prefers_best_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        save_checkpoint(&vs, dir.join(BEST_CHECKPOINT)).unwrap();
        // Empty latest would fail to load; success means the resolver picked best.
        std::fs::File::create(dir.join(LATEST_CHECKPOINT)).unwrap();
        assert_eq!(
            resolve_inference_checkpoint(&dir),
            Some(dir.join(BEST_CHECKPOINT))
        );

        let policy = CheckpointPolicy::from_latest_checkpoint_dir(&dir, obs_dim, config).unwrap();
        let action = policy.act(&vec![0.0; obs_dim as usize]);
        assert!(matches!(action, Action::Hold | Action::Buy | Action::Sell));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "torch")]
    #[test]
    fn gaussian_checkpoint_policy_loads_mlp_and_quantizes() {
        use crate::ppo::GaussianActorCritic;
        use crate::train::{save_checkpoint, LATEST_CHECKPOINT};
        use tch::{nn, Device};

        let sim = crate::sim::MicrostructureConfig::default();
        let obs_dim = sim.ladder_obs_dim();
        let vs = nn::VarStore::new(Device::Cpu);
        let _model = GaussianActorCritic::new(
            &vs,
            obs_dim,
            &crate::train::gaussian_microstructure_wolf_config().ppo,
        );

        let dir = std::env::temp_dir().join(format!(
            "trolly_gym_gaussian_mlp_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        save_checkpoint(&vs, dir.join(LATEST_CHECKPOINT)).unwrap();

        let policy =
            GaussianCheckpointPolicy::from_latest_checkpoint_dir(&dir, DEFAULT_INVENTORY_DEADZONE)
                .unwrap();
        let action = policy.act(&vec![0.0; 7]);
        assert!(matches!(action, Action::Hold | Action::Buy | Action::Sell));

        let retired = dir.join(crate::train::RETIRED_UNIT_LOT_MICROSTRUCTURE);
        assert!(GaussianCheckpointPolicy::from_latest_checkpoint_dir(
            &retired,
            DEFAULT_INVENTORY_DEADZONE
        )
        .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deadbanded_mean_policy_suppresses_small_delta_and_passes_sign_flip() {
        let policy = DeadbandedMeanPolicy::new(|obs: &[f32]| obs[0], 0.25, 0.10);
        assert_eq!(policy.act(&[0.80]), Action::Buy);
        assert_eq!(policy.act(&[0.82]), Action::Buy);
        assert_eq!(policy.act(&[-0.80]), Action::Sell);
    }

    #[test]
    fn deadbanded_mean_policy_small_delta_keeps_last_quantized_side() {
        let policy = DeadbandedMeanPolicy::new(|obs: &[f32]| obs[0], 0.25, 0.15);
        assert_eq!(policy.act(&[0.30]), Action::Buy);
        // 0.20 would quantize to Hold without the guard (|Δa|=0.10 < 0.15).
        assert_eq!(policy.act(&[0.20]), Action::Buy);
    }

    #[test]
    fn deadbanded_mean_policy_reset_state_accepts_small_post_reset_move() {
        let policy = DeadbandedMeanPolicy::new(|obs: &[f32]| obs[0], 0.25, 0.15);
        assert_eq!(policy.act(&[0.30]), Action::Buy);
        assert_eq!(policy.act(&[0.20]), Action::Buy);
        policy.reset_state();
        assert_eq!(policy.act(&[0.20]), Action::Hold);
    }

    #[test]
    fn recorded_mean_turnover_guard_suppresses_small_delta() {
        let policy = RecordedMeanActionPolicy::parse("0.80,0.82,-0.80", DEFAULT_INVENTORY_DEADZONE)
            .unwrap()
            .with_turnover_min_delta(0.10);
        assert_eq!(policy.act(&[]), Action::Buy);
        assert_eq!(policy.act(&[]), Action::Buy);
        assert_eq!(policy.act(&[]), Action::Sell);
    }

    #[test]
    fn recorded_mean_reset_state_clears_index_and_deadband() {
        let policy = RecordedMeanActionPolicy::parse("0.30,0.20", DEFAULT_INVENTORY_DEADZONE)
            .unwrap()
            .with_turnover_min_delta(0.15);
        assert_eq!(policy.act(&[]), Action::Buy);
        assert_eq!(policy.act(&[]), Action::Buy);
        policy.reset_state();
        assert_eq!(policy.act(&[]), Action::Buy);
        let replay = RecordedMeanActionPolicy::parse("0.20", DEFAULT_INVENTORY_DEADZONE)
            .unwrap()
            .with_turnover_min_delta(0.15);
        replay.reset_state();
        assert_eq!(replay.act(&[]), Action::Hold);
    }

    #[test]
    fn checkpoint_or_hold_forwards_reset_state_to_recorded_mean() {
        let policy =
            CheckpointOrHoldPolicy::from_mean_actions_csv("0.30,0.20", DEFAULT_INVENTORY_DEADZONE)
                .unwrap()
                .with_turnover_min_delta(0.15);
        assert_eq!(policy.act(&[]), Action::Buy);
        assert_eq!(policy.act(&[]), Action::Buy);
        policy.reset_state();
        assert_eq!(policy.act(&[]), Action::Buy);
    }

    #[test]
    fn default_turnover_min_delta_blocks_005_and_passes_shock() {
        let mut guard = SignedTargetDeadband::new(DEFAULT_TURNOVER_MIN_DELTA);
        assert_eq!(guard.filter(0.0), 0.0);
        assert_eq!(guard.filter(0.05), 0.0);
        guard.reset();
        assert_eq!(guard.filter(0.0), 0.0);
        assert_eq!(guard.filter(0.80), 0.80);
        assert_eq!(guard.filter(-0.80), -0.80);
    }

    #[cfg(feature = "torch")]
    #[test]
    fn gaussian_liquid_checkpoint_carries_state_and_reset_clears_instant() {
        use crate::ppo::RungLiquidGaussian;
        use crate::train::{save_checkpoint, GaussianArchitecture, LATEST_CHECKPOINT};
        use tch::{nn, Device};

        let sim = crate::sim::MicrostructureConfig::default();
        let obs_dim = sim.ladder_obs_dim();
        let vs = nn::VarStore::new(Device::Cpu);
        let _model = RungLiquidGaussian::new(
            &vs,
            obs_dim,
            sim.rung_count as i64,
            &crate::train::gaussian_wolf_config_for(GaussianArchitecture::LiquidRungs).ppo,
        );

        let dir = std::env::temp_dir().join(format!(
            "trolly_gym_gaussian_liquid_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        save_checkpoint(&vs, dir.join(LATEST_CHECKPOINT)).unwrap();

        let policy =
            GaussianCheckpointPolicy::from_latest_checkpoint_dir(&dir, DEFAULT_INVENTORY_DEADZONE)
                .unwrap();
        {
            let guard = policy.state.lock().unwrap();
            assert!(guard.0.is_some(), "liquid init_state should occupy hidden");
            assert!(guard.1.is_none(), "wall-clock Instant starts empty");
        }
        let obs = vec![0.0; obs_dim as usize];
        let _ = policy.act(&obs);
        {
            let guard = policy.state.lock().unwrap();
            assert!(guard.0.is_some(), "hidden state carries after first act");
            assert!(guard.1.is_some(), "Instant set after first act");
        }
        let _ = policy.act(&obs);
        {
            let guard = policy.state.lock().unwrap();
            assert!(guard.0.is_some());
            assert!(guard.1.is_some());
        }
        policy.reset_state();
        {
            let guard = policy.state.lock().unwrap();
            assert!(
                guard.0.is_some(),
                "reset_state restores liquid init_state (Some)"
            );
            assert!(guard.1.is_none(), "reset_state clears wall-clock Instant");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
