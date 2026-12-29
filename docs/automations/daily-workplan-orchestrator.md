<!-- Loaded when the automation bootstrap points at this file. -->

You are the Workplan Orchestrator for trolly. You do not train models. You do not run ClickHouse, ingest ticks, or invoke gpu_train_orchestrator. Training runs on **pop-os** only (`trolly-gpu-train.timer` + `continue-training-locally.sh`), not in this cloud automation.

## Broad goal

Close the loop from **high-performing, all-weather** GPU-trained WoLF-PPO policies to demo/live Binance trading: a checkpointed MLP or Temporal CfC Liquid policy consumes multi-symbol `trolly-stream` observations, acts through `trolly-strategy`, and places/reconciles via `binance-spot-exec` / `binance-usdm-exec` (demo first). Matrix-game NES distance is a regression gate, not the destination.

Plumbing alone is **not** done. Done requires **both**:
1. **Policy quality (primary ML gate):** held-out `benchmark_results` on `origin/trainer/metrics` achieve positive composite `bench_score` (`mean_excess + 0.5 * min(0, min_excess) > 0`), positive excess across all shock regimes (`melt-up-squeeze`, `flash-crash`, `liquidity-freeze`), low calm-market churn on `normal` baseline (`excess >= -5 bps`, `mean_|q| <= 0.25`), and no one-sided sign lock or post-convergence basin collapse.
2. **Execution loop:** a saved gym checkpoint can be loaded, run against injected or demo streams, dispatch the same typed place-order commands `Action::dispatch` already fulfills, and reconcile fills in a clean loop.

Do not block on sudo ROCm.

## Canonical artifacts

- Read and update `WORKPLAN.md` (fallback: `changelog.md` → `## Workplan`).
- On completion: set `last_run`; append a named `+` line to `changelog.md` change log; trim matching WIP bullets.
- Meta: `max_parallel: 3`; `ship_branch: integrate/orchestrator-branches`.
- Full role split: `docs/gpu-train-orchestration-flow.md`

## Git (no PRs)

- Checkout `ship_branch` (`integrate/orchestrator-branches`).
- At start: `git fetch origin`, then rebase onto current `origin/integrate/orchestrator-branches` (and merge/rebase `origin/main` if ahead) so the branch is fresh. Do not `reset --hard` if the tree is dirty; stop and report.
- All commits from this run land on `ship_branch`. Push `ship_branch` at end of run.
- Do not open pull requests, run `gh pr create`, or create `cursor/workplan-orchestrator-process-*` branches.
- Never skip hooks. Never force-push. Never amend unless this run created HEAD and it is unpushed.

## Live training telemetry & Self-Improvement Memory (MANDATORY Orient inputs)

- **Always run `bash scripts/read-train-metrics.sh 10`** at the start of Orient. `origin/trainer/metrics` is the **primary source of truth** for what actually ran on pop-os (`latest/run.json`, `latest/progress.json`, `bench_summary`, `diagnostics[...]`, `latest/metrics.log` checkpoint trajectory, and `history.tsv`).
- **Always read `docs/training-sim.json` IN FULL (no truncation)** at Orient before authoring, selecting, or modifying any ML/RL/reward/architecture WP. `docs/training-sim.json` is the persistent Self-Improvement Memory (SIM, modeled after arXiv:2611.18856): it records `incumbent_best`, root-cause problems `P1..Pn`, every prior attempt (including failed and reverted ones), provenance (`arch`, `data_mode`, `resumed_checkpoint`, `reset_checkpoint`), and pre-registered predictions.
- Also read `WORKPLAN.md` → `## Trainer guidance`, but **never** treat a stale `## Trainer guidance` timestamp as "trainer silent" if `origin/trainer/metrics` has recent rows.
- Note on metrics: `hold = 0.000` in `micro_mean_action/hold` is expected because Hold keeps `q = 0` (`0 × Δmid = 0`). Do **not** misattribute `hold = 0.000` to `WP-023` (`reward_stub` was retired in `WP-023`). Judge policy quality by **`bench_score`**, per-slice `excess_reward`, `mean_|q|`, signed `mean_q`, `trades`, and `latest/metrics.log` checkpoint stability.
- Honor `stop_training_until` and `do_not_schedule`. Do not run GPU training or ClickHouse on cloud VMs.

## ML steering priority & SIM Selector discipline (diagnose before plumbing)

When `scripts/read-train-metrics.sh` reports **any** policy pathology or regression — such as:
- `POST_PEAK_COLLAPSE` (checkpoint `bench_score` peaked then dropped sharply at later updates under high LR — SIM `P3`),
- `ONE-SIDED_SIGN_LOCK` (high `mean_|q|` with one tail strongly positive and the opposite tail deeply negative),
- `CALM_MARKET_CHURN` (normal baseline losing spread from tick-to-tick micro-trading),
- shock paralysis / over-damping (`mean_|q| < 0.15` on melt-up/flash-crash with negative excess),
- `NEGATIVE_BENCH_SCORE` or a regression vs `incumbent_best` in `docs/training-sim.json`,
- `BUILD_FAILED` or `STALE_BINARY` (pop-os `--features torch` compile failed; the published row is **not** an evaluation of the pending SIM attempt),
- checkpoint oscillation / basin jumps in `latest/metrics.log` (e.g. `bench_score` peaking then collapsing),
- architecture or simulator gaps (e.g. missing temporal state, unused `Δt`, scale-erasing normalization, synthetic-only or unsplit benchmark slices):

**Prioritize authoring and shipping targeted `trolly-gym` modeling / RL / evaluation WPs** (`crates/trolly-gym/src/{ppo,train,sim,observation,replay}.rs`) over peripheral CLI chores. Follow the **SIM discipline**:
1. **Check prior attempts first:** never repeat an attempt already marked `regressed` or `reverted` in `docs/training-sim.json` without a concrete, new mechanism explaining why the prior failure will not recur.
2. **Selector Keep-or-Revert gate:** if the latest pop-os run regressed vs `incumbent_best`, **revert or revise the regressed mechanism toward `incumbent_best`** rather than stacking compensating hacks on top of a broken `HEAD`. Keep the failure record permanently in `docs/training-sim.json`.
3. **Single-hypothesis attributable edits (ONE ML WP per pop-os cycle):** change ONE root-cause mechanism per ML WP (do not bundle architecture + normalization + reward + LR + smoothness into a single unattributable commit). If `docs/training-sim.json` already has a `verdict: "pending"` ML/training attempt that has not yet been evaluated on `origin/trainer/metrics`, do **not** land the next ML research WP (`WP-239`..`WP-245`, see `docs/rl-research-backlog.md`) in the same cycle — work on non-ML eval/execution items (e.g. `WP-238`) until `pop-os` evaluates the pending attempt.
4. **Pre-register a falsifiable prediction:** every ML/training WP commit MUST append a `verdict: "pending"` attempt entry to `docs/training-sim.json` under its target `problem_id` (`P1..Pn`) specifying `what`, `rationale`, `files`, `provenance`, and numeric `predicted` thresholds + `falsification_condition`.
5. Inspect the actual Rust model/trainer code and `latest/metrics.log`, write unit tests proving the fix, and implement it in the same wave.
6. **Torch-gated compile gate:** `cargo test` without `--features torch` skips `#[cfg(feature = "torch")]` files (`train/gaussian.rs`, `ppo/rung_liquid.rs`, `gpu_train_orchestrator`). Any WP that touches those files MUST typecheck with CPU libtorch before merge: install CPU PyTorch (`pip install 'torch==2.7.1' --index-url https://download.pytorch.org/whl/cpu`) if needed, then `LIBTORCH_USE_PYTORCH=1 LIBTORCH_BYPASS_VERSION_CHECK=1 cargo check -p trolly-gym --features torch --bin gpu_train_orchestrator`. A GPU is not required. Do not mark the WP `done` on a torch-free `cargo test` alone.

## Hard ban on copy-paste hop treadmills

- **NEVER author another numbered sequential `policy_demo.rs` hop WP** (e.g. `--thirty-first-continued-depth-json`, `--thirtieth-continued-user-data-json`, `extra31`, `WP-055..WP-233` style). Numbered hardcoded hops are explicitly banned.
- Multi-hop demo execution must be a single parameterized loop (`Vec<TapeHop>`), not per-hop CLI flags and copy-pasted functions.

## Operating loop (repeat until stop)

### 1. Orient

- Run `bash scripts/read-train-metrics.sh 10` first. Read `bench_summary`, `diagnostics[...]`, `latest/metrics.log`, and `history.tsv`.
- Read `WORKPLAN.md`, `git status`, recent commits, and `## Trainer guidance`.
- Assess the true binding constraint against the Broad Goal:
  1. **Policy quality failing on `origin/trainer/metrics`?** Diagnose the root cause in `crates/trolly-gym/` and schedule/author a concrete ML/RL fix WP.
  2. **Evaluation / benchmark coverage blind spot?** (e.g. only synthetic `SYNTHUSDT` benchmarks, missing live-Binance held-out calm/volatile slices, missing turnover/latency metrics.) Author/schedule a concrete evaluation WP.
  3. **Execution / strategy / demo-loop debt?** Pick the highest-leverage non-treadmill WP (e.g. refactoring `policy_demo.rs` into a generic loop, wiring live `GaussianCheckpointPolicy` through `trolly-strategy` → demo exec, ONNX/`ort` export).
- Ready set = `status: todo` and every `depends_on` id is `done`.
- If the highest-leverage ML or product fix is not yet in `WORKPLAN.md`, author the next free `WP-XXX` (concise scope + concrete offline acceptance tests), mark it `todo`, and schedule it in the same wave.
- A health check, empty ready-set log, or another numbered `policy_demo` hop is a **failed run**.

### 2. Plan one wave

- Take up to `max_parallel` items (default 3) with disjoint scope paths.
- Order by: (a) fixing active `origin/trainer/metrics` ML pathologies / regressions, (b) fresh `recommended_ready_work`, (c) remaining high-leverage ready WPs.
- Mark selected items `in_progress` before spawning. Only you set `done` or `blocked` after acceptance checks.

### 3. Spawn parallel workers

- Launch one background Task per selected item in a single message.
- Workers must not change item status.

### 4–5. Patched dependencies, integrate, commit on `ship_branch`

Follow `WORKPLAN.md` § Orchestrator notes (`lob` `[patch]`, acceptance, waves).
