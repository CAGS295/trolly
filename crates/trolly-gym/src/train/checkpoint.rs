//! Checkpoint save and load for actor-critic networks.
//!
//! # File format
//!
//! Two formats are supported, selected by the file extension:
//!
//! | Extension | Format | Notes |
//! |-----------|--------|-------|
//! | `.safetensors` | [SafeTensors](https://github.com/huggingface/safetensors) | Recommended. Cross-language; readable by Python `safetensors` library. |
//! | anything else (e.g. `.ckpt`) | libtorch C++ module format | Binary; tch-native. Avoid `.pt` and `.bin` — those extensions trigger a pickle-format loader that is incompatible with what `VarStore::save` writes for non-safetensors paths. |
//!
//! **Recommendation:** use `.safetensors` extension for portability.
//!
//! # Round-trip guarantee
//!
//! A checkpoint written for a network of architecture (obs_dim, num_actions,
//! hidden_sizes) can only be loaded into a network **with the same
//! architecture** because the variable names and shapes must match exactly.
//! Record the architecture parameters alongside the file (e.g. in a sidecar
//! JSON).
//!
//! # Example
//!
//! ```rust,ignore
//! use trolly_gym::train::checkpoint::{save_checkpoint, load_checkpoint};
//! use trolly_gym::ppo::{PpoTrainer, PpoConfig};
//!
//! let mut trainer = PpoTrainer::new(4, 3, PpoConfig::default());
//! // … training …
//! save_checkpoint(&trainer.vs, "/tmp/model.safetensors").unwrap();
//!
//! // Restore into a fresh network with the same architecture:
//! let mut trainer2 = PpoTrainer::new(4, 3, PpoConfig::default());
//! load_checkpoint(&mut trainer2.vs, "/tmp/model.safetensors").unwrap();
//! ```

use std::path::{Path, PathBuf};

use tch::nn;

/// Primary row-player / policy checkpoint written after each update.
pub const LATEST_CHECKPOINT: &str = "latest.safetensors";
/// Best validation checkpoint saved whenever the selection metric improves.
pub const BEST_CHECKPOINT: &str = "best.safetensors";
/// Opponent checkpoint for two-player self-play resume.
pub const LATEST_OPPONENT_CHECKPOINT: &str = "latest_opponent.safetensors";
/// Copy of the latest weights at the end of a timed run.
pub const FINAL_CHECKPOINT: &str = "final.safetensors";
/// Matrix-game alias kept for existing snapshot paths.
pub const FINAL_ROW_CHECKPOINT: &str = "final_row_player.safetensors";

/// Save all named variables in `vs` to `path`.
///
/// Use `.safetensors` extension for cross-language portability.
/// Avoid `.pt` / `.bin` extensions — tch's loader applies a different
/// (incompatible) deserialiser for those extensions.
pub fn save_checkpoint(vs: &nn::VarStore, path: impl AsRef<Path>) -> Result<(), tch::TchError> {
    let path = path.as_ref();
    vs.save(path)?;
    // Every weight file gets a sidecar; latest saves overwrite with data/config hashes.
    let _ = crate::fingerprint::write_sidecar_for_checkpoint(path, "", "");
    Ok(())
}

/// Save weights then fulfill the fingerprint sidecar on the same path.
pub fn save_checkpoint_with_fingerprint(
    vs: &nn::VarStore,
    path: impl AsRef<Path>,
    data_window: &str,
    config: &str,
) -> Result<crate::fingerprint::ModelFingerprint, String> {
    let path = path.as_ref();
    save_checkpoint(vs, path).map_err(|e| e.to_string())?;
    crate::fingerprint::write_sidecar_for_checkpoint(path, data_window, config)
        .map_err(|e| e.to_string())
}

/// Load named variables from `path` into `vs`.
///
/// Variable names and tensor shapes must exactly match those in `vs`.
/// The extension must match what was used during [`save_checkpoint`]:
/// `.safetensors` files are read with the safetensors deserialiser;
/// all other extensions use the libtorch C++ module format.
pub fn load_checkpoint(vs: &mut nn::VarStore, path: impl AsRef<Path>) -> Result<(), tch::TchError> {
    vs.load(path)
}

/// Load weights when `path` exists; returns whether a checkpoint was applied.
pub fn load_checkpoint_if_exists(vs: &mut nn::VarStore, path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    if !path.exists() {
        return false;
    }
    load_checkpoint(vs, path).expect("load existing checkpoint");
    true
}

/// Prefer `latest.safetensors`, then `final.safetensors`, then `final_row_player.safetensors`.
pub fn resolve_resume_checkpoint(dir: impl AsRef<Path>) -> Option<PathBuf> {
    let dir = dir.as_ref();
    for name in [LATEST_CHECKPOINT, FINAL_CHECKPOINT, FINAL_ROW_CHECKPOINT] {
        let path = dir.join(name);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

/// Prefer `best.safetensors`, then `latest.safetensors`, then `final.safetensors`.
///
/// Demo / inference loaders use this so a collapsed `latest` is not dispatched
/// when an evolve-selected `best` exists. Gaussian training resume uses the
/// same order so a mid-slice crash cannot reload a collapsed `latest`.
pub fn resolve_inference_checkpoint(dir: impl AsRef<Path>) -> Option<PathBuf> {
    let dir = dir.as_ref();
    for name in [BEST_CHECKPOINT, LATEST_CHECKPOINT, FINAL_CHECKPOINT] {
        let path = dir.join(name);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ppo::{ActorCritic, ActorCriticArchitecture, PpoConfig};
    use tch::{nn, Device, Kind, Tensor};

    fn make_ac_with_config(
        obs_dim: i64,
        num_actions: i64,
        config: &PpoConfig,
    ) -> (nn::VarStore, ActorCritic) {
        let vs = nn::VarStore::new(Device::Cpu);
        let ac = ActorCritic::new(&vs, obs_dim, num_actions, config);
        (vs, ac)
    }

    fn forward_flat(ac: &ActorCritic, obs: &Tensor) -> Vec<f64> {
        let _g = tch::no_grad_guard();
        let (logits, values) = ac.forward(obs);
        let mut out: Vec<f64> = logits
            .to_kind(Kind::Double)
            .view([-1])
            .iter::<f64>()
            .unwrap()
            .collect();
        out.extend(
            values
                .to_kind(Kind::Double)
                .view([-1])
                .iter::<f64>()
                .unwrap(),
        );
        out
    }

    /// Checkpoint round-trip using safetensors format (`.safetensors` extension).
    #[test]
    fn checkpoint_round_trip_safetensors() {
        let obs_dim = 4_i64;
        let num_actions = 3_i64;
        let obs = Tensor::randn(&[2, obs_dim], (Kind::Float, Device::Cpu));
        let config = PpoConfig::default();

        let (vs_orig, ac_orig) = make_ac_with_config(obs_dim, num_actions, &config);
        let outputs_before = forward_flat(&ac_orig, &obs);

        let path = std::env::temp_dir().join("trolly_gym_checkpoint_test.safetensors");
        save_checkpoint(&vs_orig, &path).expect("save_checkpoint failed");

        let (mut vs_new, ac_new) = make_ac_with_config(obs_dim, num_actions, &config);
        load_checkpoint(&mut vs_new, &path).expect("load_checkpoint failed");
        let outputs_after = forward_flat(&ac_new, &obs);

        assert_eq!(
            outputs_before.len(),
            outputs_after.len(),
            "output length mismatch"
        );
        for (i, (a, b)) in outputs_before.iter().zip(outputs_after.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-6,
                "forward pass mismatch at index {i}: {a} != {b}"
            );
        }

        let _ = std::fs::remove_file(&path);
    }

    /// LNN checkpoints use the same VarStore save/load path. The caller must
    /// rebuild the matching architecture before loading, as documented above.
    #[test]
    fn liquid_checkpoint_round_trip_safetensors() {
        let obs_dim = 4_i64;
        let num_actions = 3_i64;
        let obs = Tensor::randn(&[2, obs_dim], (Kind::Float, Device::Cpu));
        let config = PpoConfig {
            architecture: ActorCriticArchitecture::Liquid,
            ppo_epochs: 1,
            ..Default::default()
        };

        let (vs_orig, ac_orig) = make_ac_with_config(obs_dim, num_actions, &config);
        let outputs_before = forward_flat(&ac_orig, &obs);

        let path = std::env::temp_dir().join("trolly_gym_liquid_checkpoint_test.safetensors");
        save_checkpoint(&vs_orig, &path).expect("save liquid checkpoint failed");

        let (mut vs_new, ac_new) = make_ac_with_config(obs_dim, num_actions, &config);
        load_checkpoint(&mut vs_new, &path).expect("load liquid checkpoint failed");
        let outputs_after = forward_flat(&ac_new, &obs);

        assert_eq!(
            outputs_before.len(),
            outputs_after.len(),
            "output length mismatch"
        );
        for (i, (a, b)) in outputs_before.iter().zip(outputs_after.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-6,
                "liquid forward pass mismatch at index {i}: {a} != {b}"
            );
        }

        let _ = std::fs::remove_file(&path);
    }

    /// Checkpoint round-trip using libtorch C++ module format (`.ckpt` extension).
    /// Confirms `.ckpt` triggers the libtorch C++ module path for both save and load.
    #[test]
    fn checkpoint_round_trip_ckpt() {
        let obs_dim = 4_i64;
        let num_actions = 3_i64;
        let obs = Tensor::randn(&[2, obs_dim], (Kind::Float, Device::Cpu));
        let config = PpoConfig::default();

        let (vs_orig, ac_orig) = make_ac_with_config(obs_dim, num_actions, &config);
        let outputs_before = forward_flat(&ac_orig, &obs);

        let path = std::env::temp_dir().join("trolly_gym_checkpoint_test.ckpt");
        save_checkpoint(&vs_orig, &path).expect("save_checkpoint failed");

        let (mut vs_new, ac_new) = make_ac_with_config(obs_dim, num_actions, &config);
        load_checkpoint(&mut vs_new, &path).expect("load_checkpoint failed");
        let outputs_after = forward_flat(&ac_new, &obs);

        assert_eq!(
            outputs_before.len(),
            outputs_after.len(),
            "output length mismatch"
        );
        for (i, (a, b)) in outputs_before.iter().zip(outputs_after.iter()).enumerate() {
            assert!(
                (a - b).abs() < 1e-6,
                "forward pass mismatch at index {i}: {a} != {b}"
            );
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_nonexistent_file_returns_error() {
        let (mut vs, _ac) = make_ac_with_config(4, 3, &PpoConfig::default());
        let result = load_checkpoint(&mut vs, "/tmp/__trolly_gym_nonexistent_12345.safetensors");
        assert!(result.is_err(), "expected error for missing file");
    }

    fn unique_checkpoint_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trolly_gym_{label}_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::File::create(path).unwrap();
    }

    #[test]
    fn resolve_inference_checkpoint_prefers_best_over_latest() {
        let dir = unique_checkpoint_dir("infer_best_and_latest");
        touch(&dir.join(BEST_CHECKPOINT));
        touch(&dir.join(LATEST_CHECKPOINT));
        assert_eq!(
            resolve_inference_checkpoint(&dir),
            Some(dir.join(BEST_CHECKPOINT))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_inference_checkpoint_falls_back_to_latest() {
        let dir = unique_checkpoint_dir("infer_latest_only");
        touch(&dir.join(LATEST_CHECKPOINT));
        assert_eq!(
            resolve_inference_checkpoint(&dir),
            Some(dir.join(LATEST_CHECKPOINT))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_inference_checkpoint_empty_dir_is_none() {
        let dir = unique_checkpoint_dir("infer_empty");
        assert_eq!(resolve_inference_checkpoint(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
