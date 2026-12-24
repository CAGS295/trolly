# SOTA RL Research Backlog (`trolly-gym`)

Curated 2024–2026 reinforcement learning ideas assimilated into the autonomous workplan (`WP-239`..`WP-245`) and Self-Improvement Memory (`docs/training-sim.json`).

## Guardrails for autonomous workers

- **One hypothesis per `pop-os` evaluation cycle:** never land two ML/model/loss/curriculum WPs before `origin/trainer/metrics` evaluates and `docs/training-sim.json` backfills the prior `pending` attempt.
- **No activation `LayerNorm` in `TemporalLiquidCell`:** SIM `P1-a2` proved feature/state `LayerNorm` erases calm-vs-shock amplitude and causes sign lock. Use weight-space or output-distribution methods instead.
- **Keep `TROLLY_BENCHMARK_TAGS` / `benchmark-holdout` strictly isolated** from training updates and priority scores.
- **Pre-register falsifiable predictions** in `docs/training-sim.json` (`verdict: "pending"`) on every WP commit, and keep/revert cleanly via SIM Selector if a run regresses vs `incumbent_best`.

---

## Assimilated queue (`WP-239` → `WP-245`)

### 1. `WP-239` — SPO Quadratic Trust-Region Objective + KL Early-Stopping
- **Target SIM problem:** `P3` (`recurrent_bptt_post_peak_oscillation` / `POST_PEAK_COLLAPSE`)
- **Primary sources:**
  - *Simple Policy Optimization (SPO)*, Xie et al. ([arXiv:2401.16025v9](https://arxiv.org/abs/2401.16025), Jul 2025)
  - CleanRL / PufferLib KL early-stopping (`approx_kl > target_kl`)
- **Formula:**
  ```text
  L_SPO = -mean( r * A - (|A| / (2 * eps)) * (r - 1)^2 )
  ```
  Unlike PPO-Clip (zero gradient outside `[1-eps, 1+eps]`), SPO actively pulls out-of-trust-region samples back toward `r = 1`. Pair with per-epoch `approx_kl` early stop (`target_kl ≈ 0.015`).
- **Files:** `crates/trolly-gym/src/train/gaussian.rs`, `crates/trolly-gym/src/ppo/config.rs`, `docs/training-sim.json`.

### 2. `WP-240` — Symlog + Categorical `HL-Gauss` Distributional Critic
- **Target SIM problem:** `P2` (`calm_market_micro_churn_bleed`), `P4` (`shock_sizing_over_damping_paralysis`)
- **Primary sources:**
  - *Start Classifying: Categorical Critics for PPO (`HL-Gauss PPO`)* ([arXiv:2608.02181](https://arxiv.org/abs/2608.02181), Aug 2026)
  - *Reward Scale Robustness for PPO via DreamerV3 Tricks* ([arXiv:2310.17805](https://arxiv.org/abs/2310.17805))
  - *XQC: Well-conditioned Optimization Accelerates Deep RL* ([arXiv:2509.25174](https://arxiv.org/abs/2509.25174), Mar 2026)
  - *SimbaV2* ([arXiv:2502.15280](https://arxiv.org/abs/2502.15280), ICML 2025 Spotlight; [`DAVIAN-Robotics/SimbaV2`](https://github.com/DAVIAN-Robotics/SimbaV2))
  - *Moments Matter* ([arXiv:2601.01803](https://arxiv.org/abs/2601.01803), Jan 2026 — optional skewness/kurtosis diagnostics)
- **Mechanism:** Replace only the critic's scalar `smooth_l1` output with an `m`-bin (`51–65`) softmax head over `symlog(y) = sign(y) * ln(|y| + 1)` support `[-8, +8]`, trained by cross-entropy against Gaussian-smoothed HL-Gauss bin targets (`sigma = 0.75 * bin_width`), decoded via `symexp(sum(p_i * z_i))` for standard GAE. Keeps linear resolution near `±2 bps` calm tapes while compressing `±800 bps` shocks without Hessian blowup. Note: changes critic output shape, so requires a one-shot checkpoint reset (`TROLLY_RESET_GAUSSIAN_CHECKPOINT=1`).
- **Files:** `crates/trolly-gym/src/ppo/rung_liquid.rs`, `crates/trolly-gym/src/train/gaussian.rs`, `docs/training-sim.json`.

### 3. `WP-241` — Rank-Prioritized Regret / Learnability Slice Replay
- **Target SIM problem:** `P1` (`one_sided_inventory_sign_lock`), `P5` (regime imbalance across ClickHouse slices)
- **Primary sources:**
  - *TRACED: Transition-aware Regret Approximation with Co-learnability* ([arXiv:2506.19997v5](https://arxiv.org/abs/2506.19997), 2025/2026)
  - *No Regrets: Sampling for Learnability* ([arXiv:2408.15099](https://arxiv.org/abs/2408.15099))
  - *Training Stability under Adaptive Curricula* ([arXiv:2611.08787](https://arxiv.org/abs/2611.08787), Nov 2026)
- **Mechanism:** Track per-slice EMA positive value-loss / TD-error in `TickSliceReplayBuffer` and sample proportionally to rank-transformed priority (`1 / rank^alpha`) mixed with a uniform/tag exploration floor (`d = 0.25`) to prevent catastrophic forgetting and regret stagnation. Automatically shifts GPU compute onto lagging regimes (`liquidity-freeze`, `flash-crash`, hard live pairs) while respecting symbol balance and strict benchmark isolation.
- **Files:** `crates/trolly-gym/src/replay.rs`, `crates/trolly-gym/src/bin/gpu_train_orchestrator.rs`, `docs/training-sim.json`.

### 4. `WP-242` — Weight-Space Continual Plasticity Regularization (`Parseval` + `L2-Init`)
- **Target SIM problem:** `P3` (`recurrent_bptt_post_peak_oscillation`) & multi-day `--continue` plasticity decay
- **Primary sources:**
  - *Parseval Regularization for Continual RL* ([arXiv:2412.07224](https://arxiv.org/abs/2412.07224))
  - *Forager: Continual Learning with Partial Observability in RL* ([arXiv:2605.01131](https://arxiv.org/abs/2605.01131), Oct 2026)
  - *Plasticity Loss in Deep RL: A Survey* ([arXiv:2411.04832v3](https://arxiv.org/abs/2411.04832), Apr 2026)
- **Mechanism:** Add weight-space Parseval orthogonality (`lambda_p * ||W W^T - s I||_F^2` on hidden dense/recurrent matrices) and/or `L2-Init` (`lambda_0 * ||theta - theta_0||_2^2`) **without** activation `LayerNorm`, keeping recurrent singular values well-conditioned across 128-step BPTT and preserving adaptation across shifting live Binance regimes.
- **Files:** `crates/trolly-gym/src/ppo/rung_liquid.rs`, `crates/trolly-gym/src/train/gaussian.rs`, `docs/training-sim.json`.

### 5. `WP-243` — Pontryagin Co-State Auxiliary Loss + Bang-Off-Bang Deadzone Readout
- **Target SIM problem:** `P2` (`calm_market_micro_churn_bleed`), `P3` (recurrent hidden-state alignment)
- **Primary sources:**
  - *Hidden States as Value Gradients: The Pontryagin Structure of Recurrent Policies* ([arXiv:2605.05373](https://arxiv.org/abs/2605.05373), Sep 2026)
- **Mechanism:**
  1. Auxiliary linear probe supervising actor hidden state `h_t` against detached critic input gradients `grad_{x_t} V(x_t)` (`c_costate = 0.05`).
  2. Differentiable fuel-optimal deadzone (`sign(mu) * relu(|mu| - delta)`) matching the analytical Pontryagin bang-off-bang control law under `L_1` inventory holding cost so calm markets coast at `q = 0` cleanly during both training and inference.
- **Files:** `crates/trolly-gym/src/ppo/rung_liquid.rs`, `crates/trolly-gym/src/train/gaussian.rs`, `docs/training-sim.json`.

### 6. `WP-244` — Parallel-Scan Affine CfC / `minGRU` Challenger + Critic Simplicial Embeddings (`SEM`)
- **Target SIM problem:** GPU update throughput (`T = 128` BPTT bottleneck on RX 7600) + critic regime representation
- **Primary sources:**
  - *Hidden States as Value Gradients* ([arXiv:2605.05373](https://arxiv.org/abs/2605.05373) — affine co-state cells)
  - *RLBenchNet* ([arXiv:2505.15040](https://arxiv.org/abs/2505.15040); [`SafeRL-Lab/RLBenchNet`](https://github.com/SafeRL-Lab/RLBenchNet))
  - *Simplicial Embeddings Improve Sample Efficiency in Actor-Critic Agents* ([arXiv:2510.13704v2](https://arxiv.org/abs/2510.13704), Jun 2026; [`younggyoseo/FastTD3`](https://github.com/younggyoseo/FastTD3))
- **Mechanism:** Add an opt-in `GaussianArchitecture` challenger (`gaussian_affine_cfc`) where `decay_t = exp(-dt_t / tau(x_t))` and drive `c(x_t)` are affine in `h_{t-1}`, enabling log-space associative parallel scan across `T = 128` on GPU (3–4× faster updates while keeping exact `O(1)` step recurrence at live inference), paired with grouped-softmax Simplicial Embeddings (`SEM`) on the critic penultimate layer.
- **Files:** `crates/trolly-gym/src/ppo/rung_liquid.rs`, `crates/trolly-gym/src/ppo/mod.rs`, `crates/trolly-gym/src/train/gaussian.rs`, `docs/training-sim.json`.

### 7. `WP-245` — LOB Potential-Based Shaping & Execution-Latency Augmentation
- **Target SIM problem:** `P2`/`P4` (reward shaping optimality invariance) + sim-to-demo latency transfer (`WP-236`)
- **Primary sources:**
  - *Multi-Level Market Making with Reinforcement Learning* ([arXiv:2608.18195](https://arxiv.org/abs/2608.18195), Aug 2026)
  - *Relaver: Resolving Latency and Inventory Risk in Market Making with RL* ([arXiv:2505.12465](https://arxiv.org/abs/2505.12465), May 2025)
- **Mechanism:**
  1. Optional potential-based shaping `gamma * Phi(s_{t+1}) - Phi(s_t)` so training guidance preserves the exact unshaped optimal PnL policy.
  2. Configurable action-to-fill execution delay (1 tick / 30–100 ms queue) + order hold-time augmentation during replay training so policies transfer robustly to live Binance demo order placement.
- **Files:** `crates/trolly-gym/src/sim/microstructure.rs`, `crates/trolly-gym/src/train/gaussian.rs`, `docs/training-sim.json`.
