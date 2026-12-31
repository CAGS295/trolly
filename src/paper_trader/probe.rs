//! Offline checkpoint health check for `paper_trader --probe` (WP-261).
//!
//! Loads gym-free [`SafetensorsGaussianPolicy`] with the same `best` → `latest`
//! → `final` preference as [`super::HotReloadPolicy`], runs `target_inventory`
//! on a zero observation, and returns without touching the network, ledger, or
//! event loop.

use std::path::{Path, PathBuf};

use trolly_gym::SafetensorsGaussianPolicy;

use super::PaperTraderError;

/// Zero ladder window used by paper_trader tests (`4` rungs × `10` features).
const PROBE_ZERO_OBS_LEN: usize = 40;

/// Result of a successful checkpoint probe.
#[derive(Debug, Clone)]
pub struct ProbeReport {
    pub checkpoint_path: PathBuf,
    pub a_t: f32,
}

/// Load gym-free weights from `checkpoint_dir` and return one finite `a_t`.
///
/// Prefers `best.safetensors`, then `latest.safetensors`, then
/// `final.safetensors` via [`trolly_gym::resolve_inference_safetensors`].
pub fn probe_checkpoint(checkpoint_dir: &Path) -> Result<ProbeReport, PaperTraderError> {
    let checkpoint_path =
        trolly_gym::resolve_inference_safetensors(checkpoint_dir).ok_or_else(|| {
            PaperTraderError::Checkpoint(format!(
                "no inference safetensors in {}",
                checkpoint_dir.display()
            ))
        })?;
    let policy = SafetensorsGaussianPolicy::from_path(
        &checkpoint_path,
        trolly_gym::DEFAULT_INVENTORY_DEADZONE,
    )
    .map_err(PaperTraderError::Checkpoint)?;
    policy.reset_state();
    let obs = [0.0_f32; PROBE_ZERO_OBS_LEN];
    let a_t = policy.target_inventory(&obs);
    if !a_t.is_finite() {
        return Err(PaperTraderError::Checkpoint(format!(
            "non-finite a_t from {}",
            checkpoint_path.display()
        )));
    }
    Ok(ProbeReport {
        checkpoint_path,
        a_t,
    })
}
