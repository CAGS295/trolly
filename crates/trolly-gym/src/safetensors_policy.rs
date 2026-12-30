//! Gym-free Temporal CfC / Gaussian MLP inference from tch `VarStore::save`
//! `.safetensors` checkpoints (no libtorch / ORT).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use safetensors::tensor::{Dtype, SafeTensors, TensorView};
use trolly_strategy::SignedTargetDeadband;

use crate::action::Action;
use crate::onnx::path_is_retired_unit_lot;
use crate::policy::{PolicyProvider, DEFAULT_TURNOVER_MIN_DELTA};
use crate::sim::{clamp_inventory_target, MAX_TICK_DT_SECS, MIN_TICK_DT_SECS};

/// Preferred inference checkpoint (evolve-selected).
pub const BEST_SAFETENSORS: &str = "best.safetensors";
/// Last training step weights.
pub const LATEST_SAFETENSORS: &str = "latest.safetensors";
/// Copy of latest at the end of a timed run.
pub const FINAL_SAFETENSORS: &str = "final.safetensors";

/// Path fragment that selects Temporal CfC actor weights (`cfc_actor` / `cfc_mu`).
pub const GAUSSIAN_LIQUID_ARCH: &str = "gaussian_liquid";

const MIN_TAU: f32 = 0.15;
const RETIRED_UNIT_LOT_MICROSTRUCTURE: &str = "_retired_unit_lot_microstructure";

/// Prefer `best.safetensors`, then `latest.safetensors`, then `final.safetensors`.
pub fn resolve_inference_safetensors(dir: impl AsRef<Path>) -> Option<PathBuf> {
    let dir = dir.as_ref();
    for name in [BEST_SAFETENSORS, LATEST_SAFETENSORS, FINAL_SAFETENSORS] {
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// `true` when any path component (or the display string) names the retired
/// unit-lot fossil tree.
pub fn path_refuses_retired_unit_lot(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    path.to_string_lossy()
        .contains(RETIRED_UNIT_LOT_MICROSTRUCTURE)
        || path_is_retired_unit_lot(path)
}

/// Infer Temporal CfC vs MLP from a checkpoint path.
pub fn gaussian_liquid_from_path(path: impl AsRef<Path>) -> bool {
    path.as_ref()
        .to_string_lossy()
        .contains(GAUSSIAN_LIQUID_ARCH)
}

/// Dense `y = x @ W.T + b` with `W` stored `[out, in]` (tch / PyTorch Linear).
#[derive(Debug, Clone)]
struct LinearLayer {
    weight: Vec<f32>,
    bias: Vec<f32>,
    out: usize,
    in_dim: usize,
}

impl LinearLayer {
    fn forward(&self, x: &[f32]) -> Vec<f32> {
        let mut padded = vec![0.0_f32; self.in_dim];
        for (dst, src) in padded.iter_mut().zip(x.iter().copied()) {
            *dst = src;
        }
        let mut y = vec![0.0_f32; self.out];
        for o in 0..self.out {
            let mut acc = self.bias[o];
            let row = &self.weight[o * self.in_dim..(o + 1) * self.in_dim];
            for i in 0..self.in_dim {
                acc += padded[i] * row[i];
            }
            y[o] = acc;
        }
        y
    }
}

#[derive(Debug, Clone)]
struct LiquidActor {
    input_proj: LinearLayer,
    in_drive_tau: LinearLayer,
    rec_drive_tau: LinearLayer,
    tau_bias: Vec<f32>,
    readout: Vec<LinearLayer>,
    mu: LinearLayer,
    hidden: usize,
    obs_dim: usize,
}

impl LiquidActor {
    fn step(&self, obs: &[f32], h: &[f32], dt_secs: f32) -> (f32, Vec<f32>) {
        let x_proj = tanh_vec(&self.input_proj.forward(obs));
        let in_both = self.in_drive_tau.forward(&x_proj);
        let rec_both = self.rec_drive_tau.forward(h);
        let (drive_in, tau_in) = split_halves(&in_both);
        let (drive_rec, tau_rec) = split_halves(&rec_both);
        let mut candidate = vec![0.0_f32; self.hidden];
        let mut tau = vec![0.0_f32; self.hidden];
        for i in 0..self.hidden {
            candidate[i] = (drive_in[i] + drive_rec[i]).tanh();
            tau[i] = softplus(tau_in[i] + tau_rec[i] + self.tau_bias[i]) + MIN_TAU;
        }
        let dt = dt_secs.clamp(MIN_TICK_DT_SECS, MAX_TICK_DT_SECS);
        let mut next_h = vec![0.0_f32; self.hidden];
        for i in 0..self.hidden {
            let decay = (-dt / tau[i]).exp();
            next_h[i] = decay * h[i] + (1.0 - decay) * candidate[i];
        }
        let mut feat = next_h.clone();
        for layer in &self.readout {
            feat = tanh_vec(&layer.forward(&feat));
        }
        let mu = self.mu.forward(&feat);
        (mu.first().copied().unwrap_or(0.0), next_h)
    }
}

#[derive(Debug, Clone)]
struct MlpActor {
    shared: Vec<LinearLayer>,
    mu: LinearLayer,
    obs_dim: usize,
}

impl MlpActor {
    fn mean_mu(&self, obs: &[f32]) -> f32 {
        let mut feat = obs.to_vec();
        if feat.len() != self.obs_dim {
            let mut padded = vec![0.0_f32; self.obs_dim];
            for (dst, src) in padded.iter_mut().zip(feat.iter().copied()) {
                *dst = src;
            }
            feat = padded;
        }
        for layer in &self.shared {
            feat = tanh_vec(&layer.forward(&feat));
        }
        self.mu.forward(&feat).first().copied().unwrap_or(0.0)
    }
}

#[derive(Debug, Clone)]
enum ActorNet {
    Liquid(LiquidActor),
    Mlp(MlpActor),
}

impl ActorNet {
    fn obs_dim(&self) -> usize {
        match self {
            Self::Liquid(net) => net.obs_dim,
            Self::Mlp(net) => net.obs_dim,
        }
    }

    fn hidden_len(&self) -> usize {
        match self {
            Self::Liquid(net) => net.hidden,
            Self::Mlp(_) => 0,
        }
    }
}

struct InferenceState {
    actor_h: Vec<f32>,
    last_instant: Option<Instant>,
}

/// Torch-free tanh-Gaussian policy loaded from a tch `.safetensors` file.
pub struct SafetensorsGaussianPolicy {
    net: ActorNet,
    state: Mutex<InferenceState>,
    deadband: Mutex<SignedTargetDeadband>,
    hold_deadzone: f32,
}

impl SafetensorsGaussianPolicy {
    /// Load `best` / `latest` / `final` from `dir`. Architecture is inferred
    /// from the path (`gaussian_liquid` → Temporal CfC, else MLP).
    pub fn from_dir(dir: impl AsRef<Path>, hold_deadzone: f32) -> Result<Self, String> {
        let dir = dir.as_ref();
        refuse_retired(dir)?;
        let path = resolve_inference_safetensors(dir)
            .ok_or_else(|| format!("no inference safetensors found in {}", dir.display()))?;
        Self::from_path(path, hold_deadzone)
    }

    /// Load a concrete `.safetensors` checkpoint.
    pub fn from_path(path: impl AsRef<Path>, hold_deadzone: f32) -> Result<Self, String> {
        let path = path.as_ref();
        refuse_retired(path)?;
        let liquid = gaussian_liquid_from_path(path);
        let bytes = std::fs::read(path).map_err(|err| format!("read {}: {err}", path.display()))?;
        let tensors = SafeTensors::deserialize(&bytes)
            .map_err(|err| format!("parse {}: {err}", path.display()))?;
        let net = if liquid {
            ActorNet::Liquid(load_liquid_actor(&tensors)?)
        } else {
            ActorNet::Mlp(load_mlp_actor(&tensors)?)
        };
        let hidden = net.hidden_len();
        Ok(Self {
            net,
            state: Mutex::new(InferenceState {
                actor_h: vec![0.0; hidden],
                last_instant: None,
            }),
            deadband: Mutex::new(SignedTargetDeadband::new(DEFAULT_TURNOVER_MIN_DELTA)),
            hold_deadzone,
        })
    }

    pub fn with_turnover_min_delta(self, min_delta: f32) -> Self {
        Self {
            net: self.net,
            state: self.state,
            deadband: Mutex::new(SignedTargetDeadband::new(min_delta)),
            hold_deadzone: self.hold_deadzone,
        }
    }

    /// Zero recurrent hidden state, wall-clock Instant, and the turnover guard.
    pub fn reset_state(&self) {
        if let Ok(mut guard) = self.state.lock() {
            for h in &mut guard.actor_h {
                *h = 0.0;
            }
            guard.last_instant = None;
        }
        if let Ok(mut guard) = self.deadband.lock() {
            guard.reset();
        }
    }

    /// Deadbanded continuous target inventory `a_t ∈ [-1, 1]` without
    /// [`Action::quantize_inventory`].
    ///
    /// Used by `InventoryDeltaSizer`, which needs the continuous action rather
    /// than a discrete Buy/Sell/Hold.
    pub fn target_inventory(&self, obs: &[f32]) -> f32 {
        let mut padded = vec![0.0_f32; self.net.obs_dim()];
        for (dst, src) in padded.iter_mut().zip(obs.iter().copied()) {
            *dst = src;
        }
        let raw = clamp_inventory_target(self.mean_action(&padded));
        let raw = if raw.is_finite() { raw } else { 0.0 };
        match self.deadband.lock() {
            Ok(mut guard) => guard.filter(raw),
            Err(_) => raw,
        }
    }

    fn mean_action(&self, obs: &[f32]) -> f32 {
        match &self.net {
            ActorNet::Mlp(net) => {
                let mu = net.mean_mu(obs);
                if let Ok(mut guard) = self.state.lock() {
                    guard.last_instant = Some(Instant::now());
                }
                mu.tanh()
            }
            ActorNet::Liquid(net) => {
                if let Ok(mut guard) = self.state.lock() {
                    let now = Instant::now();
                    let dt_secs = match guard.last_instant {
                        Some(prev) => now
                            .duration_since(prev)
                            .as_secs_f32()
                            .clamp(MIN_TICK_DT_SECS, MAX_TICK_DT_SECS),
                        None => 1.0,
                    };
                    let (mu, next_h) = net.step(obs, &guard.actor_h, dt_secs);
                    guard.actor_h = next_h;
                    guard.last_instant = Some(now);
                    mu.tanh()
                } else {
                    let zeros = vec![0.0; net.hidden];
                    net.step(obs, &zeros, 1.0).0.tanh()
                }
            }
        }
    }
}

impl PolicyProvider for SafetensorsGaussianPolicy {
    fn act(&self, obs: &[f32]) -> Action {
        Action::quantize_inventory(self.target_inventory(obs), self.hold_deadzone)
    }

    fn reset_state(&self) {
        SafetensorsGaussianPolicy::reset_state(self);
    }
}

fn refuse_retired(path: &Path) -> Result<(), String> {
    if path_refuses_retired_unit_lot(path) {
        return Err(format!(
            "refusing retired unit-lot checkpoint {}",
            path.display()
        ));
    }
    Ok(())
}

fn load_liquid_actor(st: &SafeTensors<'_>) -> Result<LiquidActor, String> {
    let input_proj = load_linear(st, "cfc_actor.input_proj")?;
    let hidden = input_proj.out;
    let obs_dim = input_proj.in_dim;
    let in_drive_tau = load_linear(st, "cfc_actor.in_drive_tau")?;
    let rec_drive_tau = load_linear(st, "cfc_actor.rec_drive_tau")?;
    if in_drive_tau.out != hidden * 2 || in_drive_tau.in_dim != hidden {
        return Err(format!(
            "cfc_actor.in_drive_tau shape [{}, {}] expected [{}, {}]",
            in_drive_tau.out,
            in_drive_tau.in_dim,
            hidden * 2,
            hidden
        ));
    }
    if rec_drive_tau.out != hidden * 2 || rec_drive_tau.in_dim != hidden {
        return Err(format!(
            "cfc_actor.rec_drive_tau shape [{}, {}] expected [{}, {}]",
            rec_drive_tau.out,
            rec_drive_tau.in_dim,
            hidden * 2,
            hidden
        ));
    }
    let tau_bias = load_vector(st, "cfc_actor.tau_bias")?;
    if tau_bias.len() != hidden {
        return Err(format!(
            "cfc_actor.tau_bias len {} expected {}",
            tau_bias.len(),
            hidden
        ));
    }
    let mut readout = Vec::new();
    let mut i = 0usize;
    while tensor_exists(st, &format!("cfc_actor.readout_{i}.weight")) {
        readout.push(load_linear(st, &format!("cfc_actor.readout_{i}"))?);
        i += 1;
    }
    let mu = load_linear(st, "cfc_mu")?;
    Ok(LiquidActor {
        input_proj,
        in_drive_tau,
        rec_drive_tau,
        tau_bias,
        readout,
        mu,
        hidden,
        obs_dim,
    })
}

fn load_mlp_actor(st: &SafeTensors<'_>) -> Result<MlpActor, String> {
    let mut shared = Vec::new();
    let mut i = 0usize;
    while tensor_exists(st, &format!("gauss_shared_{i}.weight")) {
        shared.push(load_linear(st, &format!("gauss_shared_{i}"))?);
        i += 1;
    }
    if shared.is_empty() {
        return Err("missing gauss_shared_0.weight".into());
    }
    let obs_dim = shared[0].in_dim;
    let mu = load_linear(st, "gauss_mu")?;
    Ok(MlpActor {
        shared,
        mu,
        obs_dim,
    })
}

fn load_linear(st: &SafeTensors<'_>, prefix: &str) -> Result<LinearLayer, String> {
    let weight_name = format!("{prefix}.weight");
    let (weight, wshape) = load_f32_named(st, &weight_name)?;
    if wshape.len() != 2 {
        return Err(format!("{weight_name} expected rank-2, got {wshape:?}"));
    }
    let out = wshape[0];
    let in_dim = wshape[1];
    if weight.len() != out * in_dim {
        return Err(format!(
            "{weight_name} has {} values for shape [{out}, {in_dim}]",
            weight.len()
        ));
    }
    let bias_name = format!("{prefix}.bias");
    let bias = match load_f32_named(st, &bias_name) {
        Ok((bias, bshape)) => {
            let expected: usize = bshape.iter().product();
            if bias.len() != out || expected != out {
                return Err(format!(
                    "{bias_name} len {} expected {out} (shape {bshape:?})",
                    bias.len()
                ));
            }
            bias
        }
        Err(_) => vec![0.0; out],
    };
    Ok(LinearLayer {
        weight,
        bias,
        out,
        in_dim,
    })
}

fn load_vector(st: &SafeTensors<'_>, name: &str) -> Result<Vec<f32>, String> {
    let (data, shape) = load_f32_named(st, name)?;
    let expected: usize = shape.iter().product();
    if data.len() != expected {
        return Err(format!(
            "{name} has {} values for shape {shape:?}",
            data.len()
        ));
    }
    Ok(data)
}

fn tensor_exists(st: &SafeTensors<'_>, name: &str) -> bool {
    resolve_tensor_name(st, name).is_some()
}

fn resolve_tensor_name(st: &SafeTensors<'_>, wanted: &str) -> Option<String> {
    if st.tensor(wanted).is_ok() {
        return Some(wanted.to_string());
    }
    let slash = wanted.replace('.', "/");
    if slash != wanted && st.tensor(&slash).is_ok() {
        return Some(slash);
    }
    for name in st.names() {
        if name == wanted
            || name.ends_with(&format!(".{wanted}"))
            || name.ends_with(&format!("/{wanted}"))
            || name.replace('/', ".") == wanted
        {
            return Some(name.to_string());
        }
    }
    None
}

fn load_f32_named(st: &SafeTensors<'_>, name: &str) -> Result<(Vec<f32>, Vec<usize>), String> {
    let resolved = resolve_tensor_name(st, name).ok_or_else(|| format!("missing tensor {name}"))?;
    let view = st
        .tensor(&resolved)
        .map_err(|err| format!("tensor {resolved}: {err}"))?;
    let shape = view.shape().to_vec();
    let data = tensor_to_f32(&view, &resolved)?;
    Ok((data, shape))
}

fn tensor_to_f32(view: &TensorView<'_>, name: &str) -> Result<Vec<f32>, String> {
    let bytes = view.data();
    match view.dtype() {
        Dtype::F32 => {
            if bytes.len() % 4 != 0 {
                return Err(format!(
                    "{name} F32 payload length {} not divisible by 4",
                    bytes.len()
                ));
            }
            Ok(bytes
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes(c.try_into().expect("chunk 4")))
                .collect())
        }
        Dtype::F64 => {
            if bytes.len() % 8 != 0 {
                return Err(format!(
                    "{name} F64 payload length {} not divisible by 8",
                    bytes.len()
                ));
            }
            Ok(bytes
                .chunks_exact(8)
                .map(|c| f64::from_le_bytes(c.try_into().expect("chunk 8")) as f32)
                .collect())
        }
        other => Err(format!("{name} dtype {other:?} is not F32/F64")),
    }
}

fn split_halves(v: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let mid = v.len() / 2;
    (v[..mid].to_vec(), v[mid..].to_vec())
}

fn tanh_vec(x: &[f32]) -> Vec<f32> {
    x.iter().map(|v| v.tanh()).collect()
}

/// Stable `ln(1 + exp(x))` for large `|x|`.
fn softplus(x: f32) -> f32 {
    let ax = x.abs();
    x.max(0.0) + (-ax).exp().ln_1p()
}

/// Write a tiny zero-weight Gaussian checkpoint whose μ bias sets the mean.
///
/// Used by gym-free tests so weekday-shaped (`hidden`, `obs_dim`) files stay
/// small. `liquid` writes Temporal CfC names; otherwise MLP `gauss_shared_*`.
pub fn write_zero_weight_gaussian_safetensors(
    path: impl AsRef<Path>,
    liquid: bool,
    hidden: usize,
    obs_dim: usize,
    mu_bias: f32,
) -> Result<(), String> {
    let path = path.as_ref();
    if hidden == 0 || obs_dim == 0 {
        return Err("hidden and obs_dim must be > 0".into());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
    }
    let mut tensors: Vec<(String, Vec<usize>, Vec<f32>)> = Vec::new();
    if liquid {
        push_linear(&mut tensors, "cfc_actor.input_proj", hidden, obs_dim, 0.0);
        push_linear(
            &mut tensors,
            "cfc_actor.in_drive_tau",
            hidden * 2,
            hidden,
            0.0,
        );
        push_linear(
            &mut tensors,
            "cfc_actor.rec_drive_tau",
            hidden * 2,
            hidden,
            0.0,
        );
        tensors.push(("cfc_actor.tau_bias".into(), vec![hidden], vec![0.0; hidden]));
        push_linear(&mut tensors, "cfc_actor.readout_0", hidden, hidden, 0.0);
        push_linear(&mut tensors, "cfc_mu", 1, hidden, mu_bias);
    } else {
        push_linear(&mut tensors, "gauss_shared_0", hidden, obs_dim, 0.0);
        push_linear(&mut tensors, "gauss_shared_1", hidden, hidden, 0.0);
        push_linear(&mut tensors, "gauss_mu", 1, hidden, mu_bias);
    }
    write_f32_tensors(path, &tensors)
}

fn push_linear(
    tensors: &mut Vec<(String, Vec<usize>, Vec<f32>)>,
    prefix: &str,
    out: usize,
    in_dim: usize,
    bias0: f32,
) {
    tensors.push((
        format!("{prefix}.weight"),
        vec![out, in_dim],
        vec![0.0; out * in_dim],
    ));
    let mut bias = vec![0.0; out];
    if out > 0 {
        bias[0] = bias0;
    }
    tensors.push((format!("{prefix}.bias"), vec![out], bias));
}

fn write_f32_tensors(path: &Path, items: &[(String, Vec<usize>, Vec<f32>)]) -> Result<(), String> {
    let owned: Vec<(String, Vec<usize>, Vec<u8>)> = items
        .iter()
        .map(|(name, shape, data)| {
            let mut bytes = Vec::with_capacity(data.len() * 4);
            for v in data {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            (name.clone(), shape.clone(), bytes)
        })
        .collect();
    let mut map: HashMap<String, TensorView<'_>> = HashMap::new();
    for (name, shape, bytes) in &owned {
        let view = TensorView::new(Dtype::F32, shape.clone(), bytes)
            .map_err(|err| format!("tensor view {name}: {err}"))?;
        map.insert(name.clone(), view);
    }
    safetensors::tensor::serialize_to_file(&map, &None, path)
        .map_err(|err| format!("write {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::DEFAULT_INVENTORY_DEADZONE;

    fn unique_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trolly_gym_safetensors_{tag}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn target_inventory_is_deadbanded_continuous_without_quantize() {
        let dir = unique_dir("target_inv").join("gaussian_liquid");
        let path = dir.join(BEST_SAFETENSORS);
        write_zero_weight_gaussian_safetensors(&path, true, 2, 4, 2.0).unwrap();
        let policy = SafetensorsGaussianPolicy::from_dir(&dir, DEFAULT_INVENTORY_DEADZONE).unwrap();
        let obs = [0.1_f32, -0.2, 0.3, 0.0];
        let a_t = policy.target_inventory(&obs);
        assert!(
            a_t > 0.5 && a_t <= 1.0,
            "expected continuous long a_t, got {a_t}"
        );
        assert_eq!(
            Action::quantize_inventory(a_t, DEFAULT_INVENTORY_DEADZONE),
            Action::Buy
        );
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn liquid_safetensors_act_is_finite_hold_buy_or_sell() {
        let dir = unique_dir("liquid_act").join("gaussian_liquid");
        let path = dir.join(LATEST_SAFETENSORS);
        write_zero_weight_gaussian_safetensors(&path, true, 2, 4, 2.0).unwrap();
        let policy = SafetensorsGaussianPolicy::from_dir(&dir, DEFAULT_INVENTORY_DEADZONE).unwrap();
        let action = policy.act(&[0.1, -0.2, 0.3, 0.0]);
        assert!(matches!(action, Action::Hold | Action::Buy | Action::Sell));
        assert_eq!(action, Action::Buy);
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn reset_state_matches_fresh_policy_on_same_obs() {
        let dir = unique_dir("liquid_reset").join("gaussian_liquid");
        let path = dir.join(BEST_SAFETENSORS);
        write_zero_weight_gaussian_safetensors(&path, true, 2, 4, 2.0).unwrap();
        let policy = SafetensorsGaussianPolicy::from_dir(&dir, DEFAULT_INVENTORY_DEADZONE).unwrap();
        let fresh = SafetensorsGaussianPolicy::from_dir(&dir, DEFAULT_INVENTORY_DEADZONE).unwrap();
        let obs = [0.25_f32, -0.5, 0.1, 0.0];
        let _ = policy.act(&obs);
        policy.reset_state();
        assert_eq!(policy.act(&obs), fresh.act(&obs));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn dir_prefers_best_over_latest() {
        let dir = unique_dir("prefer_best");
        write_zero_weight_gaussian_safetensors(dir.join(BEST_SAFETENSORS), false, 2, 3, 2.0)
            .unwrap();
        write_zero_weight_gaussian_safetensors(dir.join(LATEST_SAFETENSORS), false, 2, 3, -2.0)
            .unwrap();
        assert_eq!(
            resolve_inference_safetensors(&dir),
            Some(dir.join(BEST_SAFETENSORS))
        );
        let policy = SafetensorsGaussianPolicy::from_dir(&dir, DEFAULT_INVENTORY_DEADZONE).unwrap();
        assert_eq!(policy.act(&[0.0, 0.0, 0.0]), Action::Buy);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retired_unit_lot_path_returns_err() {
        let dir = unique_dir("retired").join(RETIRED_UNIT_LOT_MICROSTRUCTURE);
        write_zero_weight_gaussian_safetensors(dir.join(BEST_SAFETENSORS), false, 2, 3, 2.0)
            .unwrap();
        let err = match SafetensorsGaussianPolicy::from_dir(&dir, DEFAULT_INVENTORY_DEADZONE) {
            Ok(_) => panic!("retired unit-lot dir should not load"),
            Err(err) => err,
        };
        assert!(err.contains(RETIRED_UNIT_LOT_MICROSTRUCTURE), "err={err}");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn softplus_stable_for_large_magnitude() {
        assert!(softplus(80.0).is_finite());
        assert!((softplus(80.0) - 80.0).abs() < 1e-3);
        assert!(softplus(-80.0).is_finite());
        assert!(softplus(-80.0).abs() < 1e-20);
        let x = 1.5_f32;
        let naive = (1.0 + x.exp()).ln();
        assert!((softplus(x) - naive).abs() < 1e-6);
    }
}
