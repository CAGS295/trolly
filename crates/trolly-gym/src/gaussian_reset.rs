//! Host-local decreasing counter for Gaussian checkpoint fresh-inits.
//!
//! `train.env` declares how many upcoming slices should start from fresh
//! weights (`TROLLY_RESET_GAUSSIAN_SLICES`). The GPU host stores the remaining
//! count beside the checkpoint (`reset_remaining.json`) and decrements it after
//! a successful slice. The committed env file is never mutated.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Sidecar written under each Gaussian checkpoint directory.
pub const RESET_REMAINING_FILE: &str = "reset_remaining.json";

/// Declared reset request from the environment.
///
/// `TROLLY_RESET_GAUSSIAN_SLICES` wins when set. Otherwise the legacy
/// `TROLLY_RESET_GAUSSIAN_CHECKPOINT` toggle maps truthy → 1 slice.
pub fn requested_reset_slices() -> u32 {
    if let Ok(raw) = std::env::var("TROLLY_RESET_GAUSSIAN_SLICES") {
        return parse_slice_count(&raw);
    }
    match std::env::var("TROLLY_RESET_GAUSSIAN_CHECKPOINT") {
        Ok(raw) if is_truthy(&raw) => 1,
        _ => 0,
    }
}

/// Legacy toggle helper kept for older tests and call sites.
pub fn reset_gaussian_checkpoint_requested() -> bool {
    requested_reset_slices() > 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResetRemainingState {
    pub requested_slices: u32,
    pub remaining: u32,
    pub config_fingerprint: String,
}

/// Decision for the current slice, after syncing host state with the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetDecision {
    pub reset: bool,
    pub remaining: u32,
    pub requested_slices: u32,
}

pub fn reset_remaining_path(checkpoint_dir: impl AsRef<Path>) -> PathBuf {
    checkpoint_dir.as_ref().join(RESET_REMAINING_FILE)
}

/// Load or reload the host counter and report whether this slice should reset.
///
/// Reloads `remaining = requested_slices` when the declared slice count or the
/// trainer config fingerprint changes. Does **not** decrement; call
/// [`consume_gaussian_reset_slice`] after a successful slice.
pub fn prepare_gaussian_reset(
    checkpoint_dir: impl AsRef<Path>,
    config_fingerprint: &str,
) -> ResetDecision {
    let checkpoint_dir = checkpoint_dir.as_ref();
    let requested = requested_reset_slices();
    let mut state = load_reset_state(checkpoint_dir).unwrap_or(ResetRemainingState {
        requested_slices: requested,
        remaining: requested,
        config_fingerprint: config_fingerprint.to_string(),
    });
    if state.requested_slices != requested || state.config_fingerprint != config_fingerprint {
        state.requested_slices = requested;
        state.remaining = requested;
        state.config_fingerprint = config_fingerprint.to_string();
    }
    let _ = fs::create_dir_all(checkpoint_dir);
    let _ = save_reset_state(checkpoint_dir, &state);
    ResetDecision {
        reset: state.remaining > 0,
        remaining: state.remaining,
        requested_slices: requested,
    }
}

/// Decrement the host counter after a successful training slice.
pub fn consume_gaussian_reset_slice(checkpoint_dir: impl AsRef<Path>) -> u32 {
    let checkpoint_dir = checkpoint_dir.as_ref();
    let Some(mut state) = load_reset_state(checkpoint_dir) else {
        return 0;
    };
    if state.remaining > 0 {
        state.remaining -= 1;
        let _ = save_reset_state(checkpoint_dir, &state);
    }
    state.remaining
}

fn load_reset_state(checkpoint_dir: &Path) -> Option<ResetRemainingState> {
    let raw = fs::read_to_string(reset_remaining_path(checkpoint_dir)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_reset_state(checkpoint_dir: &Path, state: &ResetRemainingState) -> std::io::Result<()> {
    let path = reset_remaining_path(checkpoint_dir);
    let body = serde_json::to_string_pretty(state).unwrap_or_else(|_| "{}".into());
    fs::write(path, body)
}

fn parse_slice_count(raw: &str) -> u32 {
    raw.trim().parse::<u32>().unwrap_or(0)
}

fn is_truthy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

#[cfg(test)]
pub static RESET_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvGuard {
        slices: Option<String>,
        toggle: Option<String>,
    }

    impl EnvGuard {
        fn set(slices: Option<&str>, toggle: Option<&str>) -> Self {
            let prev = Self {
                slices: std::env::var("TROLLY_RESET_GAUSSIAN_SLICES").ok(),
                toggle: std::env::var("TROLLY_RESET_GAUSSIAN_CHECKPOINT").ok(),
            };
            unsafe {
                match slices {
                    Some(v) => std::env::set_var("TROLLY_RESET_GAUSSIAN_SLICES", v),
                    None => std::env::remove_var("TROLLY_RESET_GAUSSIAN_SLICES"),
                }
                match toggle {
                    Some(v) => std::env::set_var("TROLLY_RESET_GAUSSIAN_CHECKPOINT", v),
                    None => std::env::remove_var("TROLLY_RESET_GAUSSIAN_CHECKPOINT"),
                }
            }
            prev
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.slices {
                    Some(v) => std::env::set_var("TROLLY_RESET_GAUSSIAN_SLICES", v),
                    None => std::env::remove_var("TROLLY_RESET_GAUSSIAN_SLICES"),
                }
                match &self.toggle {
                    Some(v) => std::env::set_var("TROLLY_RESET_GAUSSIAN_CHECKPOINT", v),
                    None => std::env::remove_var("TROLLY_RESET_GAUSSIAN_CHECKPOINT"),
                }
            }
        }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trolly_reset_{label}_{}_{}",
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
    fn slices_env_wins_over_legacy_toggle() {
        let _lock = RESET_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _g = EnvGuard::set(Some("3"), Some("0"));
        assert_eq!(requested_reset_slices(), 3);
        let _g = EnvGuard::set(None, Some("1"));
        assert_eq!(requested_reset_slices(), 1);
        let _g = EnvGuard::set(None, Some("0"));
        assert_eq!(requested_reset_slices(), 0);
    }

    #[test]
    fn first_slice_resets_then_consume_allows_resume() {
        let _lock = RESET_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _g = EnvGuard::set(Some("1"), None);
        let dir = temp_dir("once");
        let first = prepare_gaussian_reset(&dir, "cfg-a");
        assert!(first.reset);
        assert_eq!(first.remaining, 1);
        assert_eq!(consume_gaussian_reset_slice(&dir), 0);
        let second = prepare_gaussian_reset(&dir, "cfg-a");
        assert!(!second.reset);
        assert_eq!(second.remaining, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn changing_requested_slices_reloads_counter() {
        let _lock = RESET_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("reload");
        {
            let _g = EnvGuard::set(Some("1"), None);
            assert!(prepare_gaussian_reset(&dir, "cfg-a").reset);
            assert_eq!(consume_gaussian_reset_slice(&dir), 0);
            assert!(!prepare_gaussian_reset(&dir, "cfg-a").reset);
        }
        {
            let _g = EnvGuard::set(Some("2"), None);
            let again = prepare_gaussian_reset(&dir, "cfg-a");
            assert!(again.reset);
            assert_eq!(again.remaining, 2);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_fingerprint_change_reloads_counter() {
        let _lock = RESET_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _g = EnvGuard::set(Some("1"), None);
        let dir = temp_dir("cfg");
        assert!(prepare_gaussian_reset(&dir, "cfg-a").reset);
        assert_eq!(consume_gaussian_reset_slice(&dir), 0);
        let changed = prepare_gaussian_reset(&dir, "cfg-b");
        assert!(changed.reset);
        assert_eq!(changed.remaining, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_slice_does_not_consume_when_consume_is_skipped() {
        let _lock = RESET_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _g = EnvGuard::set(Some("1"), None);
        let dir = temp_dir("fail");
        assert!(prepare_gaussian_reset(&dir, "cfg-a").reset);
        // Crash / failed build: consume is not called.
        let retry = prepare_gaussian_reset(&dir, "cfg-a");
        assert!(retry.reset);
        assert_eq!(retry.remaining, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
