//! libtorch.rs training gym scaffold over trolly streams.
//!
//! Consumes normalized stream events for observations, steps with discrete
//! actions dispatched through [`trolly_strategy::StreamEgress`], and records
//! transitions in a replay ring buffer. Libtorch integration is behind the
//! `torch` feature flag.

mod action;
mod env;
pub mod feeder;
pub mod fingerprint;
pub mod gaussian_reset;
mod hl_gauss;
mod observation;
pub mod onnx;
pub mod orchestrator;
pub mod policy;
pub mod replay;
pub mod safetensors_policy;
pub mod sim;
pub mod ticks;
pub mod trainer_state;

#[cfg(feature = "torch")]
pub mod device;

#[cfg(feature = "torch")]
pub mod libtorch;

#[cfg(feature = "torch")]
pub mod ppo;

#[cfg(feature = "torch")]
pub mod games;

#[cfg(feature = "torch")]
pub mod train;

pub use action::{Action, ActionDecision};
pub use env::{
    run_offline_policy_harness, Env, EnvConfig, OfflinePolicyHarnessError, RewardConfig,
    StepActionSource, StepResult,
};
pub use fingerprint::{
    load_sidecar, write_sidecar_for_checkpoint, ModelFingerprint, FINGERPRINT_SIDECAR,
};
pub use gaussian_reset::{
    consume_gaussian_reset_slice, prepare_gaussian_reset, requested_reset_slices,
    reset_gaussian_checkpoint_requested, ResetDecision, ResetRemainingState, RESET_REMAINING_FILE,
};
pub use hl_gauss::{
    decode_hl_gauss, hl_gauss_target_probs, symexp, symlog, HlGaussSpec, DEFAULT_HL_GAUSS_BINS,
    DEFAULT_HL_GAUSS_SIGMA_SCALE, DEFAULT_HL_GAUSS_V_MAX, DEFAULT_HL_GAUSS_V_MIN,
};
pub use observation::{
    depth_half_spread_bps, features_from_event, join_feature_frames, normalized_depth_features,
    relative_return_bps, spread_to_bps, zero_stream_features, FeatureVector, MarketContextState,
    ObservationWindow, BPS_SCALE, MARKET_CONTEXT_FEATURES, STREAM_FEATURES,
};
pub use onnx::{
    inspect_gaussian_mu_onnx, path_is_retired_unit_lot, write_recorded_mean_mu_onnx,
    GaussianMuOnnxInfo, OnnxExportError, DEFAULT_GAUSSIAN_MU_ONNX_OBS_DIM, GAUSSIAN_MU_ONNX_INPUT,
    GAUSSIAN_MU_ONNX_OUTPUT,
};
#[cfg(feature = "ort")]
pub use onnx::{OnnxGaussianMeanPolicy, OnnxPolicy, OnnxPolicyError};
#[cfg(feature = "torch")]
pub use policy::CheckpointPolicy;
pub use policy::{
    decode_gaussian_mean_output, CheckpointOrHoldPolicy, DeadbandedMeanPolicy,
    DispatchSymbolPolicy, GaussianMeanDecodeError, HoldPolicy, PolicyProvider,
    QuantizeInventoryPolicy, DEFAULT_INVENTORY_DEADZONE, DEFAULT_TURNOVER_MIN_DELTA,
};
pub use replay::{
    holdout_covers_synth_regimes, parse_tag_weights, partition_benchmarks_evolve_holdout,
    promote_live_held_out_benchmarks, replay_slice_from_tagged, slice_bench_score,
    FeatureRingBuffer, OnPolicyRolloutBuffer, OnPolicyStep, ReplayBuffer, ReplayBufferSummary,
    SliceBenchmarkResult, SliceSamplingPolicy, TaggedTickSlice, TickSliceReplayBuffer, Trajectory,
    TrajectoryReplay, Transition, DEFAULT_LIVE_BENCH_CALM, DEFAULT_LIVE_BENCH_VOLATILE,
    LIVE_BENCH_CALM_SYMBOLS,
};
pub use safetensors_policy::{
    gaussian_liquid_from_path, path_refuses_retired_unit_lot, resolve_inference_safetensors,
    write_zero_weight_gaussian_safetensors, SafetensorsGaussianPolicy, BEST_SAFETENSORS,
    FINAL_SAFETENSORS, GAUSSIAN_LIQUID_ARCH, LATEST_SAFETENSORS,
};
pub use ticks::{
    ensure_local_clickhouse, ingest_and_reload_sim, normalize_tags, parse_tag_list,
    require_clickhouse_reachable, ClickHouseTicks, ReplaySlice, TickRow, TickTape,
    DEFAULT_CLICKHOUSE_URL, DEFAULT_SLICES_TABLE, TAG_BENCHMARK, TAG_BENCHMARK_EVOLVE,
    TAG_BENCHMARK_HOLDOUT, TAG_BLACK_SWAN, TAG_CALM, TAG_LIVE, TAG_RECENT, TAG_SIM, TAG_VOLATILE,
};
pub use trainer_state::{
    clear_trainer_state, load_trainer_state, persist_best_checkpoint, persist_update_count,
    save_trainer_state, trainer_state_path, TrainerState, TRAINER_STATE_FILE,
};

/// Whether the crate was built with libtorch support.
pub fn torch_enabled() -> bool {
    cfg!(feature = "torch")
}

/// Whether the crate was built with ONNX Runtime support.
pub fn ort_enabled() -> bool {
    cfg!(feature = "ort")
}
