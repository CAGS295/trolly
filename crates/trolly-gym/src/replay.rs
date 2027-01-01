//! Ring-buffer replay store for stream-derived feature windows and on-policy rollouts.
//!
//! SOTA takeaway (2024–2026) vs this stack (on-policy WoLF-PPO / PPO, not DQN/SAC):
//! - PER / LAP / PAL (Schaul TD-error priorities) assume off-policy 1-step updates;
//!   they go stale under fast policy drift (FreshPER 2026) and do not fit clipped PPO.
//! - Reverb (DeepMind) is a distributed chunk store — too much infra for local gym.
//! - What fits: a **recency-bounded FIFO of whole trajectories** (HP3O 2025;
//!   Reverb-style sequence items). Keep recent episodes, evict by age, flatten
//!   for the existing GAE / PPO update. Do not sample isolated transitions.

use std::cell::RefCell;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::action::Action;
use crate::ticks::{
    normalize_tags, ReplaySlice, TickTape, TAG_BENCHMARK, TAG_BENCHMARK_EVOLVE,
    TAG_BENCHMARK_HOLDOUT, TAG_CALM, TAG_LIVE, TAG_SIM, TAG_VOLATILE,
};

/// One environment transition recorded for offline training.
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub observation: Vec<f32>,
    pub action: Action,
    pub reward: f32,
    pub done: bool,
}

/// One on-policy step with PPO fields (obs, action, log-prob, value, reward, done).
///
/// Compatible with [`crate::ppo::RolloutBatch`] via
/// [`crate::train::rollout_buffer_to_batch`] (`torch` feature). The existing
/// [`ReplayBuffer`] keeps stream transitions without log-prob/value; use this
/// buffer for WoLF-PPO / PPO update steps.
#[derive(Debug, Clone, PartialEq)]
pub struct OnPolicyStep {
    pub observation: Vec<f32>,
    pub action: i64,
    pub log_prob: f64,
    pub value: f64,
    pub reward: f64,
    pub done: bool,
}

/// In-memory on-policy trajectory buffer for a single rollout.
#[derive(Debug, Clone, Default)]
pub struct OnPolicyRolloutBuffer {
    steps: Vec<OnPolicyStep>,
}

impl OnPolicyRolloutBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            steps: Vec::with_capacity(capacity),
        }
    }

    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub fn steps(&self) -> &[OnPolicyStep] {
        &self.steps
    }

    pub fn push(&mut self, step: OnPolicyStep) {
        self.steps.push(step);
    }

    pub fn clear(&mut self) {
        self.steps.clear();
    }

    /// Append a step from an env transition plus policy-side fields.
    /// Drain steps as a finished trajectory (caller then pushes into [`TrajectoryReplay`]).
    pub fn into_trajectory(self, episode_return: f64) -> Trajectory {
        Trajectory {
            steps: self.steps,
            episode_return,
            age: 0,
        }
    }

    pub fn push_env_step(
        &mut self,
        observation: Vec<f32>,
        action: Action,
        log_prob: f64,
        value: f64,
        reward: f64,
        done: bool,
    ) {
        self.push(OnPolicyStep {
            observation,
            action: action_index(action),
            log_prob,
            value,
            reward,
            done,
        });
    }
}

/// One finished on-policy episode (sequence), not a single transition.
#[derive(Debug, Clone, PartialEq)]
pub struct Trajectory {
    pub steps: Vec<OnPolicyStep>,
    pub episode_return: f64,
    /// Insertions since this trajectory was written (freshness / stale-data).
    pub age: usize,
}

impl Trajectory {
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// Recency-bounded FIFO of trajectories for on-policy / slightly-stale PPO.
///
/// Evicts oldest episodes (HP3O FIFO) instead of PER-sampling by TD error.
/// Age is incremented on each [`Self::push`] so callers can drop stale items
/// without a priority heap.
#[derive(Debug, Clone)]
pub struct TrajectoryReplay {
    capacity: usize,
    items: Vec<Trajectory>,
}

impl TrajectoryReplay {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            items: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn trajectories(&self) -> &[Trajectory] {
        &self.items
    }

    /// Push a finished episode; evict the oldest when full.
    pub fn push(&mut self, mut trajectory: Trajectory) {
        for item in &mut self.items {
            item.age = item.age.saturating_add(1);
        }
        trajectory.age = 0;
        if self.items.len() == self.capacity {
            self.items.remove(0);
        }
        self.items.push(trajectory);
    }

    /// Flatten recent trajectories (oldest-first) for a PPO/GAE batch.
    pub fn flatten_steps(&self) -> Vec<OnPolicyStep> {
        self.items
            .iter()
            .flat_map(|t| t.steps.iter().cloned())
            .collect()
    }

    /// Highest-return episode still in the FIFO (HP3O "best trajectory" hint).
    pub fn best_return(&self) -> Option<&Trajectory> {
        self.items
            .iter()
            .max_by(|a, b| a.episode_return.total_cmp(&b.episode_return))
    }
}

/// Map discrete gym actions to categorical policy indices (Hold=0, Buy=1, Sell=2).
pub fn action_index(action: Action) -> i64 {
    match action {
        Action::Hold => 0,
        Action::Buy => 1,
        Action::Sell => 2,
    }
}

/// Map policy index back to a gym action.
pub fn action_from_index(index: i64) -> Action {
    match index {
        0 => Action::Hold,
        1 => Action::Buy,
        _ => Action::Sell,
    }
}

/// Fixed-capacity ring buffer of transitions (training replay stub).
#[derive(Debug, Clone)]
pub struct ReplayBuffer {
    capacity: usize,
    slots: Vec<Option<Transition>>,
    head: usize,
    len: usize,
}

impl ReplayBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            slots: (0..capacity).map(|_| None).collect(),
            head: 0,
            len: 0,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_full(&self) -> bool {
        self.len == self.capacity
    }

    /// Push a transition, overwriting the oldest entry when full.
    pub fn push(&mut self, transition: Transition) {
        self.slots[self.head] = Some(transition);
        self.head = (self.head + 1) % self.capacity;
        if self.len < self.capacity {
            self.len += 1;
        }
    }

    /// Snapshot stored transitions in insertion order (oldest first).
    pub fn snapshot(&self) -> Vec<Transition> {
        if self.len == 0 {
            return Vec::new();
        }
        let start = if self.len == self.capacity {
            self.head
        } else {
            0
        };
        (0..self.len)
            .filter_map(|i| {
                let idx = (start + i) % self.capacity;
                self.slots[idx].clone()
            })
            .collect()
    }

    /// Store the latest flattened observation window without an action (prefill stub).
    pub fn push_observation_window(&mut self, window: &[f32]) {
        self.push(Transition {
            observation: window.to_vec(),
            action: Action::Hold,
            reward: 0.0,
            done: false,
        });
    }

    /// Store a full transition from an observation window and action.
    pub fn push_step(&mut self, observation: Vec<f32>, action: Action, reward: f32, done: bool) {
        self.push(Transition {
            observation,
            action,
            reward,
            done,
        });
    }

    /// N-step returns over the FIFO ring, segmented by `done`.
    ///
    /// Endpoint Replay (RLC 2026) and PTR-PPO keep temporal chains instead of
    /// isolated 1-step TD targets. This is the cheap local form: walk the
    /// existing snapshot and bootstrap `n` steps or until episode end.
    pub fn n_step_returns(&self, n: usize, gamma: f32) -> Vec<(Transition, f32)> {
        let snap = self.snapshot();
        n_step_returns(&snap, n.max(1), gamma)
    }

    /// Freshness-aware sample from the FIFO ring (newest age = 0).
    ///
    /// Why this, not classic PER / Reverb / LAP:
    /// - Schaul PER and LAP/PAL assume off-policy Q-learning with a large
    ///   uniform-or-TD-error buffer. This stack trains on-policy WoLF-PPO.
    /// - FreshPER (2026) showed undecayed PER lets stale high-priority
    ///   trajectories dominate once the policy drifts; they multiply priority
    ///   by `exp(-age/τ)`. HP3O / DyJR keep a short FIFO so reuse stays near
    ///   on-policy. Reverb is a distributed service we do not need locally.
    /// - Sampling here is `p_i ∝ exp(-age/τ)` over the existing ring. No
    ///   sum-tree, no importance-sampling ratios (PPO already clips).
    pub fn sample_fresh(&self, k: usize, tau: f32, rng_state: &mut u64) -> Vec<Transition> {
        let snap = self.snapshot();
        sample_fresh(&snap, k, tau, rng_state)
    }
}

/// N-step discounted returns for a chronological transition slice.
pub fn n_step_returns(steps: &[Transition], n: usize, gamma: f32) -> Vec<(Transition, f32)> {
    let n = n.max(1);
    let mut out = Vec::with_capacity(steps.len());
    for i in 0..steps.len() {
        let mut acc = 0.0_f32;
        let mut discount = 1.0_f32;
        for step in steps.iter().skip(i).take(n) {
            acc += discount * step.reward;
            if step.done {
                break;
            }
            discount *= gamma;
        }
        out.push((steps[i].clone(), acc));
    }
    out
}

/// Age-decayed sample; `steps` is oldest-first (age = len-1-i).
pub fn sample_fresh(
    steps: &[Transition],
    k: usize,
    tau: f32,
    rng_state: &mut u64,
) -> Vec<Transition> {
    if steps.is_empty() || k == 0 {
        return Vec::new();
    }
    let tau = if tau <= 0.0 { 1.0 } else { tau };
    let len = steps.len();
    let weights: Vec<f32> = (0..len)
        .map(|i| {
            let age = (len - 1 - i) as f32;
            (-age / tau).exp()
        })
        .collect();
    let total: f32 = weights.iter().sum();
    let mut out = Vec::with_capacity(k.min(len));
    for _ in 0..k {
        let pick = next_unit(rng_state) * total;
        let mut acc = 0.0;
        let mut idx = len - 1;
        for (i, w) in weights.iter().enumerate() {
            acc += *w;
            if acc >= pick {
                idx = i;
                break;
            }
        }
        out.push(steps[idx].clone());
    }
    out
}

fn next_unit(state: &mut u64) -> f32 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
    (*state >> 32) as f32 / u32::MAX as f32
}

/// Uniform `[0.0, 1.0)` draw from an LCG state (full 32-bit upper half).
fn next_unit_f64(state: &mut u64) -> f64 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
    ((*state >> 32) as f64) / ((u32::MAX as f64) + 1.0)
}

/// Convenience helper: ring buffer of raw feature vectors from stream frames.
#[derive(Debug, Clone)]
pub struct FeatureRingBuffer {
    capacity: usize,
    frames: Vec<Option<crate::observation::FeatureVector>>,
    head: usize,
    len: usize,
}

impl FeatureRingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            frames: (0..capacity).map(|_| None).collect(),
            head: 0,
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn push(&mut self, frame: crate::observation::FeatureVector) {
        self.frames[self.head] = Some(frame);
        self.head = (self.head + 1) % self.capacity;
        if self.len < self.capacity {
            self.len += 1;
        }
    }

    pub fn snapshot(&self) -> Vec<crate::observation::FeatureVector> {
        if self.len == 0 {
            return Vec::new();
        }
        let start = if self.len == self.capacity {
            self.head
        } else {
            0
        };
        (0..self.len)
            .filter_map(|i| {
                let idx = (start + i) % self.capacity;
                self.frames[idx].clone()
            })
            .collect()
    }
}

/// One contiguous tick slice loaded from ClickHouse (or synthetic generator)
/// with replay metadata (tags, sampling weight, benchmark flag).
#[derive(Debug, Clone)]
pub struct TaggedTickSlice {
    pub slice_id: String,
    pub symbol: String,
    pub tags: Vec<String>,
    pub weight: f64,
    pub is_benchmark: bool,
    pub notes: String,
    pub tape: TickTape,
}

impl TaggedTickSlice {
    pub fn new(slice_id: impl Into<String>, symbol: impl Into<String>, tape: TickTape) -> Self {
        Self {
            slice_id: slice_id.into(),
            symbol: symbol.into().trim().to_ascii_uppercase(),
            tags: Vec::new(),
            weight: 1.0,
            is_benchmark: false,
            notes: String::new(),
            tape,
        }
    }

    pub fn with_tags<I, S>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.tags = normalize_tags(tags);
        if self.has_tag(TAG_BENCHMARK) {
            self.is_benchmark = true;
        }
        self
    }

    pub fn with_weight(mut self, weight: f64) -> Self {
        self.weight = if weight.is_finite() && weight > 0.0 {
            weight
        } else {
            1.0
        };
        self
    }

    pub fn with_benchmark(mut self, is_benchmark: bool) -> Self {
        self.is_benchmark = is_benchmark;
        if is_benchmark && !self.has_tag(TAG_BENCHMARK) {
            self.tags.push(TAG_BENCHMARK.into());
            self.tags = normalize_tags(&self.tags);
        }
        self
    }

    pub fn with_notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = notes.into();
        self
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        let needle = tag.trim().to_ascii_lowercase();
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(&needle))
    }

    pub fn has_any_tag(&self, tags: &[String]) -> bool {
        tags.iter().any(|t| self.has_tag(t))
    }
}

/// Controls how [`TickSliceReplayBuffer`] filters, weights, and holds out tagged slices.
#[derive(Debug, Clone, PartialEq)]
pub struct SliceSamplingPolicy {
    /// Per-tag sampling multipliers (e.g. `"black-swan" => 3.0`).
    pub tag_weights: BTreeMap<String, f64>,
    /// If non-empty, only slices matching at least one tag are sampled for training.
    pub required_tags: Vec<String>,
    /// Tags that classify a slice as a benchmark (in addition to `is_benchmark == true`).
    pub benchmark_tags: Vec<String>,
    /// When `false` (default), benchmark slices are held out of training updates.
    pub train_on_benchmarks: bool,
    /// When `true` (default), normalize per-slice sampling weight by the number of
    /// training slices sharing the same `symbol` so high-session pairs cannot drown
    /// out quieter pairs while still honoring tag multipliers.
    pub balance_by_symbol: bool,
    /// Rank-transform exponent for TD-error priorities (`p_rank ∝ 1 / rank^alpha`).
    /// Default `0.5` (TRACED / PLR). Rank mix is applied on top of tag/symbol weights.
    pub rank_alpha: f64,
    /// Exploration-floor mix `p = (1-d)*p_rank + d*p_explore`. Default `0.25`
    /// (arXiv:2611.08787) so every train slice keeps probability > 0.
    pub priority_mix_d: f64,
    /// EMA coefficient for per-slice positive TD-error / value-loss (`0.1..0.3`).
    pub priority_ema_tau: f64,
    /// Small positive prior used for never-updated train slices so they are not
    /// starved before the first `update_priority` call.
    pub priority_prior: f64,
}

/// Default rank-transform exponent (`p ∝ 1 / rank^alpha`).
pub const DEFAULT_RANK_ALPHA: f64 = 0.5;
/// Default mix of rank vs tag/symbol exploration (`d` in `(1-d)*p_rank + d*p_explore`).
pub const DEFAULT_PRIORITY_MIX_D: f64 = 0.25;
/// Default EMA tau for per-slice positive TD-error.
pub const DEFAULT_PRIORITY_EMA_TAU: f64 = 0.2;
/// Small positive EMA prior for unseen train slices.
pub const DEFAULT_PRIORITY_PRIOR: f64 = 1.0e-3;

impl Default for SliceSamplingPolicy {
    fn default() -> Self {
        Self {
            tag_weights: BTreeMap::new(),
            required_tags: Vec::new(),
            benchmark_tags: vec![TAG_BENCHMARK.into()],
            train_on_benchmarks: false,
            balance_by_symbol: true,
            rank_alpha: DEFAULT_RANK_ALPHA,
            priority_mix_d: DEFAULT_PRIORITY_MIX_D,
            priority_ema_tau: DEFAULT_PRIORITY_EMA_TAU,
            priority_prior: DEFAULT_PRIORITY_PRIOR,
        }
    }
}

/// Parse `"black-swan:3.0,live:1.5"` or `"black-swan=3.0"` into normalized tag weights.
pub fn parse_tag_weights(raw: &str) -> BTreeMap<String, f64> {
    let mut map = BTreeMap::new();
    for entry in raw.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let pair = entry.split_once(':').or_else(|| entry.split_once('='));
        if let Some((k, v)) = pair {
            let tag = k.trim().to_ascii_lowercase();
            if tag.is_empty() {
                continue;
            }
            if let Ok(weight) = v.trim().parse::<f64>() {
                if weight.is_finite() && weight > 0.0 {
                    map.insert(tag, weight);
                }
            }
        }
    }
    map
}

/// Serializable overview of the loaded ClickHouse replay buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayBufferSummary {
    pub total_slices: usize,
    pub train_slices: usize,
    pub benchmark_slices: usize,
    pub total_ticks: usize,
    pub tag_counts: BTreeMap<String, usize>,
    pub symbol_counts: BTreeMap<String, usize>,
    pub benchmark_ids: Vec<String>,
}

/// Deterministic policy evaluation result on one tagged benchmark slice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SliceBenchmarkResult {
    pub slice_id: String,
    pub symbol: String,
    pub tags: Vec<String>,
    pub ticks: usize,
    pub mean_action_reward: f32,
    pub hold_reward: f32,
    pub excess_reward: f32,
    pub mean_abs_inventory: f32,
    /// Signed mean inventory (`mean_q`) persisted in `progress.json`.
    #[serde(default)]
    pub mean_inventory: f32,
    /// Inventory path length `sum(|Δq|)` over the eval episode.
    #[serde(default)]
    pub turnover: f32,
    pub trades: usize,
    pub max_drawdown: f32,
    /// Per-slice composite: `excess + 0.5 * min(0, excess)`.
    #[serde(default)]
    pub bench_score: f32,
}

/// Per-slice composite used for held-out selection diagnostics.
///
/// Same shape as the run-level score, applied to one slice's excess reward:
/// `excess_reward + 0.5 * min(0, excess_reward)`.
pub fn slice_bench_score(excess_reward: f32) -> f32 {
    if !excess_reward.is_finite() {
        return 0.0;
    }
    excess_reward + 0.5 * excess_reward.min(0.0)
}

/// Preferred blue-chip symbols for calm live held-out benches.
pub const LIVE_BENCH_CALM_SYMBOLS: &[&str] =
    &["BTCUSDT", "ETHUSDT", "BTCUSDC", "BTCFDUSD", "ETHBTC"];

/// Default number of calm live Binance slices to hold out (split across evolve + holdout).
pub const DEFAULT_LIVE_BENCH_CALM: usize = 2;
/// Default number of volatile / high-spread live Binance slices to hold out (split across evolve + holdout).
pub const DEFAULT_LIVE_BENCH_VOLATILE: usize = 2;

/// ClickHouse-fed, tag-aware replay buffer of tick slices.
///
/// Supports oversampling rare tail regimes (e.g. `black-swan`, `flash-crash`)
/// during GPU training while keeping `benchmark` slices cleanly separated for
/// repeatable held-out evaluation.
///
/// Sampling mix (WP-241 / PLR): when per-slice EMA TD-error is heterogeneous,
/// `p_i = (1-d) * p_rank_i + d * p_explore_i` with `p_rank ∝ 1/rank^alpha`
/// (highest error = rank 1) and `p_explore` the existing tag × symbol-balance
/// weights. Tied / unseen priorities fall back to `p_explore` so tag tests stay
/// intact until the first informative `update_priority`.
#[derive(Debug, Clone)]
pub struct TickSliceReplayBuffer {
    policy: SliceSamplingPolicy,
    slices: Vec<TaggedTickSlice>,
    /// Stored EMA of `max(td_error, 0)` keyed by train `slice_id`. Benchmark /
    /// evolve / holdout ids are never inserted.
    priorities: RefCell<BTreeMap<String, f64>>,
}

impl Default for TickSliceReplayBuffer {
    fn default() -> Self {
        Self::new(SliceSamplingPolicy::default())
    }
}

impl TickSliceReplayBuffer {
    pub fn new(policy: SliceSamplingPolicy) -> Self {
        Self {
            policy,
            slices: Vec::new(),
            priorities: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn policy(&self) -> &SliceSamplingPolicy {
        &self.policy
    }

    pub fn is_empty(&self) -> bool {
        self.slices.is_empty()
    }

    pub fn len(&self) -> usize {
        self.slices.len()
    }

    pub fn slices(&self) -> &[TaggedTickSlice] {
        &self.slices
    }

    /// Add or replace a slice by `slice_id`. Empty tapes are ignored.
    pub fn push(&mut self, mut slice: TaggedTickSlice) {
        if slice.tape.is_empty() {
            return;
        }
        slice.tags = normalize_tags(&slice.tags);
        if slice.is_benchmark && !slice.has_tag(TAG_BENCHMARK) {
            slice.tags.push(TAG_BENCHMARK.into());
            slice.tags = normalize_tags(&slice.tags);
        }
        if let Some(existing) = self
            .slices
            .iter_mut()
            .find(|s| s.slice_id == slice.slice_id)
        {
            *existing = slice;
        } else {
            self.slices.push(slice);
        }
    }

    pub fn is_benchmark_slice(&self, slice: &TaggedTickSlice) -> bool {
        slice.is_benchmark
            || slice.has_tag(TAG_BENCHMARK_EVOLVE)
            || slice.has_tag(TAG_BENCHMARK_HOLDOUT)
            || (!self.policy.benchmark_tags.is_empty()
                && slice.has_any_tag(&self.policy.benchmark_tags))
    }

    /// Slices eligible for training rollouts under [`SliceSamplingPolicy`].
    pub fn train_slices(&self) -> Vec<&TaggedTickSlice> {
        self.slices
            .iter()
            .filter(|s| {
                if !self.policy.train_on_benchmarks && self.is_benchmark_slice(s) {
                    return false;
                }
                if !self.policy.required_tags.is_empty()
                    && !s.has_any_tag(&self.policy.required_tags)
                {
                    return false;
                }
                true
            })
            .collect()
    }

    /// Held-out / tagged benchmark slices for repeatable evaluation.
    pub fn benchmark_slices(&self) -> Vec<&TaggedTickSlice> {
        self.slices
            .iter()
            .filter(|s| self.is_benchmark_slice(s))
            .collect()
    }

    /// Benchmark slices assigned to the `benchmark-evolve` partition (used for
    /// checkpoint selection `best.safetensors` and iterative SIM edits).
    ///
    /// Strictly disjoint from [`Self::holdout_benchmark_slices`]. Any benchmark
    /// slice not carrying `benchmark-holdout` belongs to `evolve`.
    pub fn evolve_benchmark_slices(&self) -> Vec<&TaggedTickSlice> {
        self.slices
            .iter()
            .filter(|s| self.is_benchmark_slice(s) && !s.has_tag(TAG_BENCHMARK_HOLDOUT))
            .collect()
    }

    /// Frozen `benchmark-holdout` slices evaluated at run end ONLY (never used
    /// to select `best.safetensors` or tune hyperparameters; arXiv:2611.18856 §3.1).
    pub fn holdout_benchmark_slices(&self) -> Vec<&TaggedTickSlice> {
        self.slices
            .iter()
            .filter(|s| self.is_benchmark_slice(s) && s.has_tag(TAG_BENCHMARK_HOLDOUT))
            .collect()
    }

    /// Effective sampling weight = `slice.weight * max_matching_tag_multiplier`.
    pub fn effective_weight(&self, slice: &TaggedTickSlice) -> f64 {
        let base = if slice.weight.is_finite() && slice.weight > 0.0 {
            slice.weight
        } else {
            1.0
        };
        let tag_mult = slice
            .tags
            .iter()
            .filter_map(|t| self.policy.tag_weights.get(t).copied())
            .filter(|w| w.is_finite() && *w > 0.0)
            .fold(1.0_f64, f64::max);
        base * tag_mult
    }

    /// Stored EMA for `slice_id`, or `None` if `update_priority` never recorded it.
    ///
    /// Benchmark / evolve / holdout ids are never stored.
    pub fn stored_priority(&self, slice_id: &str) -> Option<f64> {
        self.priorities.borrow().get(slice_id).copied()
    }

    /// EMA used for ranking: stored value, else the small positive prior.
    pub fn priority_ema(&self, slice_id: &str) -> f64 {
        self.stored_priority(slice_id)
            .unwrap_or(self.clamped_priority_prior())
    }

    /// Record a positive TD-error / value-loss into the per-slice EMA.
    ///
    /// No-ops (and never inserts) when `slice_id` is missing or is a held-out
    /// benchmark / evolve / holdout slice (`train_on_benchmarks=false`).
    pub fn update_priority(&self, slice_id: &str, td_error: f64) {
        let Some(slice) = self.slices.iter().find(|s| s.slice_id == slice_id) else {
            return;
        };
        if !self.policy.train_on_benchmarks && self.is_benchmark_slice(slice) {
            return;
        }
        if !td_error.is_finite() {
            return;
        }
        let td = td_error.max(0.0);
        let tau = self.clamped_priority_ema_tau();
        let prior = self.clamped_priority_prior();
        let mut map = self.priorities.borrow_mut();
        let ema = map.get(slice_id).copied().unwrap_or(prior);
        let next = (1.0 - tau) * ema + tau * td;
        if next.is_finite() {
            map.insert(slice_id.to_string(), next);
        }
    }

    /// Sample one training slice mixed from rank(TD-error) and tag/symbol weights.
    ///
    /// `p_explore` is [`Self::effective_weight`] with optional `balance_by_symbol`.
    /// When stored EMAs are tied (including all-unseen), rank is uninformative and
    /// sampling falls back to `p_explore` so tag/symbol tests keep their ratios.
    pub fn sample_train(&self, rng_state: &mut u64) -> Option<&TaggedTickSlice> {
        let pool = self.train_slices();
        if pool.is_empty() {
            return None;
        }
        let explore = self.explore_weights(&pool);
        let mix_d = self.effective_mix_d(&pool);
        let weights = if mix_d >= 1.0 - 1e-15 {
            explore
        } else {
            let rank = self.rank_weights(&pool);
            let p_explore = normalize_weights(&explore);
            let p_rank = normalize_weights(&rank);
            let d = mix_d.clamp(0.0, 1.0);
            p_explore
                .iter()
                .zip(p_rank.iter())
                .map(|(e, r)| (1.0 - d) * r + d * e)
                .collect()
        };
        weighted_pick(&pool, &weights, rng_state)
    }

    /// Sample a training slice and carve a contiguous sub-window of `window_len`
    /// ticks so long ClickHouse histories yield diverse episodes.
    pub fn sample_train_window(
        &self,
        window_len: usize,
        rng_state: &mut u64,
    ) -> Option<(&TaggedTickSlice, TickTape)> {
        let slice = self.sample_train(rng_state)?;
        let len = slice.tape.len();
        if window_len == 0 || len <= window_len {
            let mut tape = slice.tape.clone();
            tape.reset();
            return Some((slice, tape));
        }
        let max_start = len - window_len;
        let u = next_unit_f64(rng_state);
        let start = (u * ((max_start + 1) as f64))
            .floor()
            .clamp(0.0, max_start as f64) as usize;
        let sub = slice.tape.rows[start..start + window_len].to_vec();
        Some((slice, TickTape::new(sub)))
    }

    /// Stable SHA-256 over all loaded slices (IDs, tags, weights, and tick hashes).
    pub fn data_window_hash(&self) -> String {
        let mut ordered: Vec<&TaggedTickSlice> = self.slices.iter().collect();
        ordered.sort_by(|a, b| a.slice_id.cmp(&b.slice_id));
        let mut bytes = Vec::new();
        for s in ordered {
            bytes.extend_from_slice(s.slice_id.as_bytes());
            bytes.push(b'|');
            bytes.extend_from_slice(s.symbol.as_bytes());
            bytes.push(b'|');
            for tag in &s.tags {
                bytes.extend_from_slice(tag.as_bytes());
                bytes.push(b',');
            }
            bytes.push(b'|');
            bytes.extend_from_slice(s.tape.window_hash().as_bytes());
            bytes.push(b'\n');
        }
        crate::fingerprint::hash_bytes(&bytes)
    }

    pub fn summary(&self) -> ReplayBufferSummary {
        let mut tag_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut symbol_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut total_ticks = 0usize;
        for s in &self.slices {
            total_ticks += s.tape.len();
            *symbol_counts.entry(s.symbol.clone()).or_insert(0) += 1;
            for tag in &s.tags {
                *tag_counts.entry(tag.clone()).or_insert(0) += 1;
            }
        }
        let mut benchmark_ids: Vec<String> = self
            .benchmark_slices()
            .iter()
            .map(|s| s.slice_id.clone())
            .collect();
        benchmark_ids.sort();
        ReplayBufferSummary {
            total_slices: self.slices.len(),
            train_slices: self.train_slices().len(),
            benchmark_slices: benchmark_ids.len(),
            total_ticks,
            tag_counts,
            symbol_counts,
            benchmark_ids,
        }
    }

    fn clamped_rank_alpha(&self) -> f64 {
        let a = self.policy.rank_alpha;
        if a.is_finite() && a > 0.0 {
            a
        } else {
            DEFAULT_RANK_ALPHA
        }
    }

    fn clamped_priority_mix_d(&self) -> f64 {
        let d = self.policy.priority_mix_d;
        if d.is_finite() {
            d.clamp(0.0, 1.0)
        } else {
            DEFAULT_PRIORITY_MIX_D
        }
    }

    fn clamped_priority_ema_tau(&self) -> f64 {
        let tau = self.policy.priority_ema_tau;
        if tau.is_finite() {
            tau.clamp(0.0, 1.0)
        } else {
            DEFAULT_PRIORITY_EMA_TAU
        }
    }

    fn clamped_priority_prior(&self) -> f64 {
        let p = self.policy.priority_prior;
        if p.is_finite() && p > 0.0 {
            p
        } else {
            DEFAULT_PRIORITY_PRIOR
        }
    }

    fn priorities_heterogeneous(&self, pool: &[&TaggedTickSlice]) -> bool {
        if pool.len() < 2 {
            return false;
        }
        let first = self.priority_ema(&pool[0].slice_id);
        pool.iter()
            .any(|s| (self.priority_ema(&s.slice_id) - first).abs() > 1e-12)
    }

    fn effective_mix_d(&self, pool: &[&TaggedTickSlice]) -> f64 {
        if self.priorities_heterogeneous(pool) {
            self.clamped_priority_mix_d()
        } else {
            1.0
        }
    }

    /// Tag × optional symbol-balance weights (`p_explore` before normalization).
    fn explore_weights(&self, pool: &[&TaggedTickSlice]) -> Vec<f64> {
        let symbol_counts: BTreeMap<&str, usize> = if self.policy.balance_by_symbol {
            let mut counts = BTreeMap::new();
            for s in pool {
                *counts.entry(s.symbol.as_str()).or_insert(0) += 1;
            }
            counts
        } else {
            BTreeMap::new()
        };
        pool.iter()
            .map(|s| {
                let w = self.effective_weight(s);
                if self.policy.balance_by_symbol {
                    let denom = symbol_counts
                        .get(s.symbol.as_str())
                        .copied()
                        .unwrap_or(1)
                        .max(1) as f64;
                    w / denom
                } else {
                    w
                }
            })
            .collect()
    }

    /// Rank-transformed weights `1 / rank^alpha` (highest EMA = rank 1).
    ///
    /// Dense ranks for ties so a 1000× raw-TD outlier still shares the
    /// rank-1 bucket with any equal EMA and cannot monopolize the draw.
    fn rank_weights(&self, pool: &[&TaggedTickSlice]) -> Vec<f64> {
        let alpha = self.clamped_rank_alpha();
        let emas: Vec<f64> = pool
            .iter()
            .map(|s| self.priority_ema(&s.slice_id))
            .collect();
        let mut order: Vec<usize> = (0..pool.len()).collect();
        order.sort_by(|&i, &j| {
            emas[j]
                .partial_cmp(&emas[i])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| pool[i].slice_id.cmp(&pool[j].slice_id))
        });
        let mut ranks = vec![1.0_f64; pool.len()];
        let mut dense_rank = 1usize;
        for (k, &idx) in order.iter().enumerate() {
            if k > 0 {
                let prev = order[k - 1];
                if (emas[idx] - emas[prev]).abs() > 1e-12 {
                    dense_rank += 1;
                }
            }
            ranks[idx] = dense_rank as f64;
        }
        ranks.iter().map(|r| 1.0 / r.powf(alpha)).collect()
    }
}

fn normalize_weights(weights: &[f64]) -> Vec<f64> {
    let total: f64 = weights.iter().copied().sum();
    if total <= 0.0 || !total.is_finite() {
        let n = weights.len().max(1) as f64;
        return vec![1.0 / n; weights.len()];
    }
    weights.iter().map(|w| w / total).collect()
}

fn weighted_pick<'a>(
    pool: &[&'a TaggedTickSlice],
    weights: &[f64],
    rng_state: &mut u64,
) -> Option<&'a TaggedTickSlice> {
    let total: f64 = weights.iter().copied().sum();
    if total <= 0.0 || !total.is_finite() {
        return pool.first().copied();
    }
    let pick = next_unit_f64(rng_state) * total;
    let mut acc = 0.0;
    for (slice, w) in pool.iter().zip(weights.iter()) {
        acc += *w;
        if acc >= pick {
            return Some(*slice);
        }
    }
    pool.last().copied()
}

/// Build a ClickHouse [`ReplaySlice`] from an in-memory tagged tape (for upserts).
pub fn replay_slice_from_tagged(slice: &TaggedTickSlice) -> ReplaySlice {
    let start = slice.tape.rows.first().map(|r| r.ts_ms).unwrap_or(0);
    let end = slice.tape.rows.last().map(|r| r.ts_ms).unwrap_or(0);
    let session = slice
        .tape
        .rows
        .first()
        .map(|r| r.session_id.clone())
        .unwrap_or_default();
    ReplaySlice::new(slice.slice_id.clone(), slice.symbol.clone())
        .with_session(session)
        .with_window(start, end)
        .with_tags(slice.tags.clone())
        .with_weight(slice.weight)
        .with_benchmark(slice.is_benchmark)
        .with_notes(slice.notes.clone())
}

#[derive(Clone, Copy)]
struct TapeRegimeScore {
    mean_spread_bps: f64,
    median_spread_bps: f64,
    realized_move_bps: f64,
}

fn is_synth_usdt(symbol: &str) -> bool {
    symbol.eq_ignore_ascii_case("SYNTHUSDT")
}

fn is_preferred_calm_symbol(symbol: &str) -> bool {
    LIVE_BENCH_CALM_SYMBOLS
        .iter()
        .any(|s| symbol.eq_ignore_ascii_case(s))
}

fn is_stablecoin_pair(symbol: &str) -> bool {
    const STABLES: [&str; 5] = ["USDT", "USDC", "FDUSD", "BUSD", "TUSD"];
    let s = symbol.trim().to_ascii_uppercase();
    for quote in STABLES {
        if let Some(base) = s.strip_suffix(quote) {
            if base.is_empty() {
                return false;
            }
            return STABLES.iter().any(|b| *b == base);
        }
    }
    false
}

fn score_live_tape(tape: &TickTape) -> TapeRegimeScore {
    let mut spreads = Vec::new();
    let mut energy = 0.0_f64;
    let mut prev_mid: Option<f64> = None;
    for row in &tape.rows {
        if row.mid > 0.0 && row.mid.is_finite() {
            let spr = if row.spread.is_finite() && row.spread >= 0.0 {
                (row.spread / row.mid) * 10_000.0
            } else {
                0.0
            };
            spreads.push(spr);
            if let Some(prev) = prev_mid {
                if prev > 0.0 && prev.is_finite() {
                    energy += ((row.mid - prev) / prev).abs() * 10_000.0;
                }
            }
            prev_mid = Some(row.mid);
        }
    }
    let mean_spread = if spreads.is_empty() {
        f64::INFINITY
    } else {
        spreads.iter().sum::<f64>() / spreads.len() as f64
    };
    let median_spread = if spreads.is_empty() {
        f64::INFINITY
    } else {
        let mut sorted = spreads;
        sorted.sort_by(|a, b| a.total_cmp(b));
        let mid = sorted.len() / 2;
        if sorted.len() % 2 == 0 && mid > 0 {
            (sorted[mid - 1] + sorted[mid]) / 2.0
        } else {
            sorted[mid]
        }
    };
    TapeRegimeScore {
        mean_spread_bps: mean_spread,
        median_spread_bps: median_spread,
        realized_move_bps: energy,
    }
}

fn is_live_held_out_candidate(slice: &TaggedTickSlice) -> bool {
    slice.has_tag(TAG_LIVE)
        && !slice.has_tag(TAG_SIM)
        && !is_synth_usdt(&slice.symbol)
        && slice.tape.len() >= 2
}

fn promote_slice_as_live_bench(slice: &mut TaggedTickSlice, regime: &str) {
    slice.is_benchmark = true;
    slice.tags.push(TAG_BENCHMARK.into());
    slice.tags.push(TAG_LIVE.into());
    slice.tags.push(regime.into());
    slice.tags = normalize_tags(&slice.tags);
    if slice.notes.is_empty() {
        slice.notes = format!("auto-promoted live {regime} held-out benchmark");
    }
}

/// Promote representative live Binance tapes to held-out `benchmark,live,{calm|volatile}` slices.
///
/// Candidates must carry tag `live`, must not carry `sim`, and must not be synthetic
/// `SYNTHUSDT` seed benches. Already-promoted live benches count toward `max_calm` /
/// `max_volatile` so the call is idempotent. Returns newly promoted `slice_id`s.
///
/// Slices stay in the buffer: with `train_on_benchmarks=false` they drop out of
/// [`TickSliceReplayBuffer::train_slices`].
pub fn promote_live_held_out_benchmarks(
    buf: &mut TickSliceReplayBuffer,
    max_calm: usize,
    max_volatile: usize,
) -> Vec<String> {
    let mut candidate_idx: Vec<usize> = (0..buf.slices.len())
        .filter(|&i| is_live_held_out_candidate(&buf.slices[i]))
        .collect();
    candidate_idx.sort_by(|&a, &b| buf.slices[a].slice_id.cmp(&buf.slices[b].slice_id));

    let mut used_calm = 0usize;
    let mut used_vol = 0usize;
    let mut reserved = std::collections::BTreeSet::new();
    for &i in &candidate_idx {
        let slice = &buf.slices[i];
        let already_bench = slice.is_benchmark || slice.has_tag(TAG_BENCHMARK);
        if !already_bench {
            continue;
        }
        reserved.insert(i);
        if slice.has_tag(TAG_CALM) {
            used_calm = used_calm.saturating_add(1);
        } else if slice.has_tag(TAG_VOLATILE) {
            used_vol = used_vol.saturating_add(1);
        }
    }

    let need_calm = max_calm.saturating_sub(used_calm);
    let need_vol = max_volatile.saturating_sub(used_vol);
    if need_calm == 0 && need_vol == 0 {
        return Vec::new();
    }

    struct Cand {
        idx: usize,
        slice_id: String,
        symbol: String,
        score: TapeRegimeScore,
    }
    let available: Vec<Cand> = candidate_idx
        .iter()
        .copied()
        .filter(|i| !reserved.contains(i))
        .map(|idx| Cand {
            idx,
            slice_id: buf.slices[idx].slice_id.clone(),
            symbol: buf.slices[idx].symbol.clone(),
            score: score_live_tape(&buf.slices[idx].tape),
        })
        .collect();

    let mut preferred: Vec<&Cand> = available
        .iter()
        .filter(|c| is_preferred_calm_symbol(&c.symbol))
        .collect();
    if preferred.is_empty() {
        preferred = available
            .iter()
            .filter(|c| !is_stablecoin_pair(&c.symbol))
            .collect();
    }
    preferred.sort_by(|a, b| {
        a.score
            .realized_move_bps
            .total_cmp(&b.score.realized_move_bps)
            .then(
                a.score
                    .median_spread_bps
                    .total_cmp(&b.score.median_spread_bps),
            )
            .then(a.score.mean_spread_bps.total_cmp(&b.score.mean_spread_bps))
            .then(a.slice_id.cmp(&b.slice_id))
    });
    let calm_picks: Vec<usize> = preferred.iter().take(need_calm).map(|c| c.idx).collect();
    let calm_set: std::collections::BTreeSet<usize> = calm_picks.iter().copied().collect();

    let mut vol_pool: Vec<&Cand> = available
        .iter()
        .filter(|c| !calm_set.contains(&c.idx) && !is_stablecoin_pair(&c.symbol))
        .collect();
    vol_pool.sort_by(|a, b| {
        let va = a.score.realized_move_bps.max(a.score.mean_spread_bps);
        let vb = b.score.realized_move_bps.max(b.score.mean_spread_bps);
        vb.total_cmp(&va).then(a.slice_id.cmp(&b.slice_id))
    });
    let vol_picks: Vec<usize> = vol_pool.iter().take(need_vol).map(|c| c.idx).collect();

    let mut promoted = Vec::new();
    for idx in calm_picks {
        promote_slice_as_live_bench(&mut buf.slices[idx], TAG_CALM);
        promoted.push(buf.slices[idx].slice_id.clone());
    }
    for idx in vol_picks {
        promote_slice_as_live_bench(&mut buf.slices[idx], TAG_VOLATILE);
        promoted.push(buf.slices[idx].slice_id.clone());
    }
    promoted.sort();
    promoted
}

fn assign_benchmark_partition(slice: &mut TaggedTickSlice, holdout: bool) {
    slice.is_benchmark = true;
    slice.tags.retain(|t| {
        !t.eq_ignore_ascii_case(TAG_BENCHMARK_EVOLVE)
            && !t.eq_ignore_ascii_case(TAG_BENCHMARK_HOLDOUT)
    });
    slice.tags.push(TAG_BENCHMARK.into());
    slice.tags.push(if holdout {
        TAG_BENCHMARK_HOLDOUT.into()
    } else {
        TAG_BENCHMARK_EVOLVE.into()
    });
    slice.tags = normalize_tags(&slice.tags);
}

fn synthetic_regime_key(slice: &TaggedTickSlice) -> &'static str {
    if slice.has_tag("melt-up-squeeze") || slice.slice_id.contains("melt-up") {
        "melt-up-squeeze"
    } else if slice.has_tag("flash-crash") || slice.slice_id.contains("flash-crash") {
        "flash-crash"
    } else if slice.has_tag("liquidity-freeze") || slice.slice_id.contains("liquidity-freeze") {
        "liquidity-freeze"
    } else if slice.has_tag("normal") || slice.slice_id.contains("normal") {
        "normal"
    } else {
        "sim-other"
    }
}

/// Canonical synthetic shock / baseline regimes that frozen holdout must cover
/// (SIM P5 / WP-250). Live-only holdouts do not match these keys.
const CANONICAL_SYNTH_HOLDOUT_REGIMES: [&str; 4] = [
    "melt-up-squeeze",
    "flash-crash",
    "liquidity-freeze",
    "normal",
];

/// True iff `holdout_slices` includes all four canonical synthetic regimes
/// (`melt-up-squeeze`, `flash-crash`, `liquidity-freeze`, `normal`).
///
/// Returns `false` when holdout is only live tapes (the `20261224T053005Z`
/// blind spot: PEPEUSDT volatile + ETHBTC calm, zero synth shocks).
pub fn holdout_covers_synth_regimes<'a>(
    holdout_slices: impl IntoIterator<Item = &'a TaggedTickSlice>,
) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    for slice in holdout_slices {
        seen.insert(synthetic_regime_key(slice));
    }
    CANONICAL_SYNTH_HOLDOUT_REGIMES
        .iter()
        .all(|regime| seen.contains(regime))
}

/// Deterministically partition benchmark slices in `buf` into disjoint
/// `benchmark-evolve` (used to select `best.safetensors`) and frozen
/// `benchmark-holdout` (evaluated at run end ONLY, never for checkpoint
/// selection; WP-238 / arXiv:2611.18856 §3.1).
///
/// Rules (idempotent & deterministic by `slice_id`):
/// - Pre-tagged `benchmark-holdout` slices stay in holdout (takes precedence if
///   both tags are present); pre-tagged `benchmark-evolve` slices stay in evolve.
/// - Unassigned synthetic (`sim`) benchmarks keep one slice per canonical regime
///   (`melt-up-squeeze`, `flash-crash`, `liquidity-freeze`, `normal`) in evolve;
///   any extra synthetic benchmark slice goes to holdout.
/// - Unassigned live (`live` & `!sim`) benchmarks are grouped by regime (`calm`,
///   `volatile`, `other`): when a regime has `>= 2` slices, the first half goes
///   to evolve and the remainder to holdout; when a regime has `1` slice, it goes
///   to holdout so frozen live evaluation is always populated.
///
/// Returns `(evolve_slice_ids, holdout_slice_ids)` sorted lexicographically.
pub fn partition_benchmarks_evolve_holdout(
    buf: &mut TickSliceReplayBuffer,
) -> (Vec<String>, Vec<String>) {
    let mut bench_indices: Vec<usize> = (0..buf.slices.len())
        .filter(|&i| buf.is_benchmark_slice(&buf.slices[i]))
        .collect();
    bench_indices.sort_by(|&a, &b| buf.slices[a].slice_id.cmp(&buf.slices[b].slice_id));

    let mut seen_sim_evolve_regimes = std::collections::BTreeSet::new();
    let mut unassigned_sim: Vec<usize> = Vec::new();
    let mut unassigned_live: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();

    for &idx in &bench_indices {
        let s = &buf.slices[idx];
        let has_holdout = s.has_tag(TAG_BENCHMARK_HOLDOUT);
        let has_evolve = s.has_tag(TAG_BENCHMARK_EVOLVE);
        if has_holdout {
            assign_benchmark_partition(&mut buf.slices[idx], true);
            continue;
        }
        if has_evolve {
            if s.has_tag(TAG_SIM) || is_synth_usdt(&s.symbol) {
                seen_sim_evolve_regimes.insert(synthetic_regime_key(s));
            }
            assign_benchmark_partition(&mut buf.slices[idx], false);
            continue;
        }
        if s.has_tag(TAG_SIM) || is_synth_usdt(&s.symbol) {
            unassigned_sim.push(idx);
        } else {
            let regime = if s.has_tag(TAG_CALM) {
                "calm"
            } else if s.has_tag(TAG_VOLATILE) {
                "volatile"
            } else {
                "other"
            };
            unassigned_live.entry(regime).or_default().push(idx);
        }
    }

    for idx in unassigned_sim {
        let regime = synthetic_regime_key(&buf.slices[idx]);
        let is_holdout = !seen_sim_evolve_regimes.insert(regime);
        assign_benchmark_partition(&mut buf.slices[idx], is_holdout);
    }

    for (_regime, group) in unassigned_live {
        if group.len() == 1 {
            assign_benchmark_partition(&mut buf.slices[group[0]], true);
        } else {
            let evolve_count = group.len() / 2;
            for (pos, idx) in group.into_iter().enumerate() {
                assign_benchmark_partition(&mut buf.slices[idx], pos >= evolve_count);
            }
        }
    }

    let mut evolve_ids: Vec<String> = buf
        .evolve_benchmark_slices()
        .into_iter()
        .map(|s| s.slice_id.clone())
        .collect();
    let mut holdout_ids: Vec<String> = buf
        .holdout_benchmark_slices()
        .into_iter()
        .map(|s| s.slice_id.clone())
        .collect();
    evolve_ids.sort();
    holdout_ids.sort();
    (evolve_ids, holdout_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_buffer_overwrites_oldest() {
        let mut buf = ReplayBuffer::new(2);
        buf.push_step(vec![1.0], Action::Hold, 0.0, false);
        buf.push_step(vec![2.0], Action::Buy, 1.0, false);
        buf.push_step(vec![3.0], Action::Sell, -1.0, true);
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].observation, vec![2.0]);
        assert_eq!(snap[1].observation, vec![3.0]);
        assert!(snap[1].done);
    }

    #[test]
    fn on_policy_buffer_stores_ppo_fields() {
        let mut buf = OnPolicyRolloutBuffer::new();
        buf.push_env_step(vec![1.0, 2.0], Action::Buy, -0.5, 0.1, 0.02, false);
        assert_eq!(buf.len(), 1);
        let step = &buf.steps()[0];
        assert_eq!(step.action, 1);
        assert!((step.log_prob + 0.5).abs() < 1e-9);
        assert!((step.value - 0.1).abs() < 1e-9);
    }

    #[test]
    fn action_index_roundtrip() {
        for action in [Action::Hold, Action::Buy, Action::Sell] {
            assert_eq!(action_from_index(action_index(action)), action);
        }
    }

    #[test]
    fn trajectory_fifo_evicts_oldest_and_ages() {
        let mut replay = TrajectoryReplay::new(2);
        let mut a = OnPolicyRolloutBuffer::new();
        a.push_env_step(vec![1.0], Action::Hold, 0.0, 0.0, 1.0, true);
        replay.push(a.into_trajectory(1.0));
        let mut b = OnPolicyRolloutBuffer::new();
        b.push_env_step(vec![2.0], Action::Buy, 0.0, 0.0, 2.0, true);
        replay.push(b.into_trajectory(2.0));
        let mut c = OnPolicyRolloutBuffer::new();
        c.push_env_step(vec![3.0], Action::Sell, 0.0, 0.0, 0.5, true);
        replay.push(c.into_trajectory(0.5));
        assert_eq!(replay.len(), 2);
        assert_eq!(replay.trajectories()[0].steps[0].observation, vec![2.0]);
        assert_eq!(replay.trajectories()[0].age, 1);
        assert_eq!(replay.trajectories()[1].age, 0);
        assert_eq!(replay.best_return().unwrap().episode_return, 2.0);
        assert_eq!(replay.flatten_steps().len(), 2);
    }

    #[test]
    fn n_step_stops_at_done() {
        let mut buf = ReplayBuffer::new(8);
        buf.push_step(vec![1.0], Action::Hold, 1.0, false);
        buf.push_step(vec![2.0], Action::Buy, 1.0, true);
        buf.push_step(vec![3.0], Action::Sell, 10.0, false);
        let returns = buf.n_step_returns(3, 1.0);
        assert!((returns[0].1 - 2.0).abs() < 1e-5);
        assert!((returns[1].1 - 1.0).abs() < 1e-5);
        assert!((returns[2].1 - 10.0).abs() < 1e-5);
    }

    #[test]
    fn sample_fresh_prefers_newer() {
        let mut buf = ReplayBuffer::new(8);
        buf.push_step(vec![0.0], Action::Hold, 0.0, false);
        buf.push_step(vec![1.0], Action::Buy, 0.0, false);
        let mut rng = 7u64;
        let samples = buf.sample_fresh(64, 0.25, &mut rng);
        let newest = samples
            .iter()
            .filter(|t| t.observation == vec![1.0])
            .count();
        assert!(
            newest > 32,
            "fresh samples should lean newest, got {newest}/64"
        );
    }

    fn make_dummy_tape(prefix: &str, count: usize, mid_base: f64) -> TickTape {
        make_symbol_tape(prefix, "SYNTHUSDT", count, mid_base, 0.1, 1.0)
    }

    fn make_symbol_tape(
        prefix: &str,
        symbol: &str,
        count: usize,
        mid_base: f64,
        mid_step: f64,
        spread: f64,
    ) -> TickTape {
        use crate::ticks::TickRow;
        let half = spread / 2.0;
        let rows = (0..count)
            .map(|i| {
                let mid = mid_base + i as f64 * mid_step;
                TickRow {
                    ts_ms: 1_000 + (i as i64) * 1000,
                    venue: "binance-spot".into(),
                    symbol: symbol.into(),
                    event_kind: "depth".into(),
                    side: "book".into(),
                    price: mid,
                    size: 2.0,
                    bid: mid - half,
                    ask: mid + half,
                    bid_qty: 1.0,
                    ask_qty: 1.0,
                    mid,
                    spread,
                    update_id: i as u64,
                    source: "binance-spot".into(),
                    session_id: prefix.into(),
                }
            })
            .collect();
        TickTape::new(rows)
    }

    #[test]
    fn parse_tag_weights_handles_colon_and_equals() {
        let parsed = parse_tag_weights("black-swan:3.5, LIVE = 2.0, bad:nope, neg:-1");
        assert_eq!(parsed.get("black-swan"), Some(&3.5));
        assert_eq!(parsed.get("live"), Some(&2.0));
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn flash_crash_tag_weight_uses_max_and_holds_out_benchmarks() {
        let policy = SliceSamplingPolicy {
            tag_weights: parse_tag_weights("black-swan:3.0,live:1.5,flash-crash:12.0"),
            required_tags: Vec::new(),
            benchmark_tags: vec!["benchmark".into()],
            train_on_benchmarks: false,
            balance_by_symbol: true,
            ..Default::default()
        };
        let mut buf = TickSliceReplayBuffer::new(policy);
        buf.push(
            TaggedTickSlice::new(
                "nested-crash",
                "SYNTHUSDT",
                make_dummy_tape("nested", 32, 80.0),
            )
            .with_tags(["flash-crash", "black-swan"])
            .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("bs-only", "SYNTHUSDT", make_dummy_tape("bs", 32, 90.0))
                .with_tags(["black-swan"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("live-only", "BTCUSDT", make_dummy_tape("live", 32, 100.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new(
                "bench-crash",
                "SYNTHUSDT",
                make_dummy_tape("bench", 32, 70.0),
            )
            .with_tags(["flash-crash", "black-swan", TAG_BENCHMARK])
            .with_benchmark(true),
        );
        buf.push(
            TaggedTickSlice::new(
                "holdout-crash",
                "SYNTHUSDT",
                make_dummy_tape("holdout", 32, 60.0),
            )
            .with_tags([
                "flash-crash",
                "black-swan",
                TAG_BENCHMARK,
                TAG_BENCHMARK_HOLDOUT,
            ])
            .with_benchmark(true),
        );

        let nested = buf
            .slices()
            .iter()
            .find(|s| s.slice_id == "nested-crash")
            .unwrap();
        let bs_only = buf
            .slices()
            .iter()
            .find(|s| s.slice_id == "bs-only")
            .unwrap();
        let live_only = buf
            .slices()
            .iter()
            .find(|s| s.slice_id == "live-only")
            .unwrap();
        assert!(
            (buf.effective_weight(nested) - 12.0).abs() < 1e-12,
            "nested flash-crash+black-swan must take max()=12.0, got {}",
            buf.effective_weight(nested)
        );
        assert!(
            (buf.effective_weight(bs_only) - 3.0).abs() < 1e-12,
            "black-swan-only must stay 3.0, got {}",
            buf.effective_weight(bs_only)
        );
        assert!(
            (buf.effective_weight(live_only) - 1.5).abs() < 1e-12,
            "live-only must stay 1.5, got {}",
            buf.effective_weight(live_only)
        );

        let train_ids: Vec<&str> = buf
            .train_slices()
            .iter()
            .map(|s| s.slice_id.as_str())
            .collect();
        assert_eq!(train_ids.len(), 3);
        assert!(!train_ids.contains(&"bench-crash"));
        assert!(!train_ids.contains(&"holdout-crash"));

        let mut rng = 42u64;
        for _ in 0..200 {
            let (slice, window) = buf.sample_train_window(16, &mut rng).unwrap();
            assert_ne!(
                slice.slice_id, "bench-crash",
                "held-out flash-crash benchmark must not train"
            );
            assert_ne!(
                slice.slice_id, "holdout-crash",
                "flash-crash benchmark-holdout must not train"
            );
            assert_eq!(window.len(), 16);
        }
    }

    #[test]
    fn slice_replay_buffer_oversamples_black_swan_and_holds_out_benchmarks() {
        let policy = SliceSamplingPolicy {
            tag_weights: parse_tag_weights("black-swan:4.0"),
            required_tags: Vec::new(),
            benchmark_tags: vec!["benchmark".into()],
            train_on_benchmarks: false,
            balance_by_symbol: true,
            ..Default::default()
        };
        let mut buf = TickSliceReplayBuffer::new(policy);
        buf.push(
            TaggedTickSlice::new("normal-1", "SYNTHUSDT", make_dummy_tape("n1", 32, 100.0))
                .with_tags(["recent"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("bs-1", "SYNTHUSDT", make_dummy_tape("bs1", 32, 85.0))
                .with_tags(["black-swan", "flash-crash"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("bench-bs", "SYNTHUSDT", make_dummy_tape("bench", 32, 80.0))
                .with_tags(["black-swan", "benchmark"])
                .with_benchmark(true),
        );

        let summary = buf.summary();
        assert_eq!(summary.total_slices, 3);
        assert_eq!(summary.train_slices, 2);
        assert_eq!(summary.benchmark_slices, 1);
        assert_eq!(summary.benchmark_ids, vec!["bench-bs"]);
        assert_eq!(summary.tag_counts.get("black-swan"), Some(&2));

        let mut rng = 42u64;
        let mut bs_picks = 0usize;
        for _ in 0..200 {
            let (slice, window) = buf.sample_train_window(16, &mut rng).unwrap();
            assert_ne!(
                slice.slice_id, "bench-bs",
                "held-out benchmark must not train"
            );
            assert_eq!(window.len(), 16);
            if slice.slice_id == "bs-1" {
                bs_picks += 1;
            }
        }
        // Expected ~80% (4 / (4+1)) black-swan picks; assert clearly above 50%.
        assert!(
            bs_picks > 130,
            "expected black-swan oversampling, got {bs_picks}/200"
        );
    }

    #[test]
    fn slice_replay_buffer_window_hash_is_deterministic_and_tag_sensitive() {
        let mut a = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
        a.push(
            TaggedTickSlice::new("s1", "BTCUSDT", make_dummy_tape("s1", 10, 100.0))
                .with_tags(["live"]),
        );
        let mut b = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
        b.push(
            TaggedTickSlice::new("s1", "BTCUSDT", make_dummy_tape("s1", 10, 100.0))
                .with_tags(["live"]),
        );
        assert_eq!(a.data_window_hash(), b.data_window_hash());

        let mut c = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
        c.push(
            TaggedTickSlice::new("s1", "BTCUSDT", make_dummy_tape("s1", 10, 100.0))
                .with_tags(["live", "black-swan"]),
        );
        assert_ne!(a.data_window_hash(), c.data_window_hash());
    }

    #[test]
    fn slice_replay_buffer_balances_sampling_across_symbols() {
        let mut buf = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
        for i in 0..10 {
            buf.push(
                TaggedTickSlice::new(
                    format!("btc-{i}"),
                    "BTCUSDT",
                    make_dummy_tape(&format!("btc-{i}"), 16, 50_000.0),
                )
                .with_tags(["live"])
                .with_weight(1.0),
            );
        }
        buf.push(
            TaggedTickSlice::new("paxg-0", "PAXGUSDT", make_dummy_tape("paxg-0", 16, 3700.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );

        let summary = buf.summary();
        assert_eq!(summary.symbol_counts.get("BTCUSDT"), Some(&10));
        assert_eq!(summary.symbol_counts.get("PAXGUSDT"), Some(&1));

        let mut rng = 77u64;
        let mut paxg_picks = 0usize;
        for _ in 0..200 {
            let s = buf.sample_train(&mut rng).unwrap();
            if s.symbol == "PAXGUSDT" {
                paxg_picks += 1;
            }
        }
        // With balance_by_symbol=true, 10 BTC slices and 1 PAXG slice share ~50/50 probability.
        assert!(
            (70..=130).contains(&paxg_picks),
            "expected ~100/200 balanced PAXGUSDT picks, got {paxg_picks}/200"
        );
    }

    #[test]
    fn promote_live_held_out_benchmarks_isolates_calm_and_volatile_from_train() {
        let policy = SliceSamplingPolicy {
            train_on_benchmarks: false,
            ..Default::default()
        };
        let mut buf = TickSliceReplayBuffer::new(policy);
        buf.push(
            TaggedTickSlice::new(
                "live-btc-calm",
                "BTCUSDT",
                make_symbol_tape("btc-calm", "BTCUSDT", 32, 50_000.0, 0.01, 0.5),
            )
            .with_tags([TAG_LIVE]),
        );
        buf.push(
            TaggedTickSlice::new(
                "live-pepe-jump",
                "PEPEUSDT",
                make_symbol_tape("pepe-jump", "PEPEUSDT", 32, 0.00001, 0.000005, 0.000004),
            )
            .with_tags([TAG_LIVE]),
        );
        buf.push(
            TaggedTickSlice::new(
                "bench-synth",
                "SYNTHUSDT",
                make_dummy_tape("bench", 32, 80.0),
            )
            .with_tags([TAG_BENCHMARK, TAG_SIM])
            .with_benchmark(true),
        );
        buf.push(
            TaggedTickSlice::new(
                "live-sol-train",
                "SOLUSDT",
                make_symbol_tape("sol-train", "SOLUSDT", 32, 140.0, 0.05, 0.02),
            )
            .with_tags([TAG_LIVE]),
        );

        let promoted = promote_live_held_out_benchmarks(&mut buf, 1, 1);
        assert_eq!(
            promoted.len(),
            2,
            "expected one calm and one volatile promotion, got {promoted:?}"
        );
        assert!(promoted.contains(&"live-btc-calm".to_string()));
        assert!(promoted.contains(&"live-pepe-jump".to_string()));

        let again = promote_live_held_out_benchmarks(&mut buf, 1, 1);
        assert!(
            again.is_empty(),
            "promotion must be idempotent, got {again:?}"
        );

        let bench_ids: Vec<&str> = buf
            .benchmark_slices()
            .iter()
            .map(|s| s.slice_id.as_str())
            .collect();
        assert!(bench_ids.contains(&"bench-synth"));
        assert!(bench_ids.contains(&"live-btc-calm"));
        assert!(bench_ids.contains(&"live-pepe-jump"));
        assert_eq!(buf.benchmark_slices().len(), 3);

        let btc = buf
            .slices()
            .iter()
            .find(|s| s.slice_id == "live-btc-calm")
            .unwrap();
        assert!(btc.is_benchmark);
        assert!(btc.has_tag(TAG_BENCHMARK));
        assert!(btc.has_tag(TAG_LIVE));
        assert!(btc.has_tag(TAG_CALM));

        let pepe = buf
            .slices()
            .iter()
            .find(|s| s.slice_id == "live-pepe-jump")
            .unwrap();
        assert!(pepe.is_benchmark);
        assert!(pepe.has_tag(TAG_VOLATILE));

        let train_ids: Vec<&str> = buf
            .train_slices()
            .iter()
            .map(|s| s.slice_id.as_str())
            .collect();
        assert!(train_ids.contains(&"live-sol-train"));
        assert!(!train_ids.contains(&"live-btc-calm"));
        assert!(!train_ids.contains(&"live-pepe-jump"));
        assert!(!train_ids.contains(&"bench-synth"));

        let mut rng = 99u64;
        for _ in 0..80 {
            let sampled = buf.sample_train(&mut rng).unwrap();
            assert_ne!(sampled.slice_id, "live-btc-calm");
            assert_ne!(sampled.slice_id, "live-pepe-jump");
            assert_ne!(sampled.slice_id, "bench-synth");
            assert_eq!(sampled.slice_id, "live-sol-train");
        }
    }

    #[test]
    fn promote_live_held_out_benchmarks_is_noop_without_live_slices() {
        let mut buf = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
        buf.push(
            TaggedTickSlice::new(
                "bench-synth",
                "SYNTHUSDT",
                make_dummy_tape("bench", 16, 80.0),
            )
            .with_tags([TAG_BENCHMARK, TAG_SIM])
            .with_benchmark(true),
        );
        let promoted = promote_live_held_out_benchmarks(&mut buf, 1, 1);
        assert!(promoted.is_empty());
        assert_eq!(buf.benchmark_slices().len(), 1);
        assert_eq!(buf.train_slices().len(), 0);
    }

    #[test]
    fn slice_benchmark_result_serde_persists_mean_q_turnover_and_bench_score() {
        let result = SliceBenchmarkResult {
            slice_id: "live-btc-calm".into(),
            symbol: "BTCUSDT".into(),
            tags: vec!["benchmark".into(), "calm".into(), "live".into()],
            ticks: 64,
            mean_action_reward: 1.5,
            hold_reward: 0.5,
            excess_reward: 1.0,
            mean_abs_inventory: 0.25,
            mean_inventory: -0.42,
            turnover: 2.5,
            trades: 8,
            max_drawdown: 3.0,
            bench_score: slice_bench_score(1.0),
        };
        let json = serde_json::to_string(&result).expect("serialize");
        assert!(
            json.contains("mean_inventory"),
            "signed mean_q must serialize: {json}"
        );
        assert!(json.contains("turnover"), "turnover must serialize: {json}");
        assert!(
            json.contains("bench_score"),
            "bench_score must serialize: {json}"
        );
        let back: SliceBenchmarkResult = serde_json::from_str(&json).expect("deserialize");
        assert!((back.mean_inventory + 0.42).abs() < 1e-6);
        assert!((back.turnover - 2.5).abs() < 1e-6);
        assert!((back.bench_score - 1.0).abs() < 1e-6);
        assert!((slice_bench_score(-4.0) + 6.0).abs() < 1e-6);
    }

    #[test]
    fn partition_benchmarks_evolve_holdout_is_disjoint_and_deterministic() {
        let policy = SliceSamplingPolicy {
            train_on_benchmarks: false,
            ..Default::default()
        };
        let mut buf = TickSliceReplayBuffer::new(policy);

        // Training live slice (must stay out of both evolve and holdout).
        buf.push(
            TaggedTickSlice::new(
                "train-sol",
                "SOLUSDT",
                make_dummy_tape("train-sol", 16, 150.0),
            )
            .with_tags(["live"]),
        );
        // 4 canonical synthetic benchmarks + 1 extra synthetic shock benchmark.
        for (id, tag) in [
            (
                "bench-black-swan-melt-up-squeeze-SYNTHUSDT",
                "melt-up-squeeze",
            ),
            ("bench-black-swan-flash-crash-SYNTHUSDT", "flash-crash"),
            (
                "bench-black-swan-liquidity-freeze-SYNTHUSDT",
                "liquidity-freeze",
            ),
            ("bench-normal-baseline-SYNTHUSDT", "normal"),
            (
                "bench-black-swan-flash-crash-extra-SYNTHUSDT",
                "flash-crash",
            ),
        ] {
            buf.push(
                TaggedTickSlice::new(id, "SYNTHUSDT", make_dummy_tape(id, 16, 100.0))
                    .with_tags(["benchmark", "sim", tag])
                    .with_benchmark(true),
            );
        }
        // 2 calm + 2 volatile live benchmarks.
        for (id, sym, regime) in [
            ("live-btc-calm-1", "BTCUSDT", "calm"),
            ("live-eth-calm-2", "ETHUSDT", "calm"),
            ("live-pepe-vol-1", "PEPEUSDT", "volatile"),
            ("live-doge-vol-2", "DOGEUSDT", "volatile"),
        ] {
            buf.push(
                TaggedTickSlice::new(id, sym, make_dummy_tape(id, 16, 100.0))
                    .with_tags(["benchmark", "live", regime])
                    .with_benchmark(true),
            );
        }

        let (evolve1, holdout1) = partition_benchmarks_evolve_holdout(&mut buf);
        let (evolve2, holdout2) = partition_benchmarks_evolve_holdout(&mut buf);
        assert_eq!(evolve1, evolve2, "partitioning must be idempotent");
        assert_eq!(holdout1, holdout2, "partitioning must be idempotent");

        let train_set: std::collections::BTreeSet<_> = buf
            .train_slices()
            .iter()
            .map(|s| s.slice_id.clone())
            .collect();
        let evolve_set: std::collections::BTreeSet<_> = evolve1.iter().cloned().collect();
        let holdout_set: std::collections::BTreeSet<_> = holdout1.iter().cloned().collect();

        assert!(
            train_set.is_disjoint(&evolve_set),
            "train and evolve must not overlap"
        );
        assert!(
            train_set.is_disjoint(&holdout_set),
            "train and holdout must not overlap"
        );
        assert!(
            evolve_set.is_disjoint(&holdout_set),
            "evolve and holdout must not overlap"
        );
        assert_eq!(train_set.len(), 1);
        assert_eq!(
            evolve_set.len(),
            6,
            "4 canonical sim + 1 calm live + 1 volatile live"
        );
        assert_eq!(
            holdout_set.len(),
            3,
            "1 extra sim + 1 calm live + 1 volatile live"
        );
        assert!(evolve_set.contains("bench-black-swan-melt-up-squeeze-SYNTHUSDT"));
        assert!(holdout_set.contains("bench-black-swan-flash-crash-extra-SYNTHUSDT"));
    }

    #[test]
    fn partition_keeps_pretagged_synth_holdouts_when_live_benches_exist() {
        let policy = SliceSamplingPolicy {
            train_on_benchmarks: false,
            ..Default::default()
        };
        let mut buf = TickSliceReplayBuffer::new(policy);

        buf.push(
            TaggedTickSlice::new(
                "train-sol",
                "SOLUSDT",
                make_dummy_tape("train-sol", 16, 150.0),
            )
            .with_tags(["live"]),
        );

        // Evolve benches: tagged benchmark+sim+regime only (no holdout/evolve tag).
        // The partitioner parks the first of each canonical regime in evolve.
        let evolve_synth_ids = [
            "bench-normal-baseline-SYNTHUSDT",
            "bench-black-swan-flash-crash-SYNTHUSDT",
            "bench-black-swan-liquidity-freeze-SYNTHUSDT",
            "bench-black-swan-melt-up-squeeze-SYNTHUSDT",
        ];
        for (id, tag) in [
            ("bench-normal-baseline-SYNTHUSDT", "normal"),
            ("bench-black-swan-flash-crash-SYNTHUSDT", "flash-crash"),
            (
                "bench-black-swan-liquidity-freeze-SYNTHUSDT",
                "liquidity-freeze",
            ),
            (
                "bench-black-swan-melt-up-squeeze-SYNTHUSDT",
                "melt-up-squeeze",
            ),
        ] {
            buf.push(
                TaggedTickSlice::new(id, "SYNTHUSDT", make_dummy_tape(id, 16, 100.0))
                    .with_tags(["benchmark", "sim", tag])
                    .with_benchmark(true),
            );
        }

        // WP-248 frozen holdouts: pre-tagged benchmark + benchmark-holdout + regime + sim.
        let holdout_synth_ids = [
            "bench-normal-baseline-holdout-SYNTHUSDT",
            "bench-black-swan-flash-crash-holdout-SYNTHUSDT",
            "bench-black-swan-liquidity-freeze-holdout-SYNTHUSDT",
            "bench-black-swan-melt-up-squeeze-holdout-SYNTHUSDT",
        ];
        for (id, tag) in [
            ("bench-normal-baseline-holdout-SYNTHUSDT", "normal"),
            (
                "bench-black-swan-flash-crash-holdout-SYNTHUSDT",
                "flash-crash",
            ),
            (
                "bench-black-swan-liquidity-freeze-holdout-SYNTHUSDT",
                "liquidity-freeze",
            ),
            (
                "bench-black-swan-melt-up-squeeze-holdout-SYNTHUSDT",
                "melt-up-squeeze",
            ),
        ] {
            buf.push(
                TaggedTickSlice::new(id, "SYNTHUSDT", make_dummy_tape(id, 16, 100.0))
                    .with_tags(["benchmark", TAG_BENCHMARK_HOLDOUT, tag, "sim"])
                    .with_benchmark(true),
            );
        }

        // Live calm/volatile benches (at least 2 of each) so the partitioner
        // still has a live split while frozen synth holdouts stay holdout.
        for (id, sym, regime) in [
            ("live-ethbtc-calm-1", "ETHBTC", "calm"),
            ("live-btcusdt-calm-2", "BTCUSDT", "calm"),
            ("live-pepe-vol-1", "PEPEUSDT", "volatile"),
            ("live-doge-vol-2", "DOGEUSDT", "volatile"),
        ] {
            buf.push(
                TaggedTickSlice::new(id, sym, make_dummy_tape(id, 16, 100.0))
                    .with_tags(["benchmark", "live", regime])
                    .with_benchmark(true),
            );
        }

        let (evolve_ids, holdout_ids) = partition_benchmarks_evolve_holdout(&mut buf);
        let train_set: std::collections::BTreeSet<_> = buf
            .train_slices()
            .iter()
            .map(|s| s.slice_id.clone())
            .collect();
        let evolve_set: std::collections::BTreeSet<_> = evolve_ids.iter().cloned().collect();
        let holdout_set: std::collections::BTreeSet<_> = holdout_ids.iter().cloned().collect();

        assert!(
            train_set.is_disjoint(&evolve_set),
            "train and evolve must not overlap"
        );
        assert!(
            train_set.is_disjoint(&holdout_set),
            "train and holdout must not overlap"
        );
        assert!(
            evolve_set.is_disjoint(&holdout_set),
            "evolve and holdout must not overlap"
        );

        for id in holdout_synth_ids {
            assert!(
                holdout_set.contains(id),
                "pre-tagged {id} must stay in holdout; holdout={holdout_ids:?}"
            );
            assert!(
                !evolve_set.contains(id),
                "pre-tagged holdout {id} must not move to evolve"
            );
        }
        for id in evolve_synth_ids {
            assert!(
                evolve_set.contains(id),
                "unassigned synth {id} must stay in evolve; evolve={evolve_ids:?}"
            );
            assert!(
                !holdout_set.contains(id),
                "evolve synth {id} must not move to holdout"
            );
        }

        assert!(
            holdout_covers_synth_regimes(buf.holdout_benchmark_slices()),
            "holdout must cover all four canonical synth regimes"
        );
    }

    #[test]
    fn holdout_covers_synth_regimes_false_for_live_only() {
        // 20261224T053005Z holdout was PEPEUSDT volatile + ETHBTC calm only.
        let eth = TaggedTickSlice::new(
            "live-ethbtc-calm",
            "ETHBTC",
            make_dummy_tape("ethbtc", 16, 0.03),
        )
        .with_tags(["benchmark", "live", "calm"])
        .with_benchmark(true);
        let pepe = TaggedTickSlice::new(
            "live-pepe-volatile",
            "PEPEUSDT",
            make_dummy_tape("pepe", 16, 0.00001),
        )
        .with_tags(["benchmark", "live", "volatile"])
        .with_benchmark(true);
        assert!(
            !holdout_covers_synth_regimes([&eth, &pepe]),
            "live-only holdout must not count as covering synth shock regimes"
        );
    }

    fn rank_priority_policy() -> SliceSamplingPolicy {
        SliceSamplingPolicy {
            tag_weights: BTreeMap::new(),
            required_tags: Vec::new(),
            benchmark_tags: vec![TAG_BENCHMARK.into()],
            train_on_benchmarks: false,
            balance_by_symbol: false,
            rank_alpha: DEFAULT_RANK_ALPHA,
            priority_mix_d: DEFAULT_PRIORITY_MIX_D,
            priority_ema_tau: 1.0,
            priority_prior: DEFAULT_PRIORITY_PRIOR,
        }
    }

    #[test]
    fn rank_priority_oversamples_high_td_error_slices() {
        let mut buf = TickSliceReplayBuffer::new(rank_priority_policy());
        buf.push(
            TaggedTickSlice::new("high-td", "SYNTHUSDT", make_dummy_tape("hi", 16, 100.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("low-td", "SYNTHUSDT", make_dummy_tape("lo", 16, 101.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.update_priority("high-td", 10.0);
        buf.update_priority("low-td", 0.1);
        assert!(buf.stored_priority("high-td").unwrap() > buf.stored_priority("low-td").unwrap());

        let mut rng = 1u64;
        let mut high_picks = 0usize;
        for _ in 0..200 {
            let s = buf.sample_train(&mut rng).unwrap();
            if s.slice_id == "high-td" {
                high_picks += 1;
            }
        }
        assert!(
            high_picks > 200 - high_picks,
            "expected high-TD slice sampled more often than low-TD, got {high_picks}/200"
        );
    }

    #[test]
    fn rank_transform_caps_thousand_x_td_outlier() {
        let mut buf = TickSliceReplayBuffer::new(rank_priority_policy());
        buf.push(
            TaggedTickSlice::new("outlier", "SYNTHUSDT", make_dummy_tape("out", 16, 100.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("normal", "SYNTHUSDT", make_dummy_tape("nrm", 16, 101.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.update_priority("outlier", 1000.0);
        buf.update_priority("normal", 1.0);

        let mut rng = 13u64;
        let mut outlier_picks = 0usize;
        for _ in 0..300 {
            let s = buf.sample_train(&mut rng).unwrap();
            if s.slice_id == "outlier" {
                outlier_picks += 1;
            }
        }
        let freq = outlier_picks as f64 / 300.0;
        assert!(
            freq < 0.6,
            "rank transform must cap a 1000× outlier below ~0.6, got {freq:.3} ({outlier_picks}/300)"
        );
        assert!(
            freq > 0.35,
            "outlier should still be preferred vs the normal slice, got {freq:.3}"
        );
    }

    #[test]
    fn uniform_floor_keeps_never_updated_train_slice_in_the_mix() {
        let mut buf = TickSliceReplayBuffer::new(rank_priority_policy());
        buf.push(
            TaggedTickSlice::new("updated", "SYNTHUSDT", make_dummy_tape("up", 16, 100.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("unseen", "SYNTHUSDT", make_dummy_tape("un", 16, 101.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.update_priority("updated", 8.0);
        assert!(buf.stored_priority("unseen").is_none());

        let mut rng = 99u64;
        let mut unseen_picks = 0usize;
        for _ in 0..400 {
            let s = buf.sample_train(&mut rng).unwrap();
            if s.slice_id == "unseen" {
                unseen_picks += 1;
            }
        }
        assert!(
            unseen_picks >= 1,
            "d=0.25 floor must sample the never-updated train slice at least once in 400 draws"
        );
    }

    #[test]
    fn update_priority_ignores_benchmarks_and_sample_train_never_returns_them() {
        let mut buf = TickSliceReplayBuffer::new(rank_priority_policy());
        buf.push(
            TaggedTickSlice::new("train-a", "SYNTHUSDT", make_dummy_tape("tr", 16, 100.0))
                .with_tags(["live"])
                .with_weight(1.0),
        );
        buf.push(
            TaggedTickSlice::new("bench-evolve", "SYNTHUSDT", make_dummy_tape("be", 16, 90.0))
                .with_tags([TAG_BENCHMARK, TAG_BENCHMARK_EVOLVE, "sim"])
                .with_benchmark(true),
        );
        buf.push(
            TaggedTickSlice::new(
                "bench-holdout",
                "SYNTHUSDT",
                make_dummy_tape("bh", 16, 80.0),
            )
            .with_tags([TAG_BENCHMARK, TAG_BENCHMARK_HOLDOUT, "sim"])
            .with_benchmark(true),
        );

        buf.update_priority("bench-evolve", 999.0);
        buf.update_priority("bench-holdout", 999.0);
        buf.update_priority("train-a", 1.0);
        assert!(
            buf.stored_priority("bench-evolve").is_none(),
            "evolve benchmark must not enter the priority map"
        );
        assert!(
            buf.stored_priority("bench-holdout").is_none(),
            "holdout benchmark must not enter the priority map"
        );
        assert!(buf.stored_priority("train-a").is_some());

        let mut rng = 3u64;
        for _ in 0..200 {
            let s = buf.sample_train(&mut rng).unwrap();
            assert_ne!(s.slice_id, "bench-evolve");
            assert_ne!(s.slice_id, "bench-holdout");
            assert_eq!(s.slice_id, "train-a");
        }
    }
}
