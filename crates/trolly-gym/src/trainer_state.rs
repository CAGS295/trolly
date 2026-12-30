//! Durable Gaussian trainer counters stored beside the checkpoint.
//!
//! `update_count` drives the delayed-cosine LR schedule. Restarting it at 0 on
//! every `--once` slice re-heats a resumed basin to full LR. Persist it so a
//! continued slice keeps the schedule where the previous slice left off.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Sidecar written under each Gaussian checkpoint directory.
pub const TRAINER_STATE_FILE: &str = "trainer_state.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TrainerState {
    pub update_count: usize,
    pub best_updates: usize,
    pub best_bench_score: Option<f64>,
}

pub fn trainer_state_path(checkpoint_dir: impl AsRef<Path>) -> PathBuf {
    checkpoint_dir.as_ref().join(TRAINER_STATE_FILE)
}

pub fn load_trainer_state(checkpoint_dir: impl AsRef<Path>) -> Option<TrainerState> {
    let raw = fs::read_to_string(trainer_state_path(checkpoint_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_trainer_state(
    checkpoint_dir: impl AsRef<Path>,
    state: &TrainerState,
) -> std::io::Result<()> {
    let checkpoint_dir = checkpoint_dir.as_ref();
    fs::create_dir_all(checkpoint_dir)?;
    let body = serde_json::to_string_pretty(state).unwrap_or_else(|_| "{}".into());
    fs::write(trainer_state_path(checkpoint_dir), body)
}

pub fn clear_trainer_state(checkpoint_dir: impl AsRef<Path>) {
    let _ = fs::remove_file(trainer_state_path(checkpoint_dir));
}

/// Record the current update counter, keeping any previously stored best.
pub fn persist_update_count(checkpoint_dir: impl AsRef<Path>, update_count: usize) {
    let checkpoint_dir = checkpoint_dir.as_ref();
    let mut state = load_trainer_state(checkpoint_dir).unwrap_or_default();
    state.update_count = update_count;
    let _ = save_trainer_state(checkpoint_dir, &state);
}

/// Record a newly selected evolve peak.
pub fn persist_best_checkpoint(
    checkpoint_dir: impl AsRef<Path>,
    update_count: usize,
    best_updates: usize,
    best_bench_score: Option<f64>,
) {
    let state = TrainerState {
        update_count,
        best_updates,
        best_bench_score,
    };
    let _ = save_trainer_state(checkpoint_dir, &state);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trolly_trainer_state_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn persist_update_count_round_trips_and_keeps_best() {
        let dir = temp_dir("roundtrip");
        persist_best_checkpoint(&dir, 4563, 4563, Some(-214.6));
        persist_update_count(&dir, 12556);
        let loaded = load_trainer_state(&dir).expect("state");
        assert_eq!(loaded.update_count, 12556);
        assert_eq!(loaded.best_updates, 4563);
        assert_eq!(loaded.best_bench_score, Some(-214.6));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_trainer_state_removes_sidecar() {
        let dir = temp_dir("clear");
        persist_update_count(&dir, 10);
        clear_trainer_state(&dir);
        assert!(load_trainer_state(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
