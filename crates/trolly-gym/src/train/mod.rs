//! WoLF-PPO training loop, rollout collection, and checkpoint I/O.
//!
//! All items require `--features torch` (gated in `lib.rs`).
//!
//! # Sub-modules
//!
//! - [`rollout`] — [`OnPolicyTransition`], [`RolloutCollector`], GAE computation.
//! - [`driver`] — [`WolfPpoTrainDriver`], [`TrainMetrics`], [`TrainDriverConfig`].
//! - [`checkpoint`] — [`save_checkpoint`] / [`load_checkpoint`] for actor-critic weights.
//!
//! # Quick-start example
//!
//! ```rust,ignore
//! use trolly_gym::train::{
//!     WolfPpoTrainDriver, TrainDriverConfig,
//!     checkpoint::{save_checkpoint, load_checkpoint},
//! };
//! use trolly_gym::ppo::WolfPpoConfig;
//!
//! let cfg = TrainDriverConfig { obs_dim: 4, num_actions: 3, horizon: 64, ..Default::default() };
//! let mut driver = WolfPpoTrainDriver::new(cfg, WolfPpoConfig::default());
//!
//! for _i in 0..100 {
//!     let metrics = driver.train_step(
//!         vec![0.0; 4],
//!         |obs, _action| trolly_gym::train::rollout::StepOutput { next_observation: obs, reward: 0.0, done: false },
//!         0.0,
//!         None,
//!     );
//!     println!("policy_loss={:.4} entropy={:.4} lr={}", metrics.policy_loss, metrics.entropy, metrics.active_lr);
//! }
//!
//! save_checkpoint(&driver.trainer.inner.vs, "/tmp/model.safetensors").unwrap();
//! ```

pub mod checkpoint;
pub mod driver;
pub mod gaussian;
pub mod microstructure;
pub mod microstructure_completion;
pub mod rollout;
pub mod smoke;

pub use checkpoint::{
    load_checkpoint, load_checkpoint_if_exists, resolve_inference_checkpoint,
    resolve_resume_checkpoint, save_checkpoint, save_checkpoint_with_fingerprint, BEST_CHECKPOINT,
    FINAL_CHECKPOINT, FINAL_ROW_CHECKPOINT, LATEST_CHECKPOINT, LATEST_OPPONENT_CHECKPOINT,
};
pub use driver::{TrainDriverConfig, TrainMetrics, WolfPpoTrainDriver};
pub use rollout::{OnPolicyTransition, RolloutCollector, StepOutput, compute_gae};
pub use microstructure::{
    run_microstructure_train_with_checkpoints, MicrostructureTrainConfig, MicrostructureTrainSession,
};
pub use microstructure_completion::{
    baseline_meets_criteria, evaluate_policy_greedy, refresh_completed_manifest,
    CompletedModelEntry, MicrostructureCompletionCriteria, MicrostructureCompletionRecord,
    MicrostructureCompletionState, MicrostructureEvalSummary, TrainingCompletedManifest,
    COMPLETED_MARKER, COMPLETED_MODELS_MANIFEST,
};
pub use smoke::{smoke_train_loop, SmokeTrainConfig};
pub use gaussian::{
    cosine_lr_scale, evaluate_gaussian_benchmarks, evaluate_gaussian_mean_action,
    gaussian_liquid_wolf_config, gaussian_microstructure_wolf_config, gaussian_wolf_config_for,
    inventory_risk_penalty_bps, is_retired_unit_lot_dir, reset_gaussian_checkpoint_requested,
    run_gaussian_ladder_train, ContinuousOnPolicyTransition, GaussianArchitecture,
    GaussianMeanActionEval, GaussianMicrostructureTrainConfig, GaussianMicrostructureTrainSession,
    GaussianPolicy, GaussianPpoTrainer, GaussianRolloutCollector, GaussianSequenceBatch,
    GaussianTrainDriverConfig, GaussianWolfPpoTrainDriver, GaussianWolfPpoTrainer,
    DEFAULT_EPISODES_PER_UPDATE, DEFAULT_INVENTORY_HOLD_COST_BPS, DEFAULT_INVENTORY_RISK_AVERSION,
    DEFAULT_LIQUID_LR_DECAY_UPDATES, GAUSSIAN_LIQUID_ARCH, GAUSSIAN_MAX_GRAD_NORM, GAUSSIAN_MLP_ARCH,
    GAUSSIAN_MU_REG_COEF, GAUSSIAN_MU_SMOOTH_COEF,
    GAUSSIAN_REWARD_SCALE, MIN_LR_SCALE, RETIRED_UNIT_LOT_MICROSTRUCTURE,
};
