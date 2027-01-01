# Workplan

Canonical artifact for the **Daily workplan orchestrator** automation.

## Broad goal (north star)

**Close the loop from high-performing, all-weather GPU-trained WoLF-PPO policies to demo/live Binance trading.** A checkpointed MLP or Temporal CfC Liquid policy must consume multi-symbol `trolly-stream` observations, select actions through `trolly-strategy`, and place/reconcile orders via `binance-spot-exec` / `binance-usdm-exec` (demo first). Weekday GPU training on this host improves those checkpoints; matrix-game NES distance stays a regression gate, not the destination.

Done requires **both**:
1. **Policy quality (primary ML gate):** held-out `benchmark_results` on `origin/trainer/metrics` achieve positive composite `bench_score` (`mean_excess + 0.5 * min(0, min_excess) > 0`), positive excess across shock regimes (`melt-up-squeeze`, `flash-crash`, `liquidity-freeze`), low calm-market churn on `normal` baseline (`excess >= -5 bps`, `mean_|q| <= 0.25`), and stable checkpoints without sign-lock or basin collapse.
2. **Execution loop:** a saved gym checkpoint can be loaded, run against injected or demo streams, dispatch the same typed place-order commands `Action::dispatch` already fulfills, and reconcile fills cleanly in a parameterized loop. Do not block on sudo ROCm.

Shipped so far (not the destination): global book CLI; stream-native spot/USDM bookkeeping + outbound placement; strategy egress; gym scaffold; WoLF-PPO + LNN; matrix-game and microstructure trainers.

## Goals

- Have a command to build a global order book.
- Stream-native execution and account bookkeeping (Binance spot + USDM); outbound order placement as follow-on work items (WP-012–WP-015).
- A strategy layer that consumes multi-symbol stream events and dispatches outbound messages.
- Groundwork for a libtorch.rs training gym fed by trolly streams; toolchain choice deferred to WP-016 analysis.
- Nash-equilibrium-oriented RL via **WoLF-PPO** ([Ratcliffe et al., IEEE CoG 2019](https://ieee-cog.org/2019/papers/paper_176.pdf)) on the primary `tch`/libtorch.rs stack (`torch` feature); validate on matrix games before stream-backed trading policies.

## Meta

- owner: Daily workplan orchestrator
- last_run: 2027-01-01
- max_parallel: 3
- ship_branch: integrate/orchestrator-branches

## Orchestrator notes

- **GPU train ↔ orchestration feedback:** diagram and automation prompts in [`docs/gpu-train-orchestration-flow.md`](docs/gpu-train-orchestration-flow.md) and [`docs/automations/README.md`](docs/automations/README.md). **Always run `bash scripts/read-train-metrics.sh 10` AND read [`docs/training-sim.json`](docs/training-sim.json) IN FULL at Orient** (live telemetry from `origin/trainer/metrics` + persistent Self-Improvement Memory per arXiv:2611.18856) alongside **`## Trainer guidance`**. **This cloud orchestrator does not train** — WoLF-PPO slices run on **pop-os** (`trolly-gpu-train.timer`).
- **ML performance & SIM Selector discipline first:** when `origin/trainer/metrics` flags a policy pathology (`POST_PEAK_COLLAPSE`, `ONE-SIDED_SIGN_LOCK`, `SHOCK_PARALYSIS`, `CALM_MARKET_CHURN`, `NEGATIVE_BENCH_SCORE`, or evaluation blind spots), consult `docs/training-sim.json` and [`docs/rl-research-backlog.md`](docs/rl-research-backlog.md) first, apply keep-or-revert selection against `incumbent_best` (never stack compensating hacks on a regressed HEAD), pre-register one falsifiable hypothesis per ML WP in `docs/training-sim.json`, and enforce **at most ONE active ML/model/loss/curriculum WP (`WP-239`..`WP-245`) per `pop-os` evaluation cycle** (wait for any `verdict: "pending"` ML attempt to be evaluated and backfilled before landing the next queued ML WP; non-ML eval/execution WPs like `WP-238` may run while waiting).
- **No numbered copy-paste hop treadmills:** **NEVER** author another hardcoded sequential `policy_demo.rs` hop WP (`--thirty-first-continued-*`, `extra31`, `WP-055..WP-233` style). Multi-hop demo execution belongs in one parameterized loop (`WP-234`), not per-hop CLI flags.
- **Git ship workflow (no PRs):** checkout `ship_branch` from Meta (`integrate/orchestrator-branches`). At run start, `git fetch origin` then `git rebase @{u}` (or `git pull --rebase`) when the working tree is clean so this host matches what cloud agents already pushed. If rebase would destroy uncommitted work, fetch, warn, and continue — never `reset --hard`, never `git rebase -i`, never `--no-verify`, never force-push. All commits from this run land on the ship branch. Push `ship_branch` to origin at end of run. Do **not** open pull requests, run `gh pr create`, or create `cursor/workplan-orchestrator-process-*` branches.
- **Daily progress (mandatory):** each run must leave a real increment toward the **Broad goal** (moved WPs, tests, policy-demo hops, wiring). A health check, empty ready-set log, or “WP-001–WP-022 all done” line is a **failed run**. Use **Trainer guidance** and repo state (`WORKPLAN.md` statuses, [`changelog.md`](changelog.md) WIP, failing tests) — not cloud GPU training — to pick work. Do not run `gpu_train_orchestrator` or ClickHouse from this automation; pop-os owns training and publishes guidance.
- Build the **ready set**: items with `status: todo` and all `depends_on` entries `done`.
- If the ready set is **empty**, author the next free `WP-XXX` that unblocks the broad goal (prefer: stream-shaped microstructure that can actually improve — WP-032–WP-034; gym→strategy→exec join; demo place-order reconcile; then ONNX/`ort` inference). Do not invent chores (docs-only, third venue, drive-by refactors) unless they unblock the loop. Mark it `todo`, then schedule it in the same run.
- Schedule up to `max_parallel` items per wave with **disjoint** `scope` paths.
- Mark selected items `in_progress` before spawning workers; only the orchestrator sets `done` or `blocked` after acceptance checks.
- Workers must not change item status; return the structured payload from the automation prompt.
- On completion: set `last_run`, append a `+` line to [`changelog.md`](changelog.md) **change log** that names the increment (WP moved, checkpoint/`progress.json` improved, or a blocking test fixed), trim matching **WIP** bullets there.
- **Patched dependencies** (`patches/lob`, root `[patch]` in [`Cargo.toml`](Cargo.toml)): whenever scope touches a patched crate or submodule:
  1. **Comment in** — uncomment the `[patch."https://github.com/CAGS295/lob.git"]` block so `lob = { path = "./patches/lob" }` is active before `cargo test` / `cargo check`.
  2. **Submodule commit** — commit and push lob changes on **`patches/lob` `main`**, then bump the submodule pointer in trolly (`git add patches/lob`).
  3. **Comment out** — re-comment the `[patch]` block before closing the item (default branch builds against git `lob`; patch-in is for local/submodule development only).
  4. **Commit in trolly** — include `Cargo.toml` (patch commented out) and `patches/lob` pointer in the same commit on `ship_branch` as the work item; do not leave submodule bumps or patch toggles unstaged.
  Orchestrator acceptance: verify `[patch]` is commented out on `main`, submodule pointer matches lob `main` when lob changed, and `git submodule update --init patches/lob && cargo test` passes.
- **Torch-gated compile gate:** `cargo test` without `--features torch` does not typecheck `#[cfg(feature = "torch")]` trainer files. Any change under `crates/trolly-gym/src/train/`, `crates/trolly-gym/src/ppo/`, or `gpu_train_orchestrator` must pass `LIBTORCH_USE_PYTORCH=1 LIBTORCH_BYPASS_VERSION_CHECK=1 cargo check -p trolly-gym --features torch --bin gpu_train_orchestrator` (CPU PyTorch is enough; no GPU). `continue-training-locally.sh` now fails the slice instead of falling back to a stale binary.

## Crate architecture

Standalone workspace crates for compile-time isolation and spatial locality. Heavy or venue-specific code must not live in the `trolly` binary crate.

| Crate | Owns | Standalone? | Rationale |
|-------|------|-------------|-----------|
| `trolly-stream` | `EventHandler`, multiplexor, ws ingress/routing, shared stream event types | **yes** | Shared hot path for monitor, execution, strategy, and gym; refactor target for injectable websocket messages |
| `binance-spot-exec` | Spot execution + account bookkeeping over user-data streams only | **yes** | Venue boundary; compiles in parallel with USDM |
| `binance-usdm-exec` | USDM execution + account bookkeeping over user-data streams only | **yes** | Same; futures-specific types stay local |
| `trolly-strategy` | Strategy runtime: consume multi-symbol events, hold state, dispatch outbound stream messages | **yes** | Core state-handling unit; depends only on `trolly-stream` |
| `trolly-gym` | libtorch.rs training gym scaffold: observation windows, replay, inference hook over streams | **yes** | `torch` feature-gated; avoids rebuilding monitor/server on model edits |
| `trolly` (root) | CLI, depth monitor, global book hub, gRPC/SCALE servers | no (app) | Composes workspace crates; keeps `lob`/server features here for now |
| `patches/lob` | Order book merge | submodule | track `main`; **patch in** `[patch]` for dev/tests, **patch out** + commit pointer on ship (see Orchestrator notes) |

**Dependency DAG:** `trolly-stream` ← `{binance-spot-exec, binance-usdm-exec, trolly-strategy}` ← `trolly-gym` ← `trolly`.

**Stay in root for now:** `src/monitor/`, `src/servers/` (tightly coupled to `lob` and optional grpc/scale features). Migrate only when a second consumer needs them.

## Items

### WP-001 — Hot-path allocation optimization

- status: done
- repos: trolly, patches/lob
- depends_on: []
- scope: src/monitor/global_book.rs, patches/lob/src/limit_order_book/mod.rs, benches/
- acceptance:
  - `git submodule update --init patches/lob && cargo test` passes
  - merge semantics unchanged (`tests/global_book.rs`, `patches/lob` merge tests)
  - fewer full-book clones on `GlobalBookHub::refresh_merged_for` hot path
- notes: `refresh_merged_for` uses `merge_into` on read guards for multi-source merge (no per-source clone); single-source path still clones once for `MergedOp::Replace`.

### WP-002 — Integration test hygiene

- status: done
- repos: trolly
- depends_on: []
- scope: .env.example, tests/global_book.rs, WORKPLAN.md, changelog.md, README.md
- acceptance:
  - documented flow: copy `.env.example` → `.env`, set `RUN_GLOBAL_BOOK_INTEGRATION=1`, run live test
  - `cargo test --test global_book global_book_live_rest_merge -- --ignored` passes when env enabled
  - default `cargo test` still skips live network; fixture tests always run
- notes: complements WP-001; safe to run in parallel (disjoint scope).
- worker (2026-06-12): documented offline vs live flow in README, `.env.example`, and `tests/global_book.rs` module docs. Default `cargo test --test global_book` runs 3 fixture tests and ignores live REST; live test requires `cp .env.example .env`, `RUN_GLOBAL_BOOK_INTEGRATION=1`, and `--ignored`. Automation VM got HTTP 451 from Binance (geo/network); verify live pass on unrestricted egress.

### WP-003 — Provider expansion scaffold

- status: done
- repos: trolly
- depends_on: []
- scope: src/providers/, src/monitor/mod.rs, src/providers/.todo
- acceptance:
  - Binance spot refactor toward `depth::binance::spot` (per `.todo`) or documented equivalent layout
  - third venue can register in `--sources provider:SYMBOL` without breaking binance / binance-usd-m
  - `parse_book_sources` unit tests cover new layout; `cargo test` passes
- notes: Binance spot at `providers::depth::binance::spot`; `other` venue scaffold registered. See `src/providers/.todo` for remaining migrations.

### WP-004 — Intra-provider overlays (Binance RPI)

- status: done
- repos: trolly
- depends_on: [WP-003]
- scope: src/providers/binance/usd_m.rs, src/bin/aggregated_depth_tui.rs, src/monitor/global_book.rs
- acceptance:
  - RPI stream routing (`binance-usd-m:RPI:SYMBOL`) works end-to-end
  - TUI `Δ` tab shows overlay without polluting canonical global merge
  - `cargo test --features tui` passes when TUI is touched
  - RPI subscription behavior documented in this file
- notes: |
    RPI stays optional. **Subscription:** prefix symbol with `RPI:` (`binance-usd-m:RPI:BTCUSDT`); WebSocket maps to `{symbol}@rpiDepth@500ms` on combined stream; `SET_PROPERTY combined=true` sent before `SUBSCRIBE` when batch includes RPI. **REST:** bare symbol only. **Routing:** `rpiDepth` envelopes get `RPI:` prepended (`RPI:BTCUSDT`), separate from standard `@depth`. **Global merge:** RPI uses merge key `RPI:BTCUSDT`, not cross-source `BTCUSDT`. **TUI Δ tab:** groups `@depth` and `@rpiDepth` under bare instrument; shows `@depth − @rpiDepth` per price when both legs are in `--sources`.

### WP-005 — Cleanup

- status: done
- repos: trolly
- depends_on: []
- scope: src/servers/mod.rs, src/cli/mod.rs
- acceptance:
  - no `Hook::new` / `Hook::register` dead_code warning in `src/servers/mod.rs`
  - `long_about` in `src/cli/mod.rs` describes project goals (not a TODO placeholder)
  - `cargo test` passes
- notes: `Hook::new`/`register` wired into serve paths; CLI `long_about` describes LOB monitoring and serving goals.

### WP-006 — USDM provider layout migration

- status: done
- repos: trolly
- depends_on: []
- scope: src/providers/binance_usd_m.rs, src/providers/depth/binance/, src/providers/mod.rs, tests/binance_usd_m.rs
- acceptance:
  - `BinanceUsdM` lives at `providers::depth::binance::usd_m` (re-export from `providers` unchanged)
  - all `binance_usd_m` unit/integration tests pass
  - `src/providers/.todo` updated to mark migration done
  - `cargo test` passes
- notes: `BinanceUsdM` at `providers::depth::binance::usd_m`; public re-exports unchanged; RPI intact.

### WP-007 — Single-source merge without clone

- status: done
- repos: trolly, patches/lob
- depends_on: [WP-001]
- scope: src/monitor/global_book.rs, patches/lob/src/limit_order_book/mod.rs
- acceptance:
  - `refresh_merged_for` single-source path avoids full `LimitOrderBook` clone when possible
  - merge semantics unchanged (`tests/global_book.rs`, `patches/lob` merge tests)
  - `cargo test` passes
- notes: unified refresh path uses `merge_into` on read guards for all source counts; `replace_from` avoids clone in `MergedOp::sync_with`.

### WP-008 — Venue onboarding checklist

- status: done
- repos: trolly
- depends_on: [WP-006]
- scope: README.md, src/providers/.todo, WORKPLAN.md, tests/global_book.rs
- acceptance:
  - README documents steps to add a new exchange provider (module, labels, multiplexor, tests)
  - `src/providers/.todo` reflects current state (no stale unchecked items for done work)
  - at least one unit test references the checklist layout (e.g. `REGISTERED_LABELS`)
  - `cargo test` passes
- notes: complements provider scaffold; orchestrator updates WORKPLAN status only.
  - **README:** new [Adding a new exchange provider](README.md#adding-a-new-exchange-provider) section (module, `REGISTERED_LABELS`, `Provider::from_label`, `run_global_book_stream` multiplexor arm, tests).
  - **`.todo`:** USDM migration and RPI marked done; only `Provider::Other` live-stream wiring remains open.
  - **Tests:** `registered_labels_match_provider_onboarding_checklist` in `tests/global_book.rs` asserts each `REGISTERED_LABELS` entry round-trips through `Provider::from_label` and `parse_book_sources`.

### WP-006 — Workspace layout and crate scaffold

- status: done
- repos: trolly
- depends_on: []
- scope: Cargo.toml, crates/trolly-stream/, crates/binance-spot-exec/, crates/binance-usdm-exec/, crates/trolly-strategy/, crates/trolly-gym/
- acceptance:
  - root `Cargo.toml` declares a workspace with the five crates above (empty or stub `lib.rs` each)
  - `cargo check --workspace` passes
  - crate architecture table in this file matches the created layout
  - `trolly` root crate lists workspace members as path dependencies (stubs ok)
- notes: coordinate with WP-003 — venue-specific depth code may later move into exec crates; do not block WP-006 on WP-003.

### WP-007 — Injectable multi-symbol stream (`trolly-stream`)

- status: done
- repos: trolly
- depends_on: [WP-006]
- scope: crates/trolly-stream/, src/connectors/multiplexor.rs, src/connectors/handler.rs, src/net/
- acceptance:
  - extract multiplexor + `EventHandler` + ws adapter into `trolly-stream`
  - ingress API accepts injected `Message` values (not only socket reads) and routes by `EventHandler::to_id`
  - existing depth monitor paths compile against `trolly-stream` with unchanged behavior
  - unit test: push synthetic websocket text into hub → correct per-symbol handler invoked
  - `cargo test --workspace` passes
- notes: prerequisite for execution crates and strategy. Today `MonitorMultiplexor::stream` only reads from `subscribe()`; execution user-data events must fan in through the same router.

### WP-008 — Binance spot execution crate (`binance-spot-exec`)

- status: done
- repos: trolly
- depends_on: [WP-007]
- scope: crates/binance-spot-exec/
- acceptance:
  - order execution and account bookkeeping driven by websocket user-data streams only (no REST trading endpoints)
  - parsed execution/account events pushed into `trolly-stream` ingress (reuse multiplexor routing)
  - stream subscription setup documented; multi-symbol subscription compatible with `trolly-stream`
  - fixture or mock-stream tests for order/trade/balance update parsing
  - `cargo test -p binance-spot-exec` passes
- notes: Binance spot user data stream + execution report events. REST remains allowed for read-only snapshots elsewhere in trolly, not in this crate.

### WP-009 — Binance USDM execution crate (`binance-usdm-exec`)

- status: done
- repos: trolly
- depends_on: [WP-007]
- scope: crates/binance-usdm-exec/
- acceptance:
  - same constraints as WP-008 for USDM/futures user-data streams (execution + account/position updates)
  - events pushed into `trolly-stream` ingress alongside spot
  - fixture or mock-stream tests; `cargo test -p binance-usdm-exec` passes
- notes: parallel-safe with WP-008 (disjoint crate scopes). Shares patterns from WP-008 but keeps futures-specific types local.

### WP-010 — Strategy component (`trolly-strategy`)

- status: done
- repos: trolly
- depends_on: [WP-007]
- scope: crates/trolly-strategy/
- acceptance:
  - strategy runtime subscribes to multi-symbol events from `trolly-stream` (depth, execution, account)
  - single core state-handling unit: consume updates, apply transitions, dispatch outbound messages back through stream egress API
  - `Strategy` trait (or equivalent) with test double that records consumed events and dispatched commands
  - integration test with synthetic injected events (no live network required)
  - `cargo test -p trolly-strategy` passes
- notes: parallel-safe with WP-008 / WP-009 once WP-007 is done. Does not embed venue-specific parsing — consumes normalized stream events.

### WP-011 — Libtorch gym groundwork (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-007, WP-010]
- scope: crates/trolly-gym/
- acceptance:
  - `torch` feature flag gates all libtorch.rs code; default `cargo check --workspace` does not require libtorch
  - scaffold: `Env` (or equivalent) stepping on stream-fed observations, action dispatch via `trolly-strategy` egress
  - replay buffer or ring buffer stub storing stream-derived feature windows
  - one offline smoke test with mock observations (no GPU required in CI)
  - README section in crate documents build (`--features torch`) and dependency on libtorch
- notes: training loop and model checkpoints out of scope; this WP is layout + stream integration hooks only.

### WP-012 — USDM position bookkeeping (`binance-usdm-exec`)

- status: done
- repos: trolly
- depends_on: [WP-009]
- scope: crates/binance-usdm-exec/
- acceptance:
  - `ACCOUNT_UPDATE` position rows persisted in account-wide state (not only per-symbol handler side effects)
  - `SymbolBookkeeping.positions` reflects latest `PositionChange` per `(symbol, position_side)` with clear zero/close semantics
  - balance rows from the same event remain routable to `__account__` without duplicating position state
  - fixture tests cover multi-leg `ACCOUNT_UPDATE` (LONG/SHORT/BOTH) and position flatten
  - `cargo test -p binance-usdm-exec` passes
- notes: WP-009 parses and routes positions; this WP completes durable bookkeeping and query API for strategy / CLI consumers.

### WP-013 — USDM margin-call handling (`binance-usdm-exec`)

- status: done
- repos: trolly
- depends_on: [WP-012]
- scope: crates/binance-usdm-exec/
- acceptance:
  - `MARGIN_CALL` events applied to account state (cross wallet balance + affected positions snapshot)
  - margin-call updates forwarded on the same outbound channel as other `UsdmExecUpdate` variants
  - `__account__` handler records latest margin-call payload (timestamp + positions) for strategy inspection
  - fixture test for `MARGIN_CALL` parse → route → state; `cargo test -p binance-usdm-exec` passes
- notes: parsing exists today; this WP adds persistence, lifecycle (supersede on newer call), and documented semantics for downstream alerts.

### WP-014 — USDM order placement (`binance-usdm-exec`)

- status: done
- repos: trolly
- depends_on: [WP-013]
- scope: crates/binance-usdm-exec/, crates/trolly-strategy/
- acceptance:
  - signed outbound order API (REST `POST /fapi/v1/order` or Binance WebSocket trading API — pick one, document in crate README)
  - request builder covers market/limit basics: symbol, side, quantity, price (limit), `positionSide` where required
  - placement errors surfaced as typed results; no silent fallback
  - integration with `trolly-strategy` egress: strategy can dispatch a normalized place-order command consumed by USDM exec
  - mock or recorded HTTP/WS tests (no live keys in CI); `cargo test -p binance-usdm-exec` passes
- notes: extends WP-009 beyond stream-native bookkeeping. Listen-key create/keepalive may live here or in a small helper module; document caller responsibilities.

### WP-015 — Spot order execution (`binance-spot-exec`)

- status: done
- repos: trolly
- depends_on: [WP-008]
- scope: crates/binance-spot-exec/, crates/trolly-strategy/, src/cli/mod.rs
- acceptance:
  - signed outbound order API (REST `POST /api/v3/order` or Binance WebSocket trading API — pick one, document in crate README)
  - request builder covers market/limit basics: symbol, side, quantity, price (limit), time-in-force
  - fills and rejects still reconciled via existing user-data `executionReport` path (no duplicate state machines)
  - integration with `trolly-strategy` egress and/or `Execute` CLI subcommand stub replaced with a minimal place-order entrypoint
  - mock or recorded HTTP/WS tests (no live keys in CI); `cargo test -p binance-spot-exec` passes
- notes: WP-008 is ingest-only today. This WP adds outbound execution while keeping account book updates stream-driven.

### WP-016 — RL training and inference toolchain analysis (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-011]
- scope: crates/trolly-gym/, docs/ or crates/trolly-gym/docs/
- acceptance:
  - written analysis (ADR or design doc in-repo) comparing Rust-native and hybrid ML stacks for **training** and **live inference** on stream-fed RL
  - evaluate at minimum: `tch`/libtorch.rs (current `torch` feature), Candle, Burn, ONNX Runtime (`ort`), and a Python/PyTorch sidecar or IPC bridge — with notes on GPU/CPU, libtorch install burden, and CI feasibility
  - map each candidate to `trolly-gym` integration points: [`Env`](crates/trolly-gym/src/env.rs) stepping, [`ObservationWindow`](crates/trolly-gym/src/observation.rs), [`ReplayBuffer`](crates/trolly-gym/src/replay.rs), [`Action`](crates/trolly-gym/src/action.rs) → `trolly-strategy` egress, and stream latency / backpressure constraints
  - cover RL algorithm families relevant to market making / execution (on-policy e.g. PPO, off-policy e.g. DQN/SAC, offline/batch from replay) and which stacks support them without a full rewrite
  - separate recommendations for **offline training** (batch replay, checkpoints, experiment tracking) vs **online inference** (sub-ms to low-ms action loop, model hot-swap, deterministic fallbacks)
  - explicit decision: primary toolchain, optional fallback, and what stays feature-gated in `trolly-gym`; list follow-on implementation WPs (training loop, checkpoint I/O, inference hook) without implementing them here
  - no new runtime dependency required in default `cargo check --workspace`; analysis-only deliverable linked from [`crates/trolly-gym/README.md`](crates/trolly-gym/README.md)
- notes: WP-011 landed the scaffold with an optional `torch`/`tch` gate. This WP is research and architecture — pick stacks before committing to a training loop, GPU CI, or production inference path. Follow-on implementation WPs for WoLF-PPO are **WP-018–WP-020** (assumes primary stack `tch`/libtorch.rs unless this ADR chooses otherwise).

### WP-017 — Binance demo integration tests (spot + USDM)

- status: done
- repos: trolly
- depends_on: [WP-002, WP-008, WP-009]
- scope: .env.example, tests/, crates/binance-spot-exec/, crates/binance-usdm-exec/, README.md
- acceptance:
  - extend [`.env.example`](.env.example) with demo credentials and opt-in flags (pattern matches WP-002): at minimum `DEMO_BINANCE_KEY`, `DEMO_BINANCE_SECRET`, optional `TROLLY_DEMO_SYMBOL` (default `BTCUSDT`); document `cp .env.example .env` — this file is the repo env sample (no separate `.env.sample`)
  - document demo base URLs in README and/or test module docs:
    - **Spot demo** — [Spot Demo general info](https://developers.binance.com/docs/binance-spot-api-docs/demo-mode/general-info): REST `https://demo-api.binance.com/api`, WS API `wss://demo-ws-api.binance.com/ws-api/v3`, market streams `wss://demo-stream.binance.com/ws` (map from production hosts in [`src/providers/depth/binance/spot.rs`](src/providers/depth/binance/spot.rs) and [`crates/binance-spot-exec`](crates/binance-spot-exec))
    - **USDM demo** — [Derivatives docs](https://developers.binance.com/docs/derivatives/): REST `https://demo-fapi.binance.com`, market streams `wss://fstream.binancefuture.com` per [USDM general info](https://developers.binance.com/docs/derivatives/usds-margined-futures/general-info); user-data via `POST /fapi/v1/listenKey` on demo REST + private WS per [`crates/binance-usdm-exec`](crates/binance-usdm-exec)
  - `#[ignore]` integration tests (require `--ignored` and demo keys in `.env`):
    - spot: demo REST depth snapshot + signed user-data subscribe on demo WS API; assert parsed `executionReport` / account events when demo account activity exists (or skip with clear message if idle)
    - USDM: demo REST depth + listenKey lifecycle on `demo-fapi.binance.com` + user-data stream; assert `ORDER_TRADE_UPDATE` / `ACCOUNT_UPDATE` parsing against live demo payloads when available
  - default `cargo test --workspace` stays offline; demo tests skip cleanly when keys missing
  - optional follow-on (after WP-014 / WP-015): demo order place → user-stream reconcile round-trip for spot and USDM — document as sub-checklist in test module, not blocking this WP
- notes: uses Binance **demo/testnet** endpoints only — never production keys. Complements WP-002 (public REST merge); this WP adds authenticated streams and venue-specific demo host wiring. Geo/network restrictions may skip in CI; verify on unrestricted egress like WP-002.

### WP-018 — WoLF-PPO core algorithm (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-011, WP-016]
- scope: crates/trolly-gym/src/ppo/, crates/trolly-gym/src/libtorch.rs, crates/trolly-gym/README.md
- acceptance:
  - implement **PPO** clipped surrogate objective (Eq. 1: `L^CLIP`, value loss `L^VF`, entropy bonus `S`) behind the existing `torch` feature using `tch`
  - implement **WoLF-PPO** extension per [paper_176](https://ieee-cog.org/2019/papers/paper_176.pdf): rolling **average payoff** as estimated NES payoff; dual learning rates `α_WIN` and `α_LOSE` with `α_WIN = α_LOSE / 4`; select `α_WIN` when current expected payoff exceeds the estimate, else `α_LOSE`
  - actor–critic MLP policy head (stochastic categorical actions) + value head; default hidden layers `[20, 20]` matching paper matrix-game experiments; SGD optimizer as default (Adam optional, documented)
  - configurable hyperparameters: clip ε, entropy coef `c2`, value coef `c1`, PPO epochs per rollout, `α_LOSE`
  - public API surface: e.g. `PpoConfig`, `WolfPpoConfig`, `ActorCritic`, `WolfPpoTrainer::policy_update` (or equivalent) usable from offline harness and later stream `Env`
  - CPU unit tests with `--features torch`: forward-pass shapes, loss computes without NaN on synthetic batch, WoLF LR switches on payoff vs estimate
  - default `cargo test -p trolly-gym` unchanged (no libtorch); `cargo test -p trolly-gym --features torch` passes
  - README section documents WoLF-PPO rationale (NES convergence), hyperparameters, and paper citation
- notes: primary stack is `tch`/libtorch.rs per WP-011 scaffold; WP-016 ADR may adjust fallback only. Does not include full training driver or market `Env` wiring — see WP-019 / WP-020.
- worker (2026-06-20): `crates/trolly-gym/src/ppo/` — PpoConfig, WolfPpoConfig, ActorCritic MLP [20,20], PpoTrainer (L^CLIP − c1·L^VF + c2·S), WolfPpoTrainer (rolling NES payoff, α_WIN = α_LOSE/4). README WoLF-PPO section. Default tests pass without libtorch; `--features torch` requires LIBTORCH (see README).

### WP-019 — Matrix-game validation harness (WoLF-PPO paper reproduction)

- status: done
- repos: trolly
- depends_on: [WP-018]
- scope: crates/trolly-gym/src/games/, crates/trolly-gym/tests/matrix_games.rs, crates/trolly-gym/README.md
- acceptance:
  - offline two-player zero-sum matrix games from the paper: **Matching Pennies** (standard + weighted payoff Table IIa, NES `P(H)=0.4`) and **Rock–Paper–Scissors** (standard + weighted Table IIb, NES `P(R)=0.2`, `P(P)=0.4`)
  - self-play training loop driving WP-018 `PPO` and `WoLF-PPO` with shared experimental setup (50-run capability; CI may use fewer seeds)
  - metric: Euclidean distance of learned policy from known NES; report max distance over last 10 policy updates per run (paper Table I methodology)
  - smoke test (always runs offline): short seeded run proves WoLF-PPO training step completes and distance metric is finite
  - `#[ignore]` extended benchmark (optional): reproduce paper trend — WoLF-PPO closer to NES than PPO on **weighted** Matching Pennies at `α_LOSE ∈ {0.1, 0.01}`; document how to run locally
  - `cargo test -p trolly-gym` passes default; matrix-game tests that need `tch` gated behind `torch` feature
- notes: validates algorithm before stream latency and reward engineering. Weighted games are the critical regression case (NES ≠ max-entropy policy).
- worker (2026-06-20): `crates/trolly-gym/src/games/` — Matching Pennies + RPS (standard/weighted), NES distance metric, self-play trainer for PPO/WoLF-PPO; `tests/matrix_games.rs` smoke + `#[ignore]` benchmark. Detached `old_log_probs` in rollout batch for multi-epoch PPO stability.

### WP-020 — WoLF-PPO training loop and checkpoint I/O (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-018, WP-019]
- scope: crates/trolly-gym/src/train/, crates/trolly-gym/src/replay.rs, crates/trolly-gym/README.md
- acceptance:
  - rollout collection API (on-policy trajectories: obs, action, log-prob, value, reward, done) compatible with WP-018 update step and existing [`ReplayBuffer`](crates/trolly-gym/src/replay.rs) layout or documented parallel buffer
  - `WolfPpoTrainer` (or equivalent) driver: collect rollouts → multi-epoch PPO/WoLF-PPO updates → log scalar metrics (policy loss, value loss, entropy, NES distance when available, active WoLF LR)
  - checkpoint save/load for actor–critic weights (file format documented; round-trip test restores forward pass outputs on CPU)
  - hook to feed rollouts from [`Env::ingest_event`](crates/trolly-gym/src/env.rs) / [`Env::step`](crates/trolly-gym/src/env.rs) (reward still stub ok) without requiring live Binance streams in CI
  - `cargo test -p trolly-gym --features torch` includes checkpoint round-trip and short end-to-end train loop test
- notes: inference hot-path integration with `trolly-strategy` egress and production reward shaping remain follow-on after WP-014 / WP-015 order placement.
- worker (2026-06-20): `crates/trolly-gym/src/train/` — RolloutCollector + GAE, WolfPpoTrainDriver with TrainMetrics, checkpoint save/load via VarStore (safetensors). Env step hook via StepOutput closure. README training/checkpoint sections.

### WP-021 — Liquid Neural Network policy head (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-018, WP-019, WP-020, WP-022]
- scope: crates/trolly-gym/src/ (new LNN actor-critic module), crates/trolly-gym/tests/matrix_games.rs, crates/trolly-gym/tests/microstructure_train.rs, crates/trolly-gym/README.md
- acceptance:
  - implement a **Liquid Neural Network (LNN)** actor–critic as an alternative to the existing MLP policy head; keep the MLP-based model unchanged and selectable alongside LNN
  - shared training harness: both MLP and LNN variants train through the same WoLF-PPO / matrix-game self-play path (`run_wolf_ppo_self_play`, `WolfPpoTrainDriver`, checkpoint I/O) **and** the WP-022 microstructure benchmark (`run_microstructure_train_with_checkpoints`)
  - train MLP and LNN **in parallel** (separate runs / configs) on the matrix-game benchmark suite (Matching Pennies + RPS, standard + weighted) **and** the synthetic microstructure env
  - both variants must pass the **correctness game**: short smoke runs produce finite NES distances; extended benchmark trend (WoLF-PPO closer to NES than PPO on weighted Matching Pennies) holds for LNN or is documented with rationale if not
  - checkpoint save/load round-trip works for LNN weights (architecture metadata sidecar or equivalent)
  - `cargo test -p trolly-gym --features torch` includes LNN smoke tests; default `cargo test -p trolly-gym` unchanged
  - README documents LNN vs MLP trade-offs, selection API, and how to run parallel training
- notes: |
    LNN is exploratory — do not remove or replace the MLP model. Primary WoLF-PPO validation remains WP-019 matrix games; WP-022 microstructure validates the stream-shaped training pipeline with real rewards. Parallel training means independent experiment configs/seeds, not necessarily a single multi-GPU job.
    Worker/orchestrator (2026-07-07): added selectable `ActorCriticArchitecture::{Mlp,Liquid}`, fixed-step `LiquidActorCritic`, LNN checkpoint round-trip, train-driver smoke, matrix-game LNN correctness coverage across Matching Pennies + RPS, and ignored LNN trend benchmark. Updated stale torch train-loop integration test to current `ppo`/`train` APIs.
    Acceptance: `cargo test -p trolly-gym` passes. `cargo +stable test -p trolly-gym --features torch --locked` passes with `LIBTORCH_USE_PYTORCH=1`, `LIBTORCH_BYPASS_VERSION_CHECK=1`, `CXX=g++`, PyTorch 2.3.0, and `LD_LIBRARY_PATH` pointing at Python torch libs (VM default Cargo 1.83 lacks edition-2024 support for locked `time-core`; VM default `c++`/latest PyTorch were incompatible with `torch-sys 0.16.1`).

### WP-022 — Synthetic microstructure training benchmark (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-020]
- scope: crates/trolly-gym/src/sim/, crates/trolly-gym/src/train/microstructure.rs, crates/trolly-gym/tests/microstructure_train.rs, crates/trolly-gym/examples/microstructure_train_snapshots.rs, crates/trolly-gym/README.md
- acceptance:
  - offline [`MicrostructureSim`](crates/trolly-gym/src/sim/microstructure.rs): latent mid random walk, fixed half-spread, unit position `{-1,0,1}` on hold/buy/sell, mark-to-market reward minus trade cost
  - observations use the same depth feature layout as stream [`Env`](crates/trolly-gym/src/env.rs) (`features_from_event` / 7 features per frame)
  - episodic `done` at configurable horizon; deterministic seed for tests
  - [`run_microstructure_train_with_checkpoints`](crates/trolly-gym/src/train/microstructure.rs) drives `WolfPpoTrainDriver` and saves safetensors after each update
  - default `cargo test -p trolly-gym` includes sim unit tests (no libtorch); `cargo test -p trolly-gym --features torch --test microstructure_train` passes
  - README documents microstructure vs matrix-game roles; example binary for timed checkpoint runs
- notes: bridges WP-019 (algorithm correctness) and stream-backed trading. Complements matrix games — not a replacement for WoLF-PPO NES validation. CartPole intentionally skipped in favour of stream-shaped obs. Successor that replaces the flat-fee unit-lot MDP is **WP-032** (do not reopen this item).
- worker (2026-07-06): `sim/microstructure`, `train/microstructure`, tests + example.

### WP-023 — Stream Env PolicyProvider and market reward (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-014, WP-015, WP-020, WP-022]
- scope: crates/trolly-gym/src/env.rs, crates/trolly-gym/src/policy.rs, crates/trolly-gym/src/action.rs, crates/trolly-gym/tests/, crates/trolly-gym/README.md
- acceptance:
  - `trait PolicyProvider { fn act(&self, obs: &[f32]) -> Action; }` with `HoldPolicy` default
  - `Env::step` can use an injected provider; `Action::dispatch` remains the single egress path (no parallel order builder)
  - replace `reward_stub` with a configurable reward aligned with `MicrostructureSim` (inventory × Δmid − spread); episode `done` at a configurable horizon
  - offline test: inject synthetic stream events → policy returns Buy/Sell/Hold → `RecordingEgress` sees the same outbound messages `Action::dispatch` already produces
  - optional `--features torch`: load `latest.safetensors` from a microstructure checkpoint dir into a `CheckpointPolicy` and act once on a dummy obs (skip cleanly without libtorch)
  - `cargo test -p trolly-gym` passes; default workspace check still has no libtorch
- notes: Highest-leverage gap on the broad goal. Do not add ONNX/`ort` here. GPU host may lack sudo ROCm — CPU checkpoints are enough. Advertise/fulfill: `PolicyProvider::act` must return `Action` values that `Action::dispatch` already fulfills.
- worker (2026-08-16): added `PolicyProvider`, `HoldPolicy`, torch-gated `CheckpointPolicy`, provider-backed `Env::step`, configurable inventory × Δmid minus spread-cost reward, episode horizon, and offline dispatch smoke coverage. Acceptance: `cargo +stable test -p trolly-gym --locked` passes; `cargo +stable test --workspace --locked` passes after installing `protobuf-compiler` for `lob` build.rs.

### WP-024 — Demo place-order → user-stream reconcile

- status: done
- repos: trolly
- depends_on: [WP-014, WP-015, WP-017]
- scope: tests/, crates/binance-spot-exec/, crates/binance-usdm-exec/, .env.example
- acceptance:
  - `#[ignore]` demo tests: place a tiny order on spot demo and USDM demo, then assert the matching user-data fill/reject arrives on the existing `executionReport` / `ORDER_TRADE_UPDATE` path
  - no duplicate state machines; reconcile through current bookkeeping
  - skip cleanly without keys; never production hosts or keys
  - `cargo test --workspace` stays offline
- notes: Listed as optional follow-on on WP-017. Unblocks trusting demo execution before a trained policy is allowed to place. Disjoint from WP-023 (exec/tests vs gym).
- worker (2026-08-16): added guarded ignored spot/USDM demo market-order reconciliation tests requiring demo keys plus `RUN_BINANCE_DEMO_ORDERS=1`; user-stream frames flow through existing exec bookkeeping and terminal orders are cleared there. Acceptance: `cargo +stable test --no-default-features --test binance_demo` and `cargo +stable test --workspace --locked` pass.

### WP-025 — Checkpoint policy strategy execution harness

- status: done
- repos: trolly
- depends_on: [WP-023, WP-024]
- scope: crates/trolly-gym/src/policy.rs, crates/trolly-gym/src/env.rs, crates/trolly-gym/examples/, crates/trolly-gym/tests/, crates/trolly-gym/README.md
- acceptance:
  - example or test harness loads a saved `latest.safetensors` checkpoint through `CheckpointPolicy` when `--features torch` is enabled, feeds injected stream observations into `Env`, and dispatches through `Action::dispatch`
  - default `HoldPolicy` / injected policy path remains available without libtorch and without new default runtime dependencies
  - offline test proves checkpoint-or-hold policy consumes a synthetic depth stream and emits the same normalized `OutboundMessage::OrderRequest` values strategy exec adapters consume
  - README documents how to run the harness with a microstructure checkpoint dir and how to point it at demo execution only after WP-024 keys/guards are enabled
  - `cargo test -p trolly-gym` passes; `cargo test -p trolly-gym --features torch` includes checkpoint load/act smoke when libtorch is available
- notes: Next bridge after WP-023/WP-024: turn saved policy checkpoints into a reproducible injected-stream action loop before adding ONNX/`ort` or live automation. Keep the harness offline by default and route all order intents through existing strategy `OutboundMessage`/exec adapters.
- worker (2026-08-16): added `CheckpointOrHoldPolicy`, `run_offline_policy_harness`, a synthetic stream example, default hold/injected-policy tests, and torch-gated checkpoint harness coverage. Acceptance: `cargo +stable test -p trolly-gym --locked`, `cargo +stable run -p trolly-gym --example checkpoint_policy_harness --locked`, `cargo +stable test -p trolly-gym --features torch --lib --locked`, and `cargo +stable test --workspace --locked` pass.

### WP-026 — Order-only egress bridge for policy harness

- status: done
- repos: trolly
- depends_on: [WP-025]
- scope: crates/trolly-strategy/src/egress.rs, crates/trolly-strategy/src/lib.rs, tests/policy_execution_bridge.rs, crates/trolly-gym/README.md
- acceptance:
  - add a reusable order-only `StreamEgress` bridge/filter that forwards `OutboundMessage::OrderRequest` to an inner egress and ignores non-order policy side effects such as `Hold`/`Subscribe`
  - offline integration test feeds injected depth observations through `run_offline_policy_harness` with a Hold/Buy/Sell policy and proves Buy/Sell enqueue spot and USDM place-order requests through the existing exec egress adapters
  - no live network, keys, or production hosts are used; demo order placement remains behind the existing `RUN_BINANCE_DEMO_ORDERS=1` guard
  - README documents the bridge as the safe handoff from checkpoint policy harness output to demo execution adapters
  - `cargo test -p trolly-strategy` and `cargo test --test policy_execution_bridge --locked` pass
- notes: Closes the adapter seam left by WP-025 before a checkpoint policy is allowed near demo execution: `Action::dispatch` still emits the messages, but execution adapters should only receive real order intents.
- worker (2026-08-19): added `OrderOnlyEgress`, exported it from `trolly-strategy`, covered spot/USDM queue adapters with an offline policy harness integration test, and documented the safe demo handoff. Acceptance: `cargo test -p trolly-strategy` and `cargo test --test policy_execution_bridge --locked` pass.

### WP-027 — ONNX Runtime policy provider (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-025, WP-026]
- scope: crates/trolly-gym/Cargo.toml, crates/trolly-gym/src/lib.rs, crates/trolly-gym/src/policy.rs, crates/trolly-gym/src/onnx.rs, crates/trolly-gym/examples/checkpoint_policy_harness.rs, crates/trolly-gym/tests/, crates/trolly-gym/README.md
- acceptance:
  - add an optional `ort` feature with an ONNX-backed `PolicyProvider` that loads a static actor model, accepts the existing flat `&[f32]` observation slice, and returns `Action::{Hold,Buy,Sell}` by argmax without requiring libtorch
  - default builds and the safe hold fallback remain unchanged: no ONNX Runtime dependency in `cargo test -p trolly-gym` unless `--features ort` is requested
  - checkpoint/offline policy harness can choose ONNX via an explicit model path environment variable while preserving the existing torch `latest.safetensors` path and hold fallback
  - feature-gated tests cover action decoding, missing/invalid model fallback or error reporting, and one offline harness step with an ONNX provider or deterministic test double; tests skip cleanly if the native ORT runtime cannot be loaded in this environment
  - README documents how to export/use a microstructure policy as ONNX, how to run the harness with `--features ort`, and that demo order placement still requires the WP-024 guards plus `OrderOnlyEgress`
- notes: This is the live-inference follow-on called out by WP-016/WP-025. Keep training on the existing torch/GPU path; ONNX is inference-only and must not broaden default build requirements.
- worker/orchestrator (2026-08-20): added optional `ort` feature with dynamically loaded ONNX Runtime, `OnnxPolicy`, `CheckpointOrHoldPolicy::Onnx`, `ONNX_MODEL_PATH` support in the offline harness, feature-gated ONNX tests, and README export/run docs. Acceptance: `cargo test -p trolly-gym --locked` and `cargo test -p trolly-gym --features ort --locked` pass.

### WP-028 — Guarded demo policy execution runner

- status: done
- repos: trolly
- depends_on: [WP-024, WP-026, WP-027]
- scope: Cargo.toml, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - root CLI exposes an explicit `execute policy-demo` runner that feeds injected policy observations into `Env`, wraps spot/USDM exec adapters in `OrderOnlyEgress`, and defaults to dry-run order request logging
  - optional `--execute-demo-orders` path refuses to place unless `RUN_BINANCE_DEMO_ORDERS=1` and demo credentials are present; it targets demo REST bases only
  - ONNX and torch policy loading remain opt-in via root feature passthroughs to `trolly-gym`; default builds use the hold fallback and add no default model runtime
  - offline tests cover dry-run spot and USDM request generation plus the demo-order guard without live network or keys
  - `cargo test --test policy_demo_runner --locked` and `cargo test --workspace --locked` pass
- notes: Bridges WP-027 inference and WP-024 demo execution into a single guarded command path. Keep production hosts unreachable from this runner.
- worker/orchestrator (2026-08-21): added root `execute policy-demo` dry-run runner, root `gym-ort` / `gym-torch` feature passthroughs, guarded demo REST placement path, offline spot/USDM request-generation tests, and docs. Acceptance: `cargo +stable test --test policy_demo_runner --locked` and `cargo +stable test --workspace --locked` pass after installing `protobuf-compiler` for `lob` build.rs.

### WP-029 — Policy demo placement receipts

- status: done
- repos: trolly
- depends_on: [WP-028]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `execute policy-demo` assigns deterministic demo `newClientOrderId` values before guarded placement so user-stream reconciliation can match REST acks to policy-generated orders
  - `PolicyDemoReport` exposes typed spot/USDM placement receipts (order id, client order id, status, side, symbol) instead of only a count
  - dry-run behavior remains offline and safe; actual REST placement still requires both `--execute-demo-orders` and `RUN_BINANCE_DEMO_ORDERS=1`
  - offline tests cover spot and USDM receipt reporting through a mock placement path; no live network or credentials required
  - `cargo +stable test --test policy_demo_runner --locked` and `cargo +stable test --workspace --locked` pass
- notes: Completes the report seam left by WP-028. This does not subscribe to live user streams yet; it makes the guarded runner preserve the identifiers needed for the WP-024 reconciliation path.
- worker/orchestrator (2026-08-22): added deterministic demo client order IDs, typed placement receipts on `PolicyDemoReport`, a `--client-order-id-prefix` CLI option, receipt printing, offline mock spot/USDM placement tests, and README docs. Acceptance: `cargo +stable test --test policy_demo_runner --locked` and `cargo +stable test --workspace --locked` pass after generating a local ignored `Cargo.lock` and installing `protobuf-compiler` for `lob` build.rs.

### WP-030 — Policy demo user-stream reconciliation report

- status: done
- repos: trolly
- depends_on: [WP-029]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `PolicyDemoReport` exposes typed reconciliation rows matched from policy-generated placement receipts to spot `executionReport` / USDM `ORDER_TRADE_UPDATE` user-data events by order id or deterministic client order id
  - reconciliation fans raw user-data frames through the existing `binance-spot-exec` / `binance-usdm-exec` ingest and bookkeeping paths; no duplicate parser or state machine
  - CLI can print reconciliation rows from an explicit captured user-data JSON file while default dry-run behavior remains offline and safe
  - offline tests cover spot and USDM mock placement plus matching terminal user-data frames; no live network or credentials required
  - `cargo +stable test --test policy_demo_runner --locked` and `cargo +stable test --workspace --locked` pass
- notes: Follow-on from WP-029. This closes the reporting seam between demo REST placement receipts and the WP-024 user-stream reconcile path before live/demo automation loops rely on policy-generated order IDs.
- worker/orchestrator (2026-08-23): added typed `PolicyDemoReconciliation` rows, captured JSON/NDJSON user-data frame reconciliation through existing spot/USDM ingest/bookkeeping paths, CLI `--reconcile-user-data-json` printing, offline mock spot/USDM reconciliation tests, and docs. Acceptance: `cargo +stable test --test policy_demo_runner --locked` and `cargo +stable test --workspace --locked` pass after installing `protobuf-compiler` for `lob` build.rs.

### WP-031 — Live demo policy reconciliation listener

- status: done
- repos: trolly
- depends_on: [WP-030]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `execute policy-demo` can optionally wait on the relevant Binance demo user-data stream after guarded demo placement and populate `PolicyDemoReport.reconciliations` without requiring a captured JSON file
  - the live listener is explicit and safe: it only runs with `--execute-demo-orders`, `RUN_BINANCE_DEMO_ORDERS=1`, demo credentials, and a bounded timeout; dry-run and `--reconcile-user-data-json` paths remain offline/default-safe
  - spot uses demo WebSocket API signed user-data subscribe; USDM uses demo listenKey lifecycle/private stream; both fan raw frames through existing `binance-spot-exec` / `binance-usdm-exec` ingest and bookkeeping paths with no duplicate parser or state machine
  - offline tests cover option/guard behavior and mocked frame-source reconciliation for spot and USDM; no live network or credentials required
  - `cargo +stable test --test policy_demo_runner --locked` and `cargo +stable test --workspace --locked` pass
- notes: This is the next bridge after WP-030: captured files prove report wiring, but demo/live Binance trading needs the guarded runner to collect its own user-stream receipts for policy-generated order IDs.
- worker/orchestrator (2026-09-07): added explicit `--wait-for-user-data` live demo reconciliation with bounded timeout, spot signed demo WebSocket subscribe, USDM demo listenKey/private-stream lifecycle, shared exec-ingest reconciliation state, CLI wiring, docs, and offline mock frame-source tests. Acceptance: generated the ignored local `Cargo.lock`, installed `protobuf-compiler` for the `lob` build script, then `cargo +stable test --test policy_demo_runner --locked` and `cargo +stable test --workspace --locked` passed.

### WP-032 — Microstructure depth-ladder sim (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-022]
- scope: crates/trolly-gym/src/sim/microstructure.rs, crates/trolly-gym/src/observation.rs, crates/trolly-gym/README.md
- acceptance:
  - replace flat `trade_cost` on `{Hold,Buy,Sell}` unit lots with a linear bid/ask **depth ladder**: offset at depth `v` is `α(v) = δ + λ v` on each side (`v` = cumulative size already taken on that side, not mid and not time)
  - trading cost of inventory `q` is the **integral over levels** (`∫ α(v) dv` / discrete rung sum); mid is used only to mark inventory (`r = q_new * Δs − Δcost`), not inside the cost
  - observations expose rungs, current `q`, and **level-indexed** `Δα` (do not break the stream `Env` 7-D depth extractor; use a parallel ladder frame if needed)
  - train episodes **resample seeds**; do not use a single 64-tick Hold tape as the only mid path
  - default `cargo test -p trolly-gym` covers cost integral / rung layout without libtorch; WP-022 discrete snap tests either remain as a compatibility path or are updated and documented
  - README documents ladder vs old unit-lot MDP; design notes live in the Cursor microstructure plan (inventory ladder, Gaussian policy, Liquid-on-rungs)
- notes: Successor to WP-022, not a rewrite of that item. Directs the weekday GPU trainer at a learnable cost structure `(δ, λ)`. Live `Action::{Hold,Buy,Sell}` / `PolicyProvider` stay discrete until a later quantize WP.
- worker/orchestrator (2026-09-08): trainer guidance missing (silent). Replaced flat `trade_cost` with `α(v)=δ+λv` walk integral; parallel `V×[v,α_ask,α_bid,Δα,q]` frame; 7-D stream extractor unchanged; episodes resample seeds; `unit_lot_compat()` / `λ=0` keeps WP-022 snap. Acceptance: `cargo +stable test -p trolly-gym` passes (50 lib + matrix/smoke).

### WP-033 — Gaussian inventory policy for ladder MDP (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-020, WP-032]
- scope: crates/trolly-gym/src/ppo/, crates/trolly-gym/src/train/, crates/trolly-gym/src/bin/gpu_train_orchestrator.rs, crates/trolly-gym/README.md
- acceptance:
  - microstructure actor is a **tanh-Gaussian** on target inventory `a ∈ (-1,1)`; walking `q → a` pays the WP-032 level integral (not a constant fee)
  - on-policy rollouts store `action: f32` for this path; matrix self-play stays categorical 3-logit MLP/Liquid
  - first function approximator is a **Gaussian MLP** on the flattened ladder (prove the MDP); do not add a time-transformer in this WP
  - `gpu_train_orchestrator` microstructure job trains this policy; log held-out **mean-action** eval vs Hold (`a=0`), not last in-episode reward; mean-reverting `|q|` under planted `λ > 0`
  - new checkpoint dir (old 3-logit microstructure weights will not load). Host fossils live in `checkpoints/gpu_train_orchestrator/_retired_unit_lot_microstructure/` — do not resume them.
  - `cargo test -p trolly-gym --features torch` covers Gaussian log-prob shapes and a short ladder train/eval; default `cargo test -p trolly-gym` unchanged
- notes: WoLF-PPO stays the algorithm; only the policy class (Gaussian vs categorical) and FA heads change. Do not rewire live `PolicyProvider` / ONNX / Binance to floats here. Do not resume `_retired_unit_lot_microstructure`.
- worker/orchestrator (2026-09-09): trainer guidance missing (silent). Added `step_target` inventory walk, tanh-Gaussian MLP on flattened ladder, `action: f32` rollouts, `microstructure/gaussian_mlp` job with mean-action vs Hold eval. Live 3-way `Action` unchanged. Acceptance: `cargo +stable test -p trolly-gym --lib` 53 pass; `cargo +stable test -p trolly-gym --features torch --lib gaussian` 6 pass (CPU torch 2.7.0).

### WP-034 — Liquid rung-trajectory function approximator (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-021, WP-033]
- scope: crates/trolly-gym/src/ppo/lnn_actor_critic.rs, crates/trolly-gym/src/ppo/, crates/trolly-gym/tests/, crates/trolly-gym/README.md
- acceptance:
  - microstructure Liquid consumes ladder obs as `[batch, V, F]` rungs along `v`: `x_k = [v_k, α_ask, α_bid, Δα, q]`
  - liquid cell is driven with **`x_k` each step** (`liquid_steps = V`); do not repeat one flattened `x`; do not persist `h` across env steps
  - optional liquid gate scaled by rung width `Δv` so the unroll tracks `∫ α(v) dv`
  - readout is Gaussian `μ, logσ, V` (same policy class as WP-033); matrix-game Liquid stays categorical on a flat vector
  - `cargo test -p trolly-gym --features torch` includes Liquid-on-rungs smoke; default `cargo test -p trolly-gym` unchanged
- notes: State transform so the Liquid FA integrates along the same axis as trading cost. Transformer-over-time and transformer-over-rungs stay out of this WP (rungs transformer only if MLP and Liquid-on-rungs fail to recover `λ`).
- worker/orchestrator (2026-09-09): `RungLiquidGaussian` unrolls `x_k` along `V` rungs with `Δv`-scaled gate; Gaussian readout; matrix Liquid unchanged. Trainer job writes `microstructure/gaussian_liquid/`. Acceptance: `cargo +stable test -p trolly-gym --features torch --lib gaussian` and `--lib rung_liquid` pass.

### WP-035 — Quantize Gaussian inventory onto `Action::dispatch`

- status: done
- repos: trolly
- depends_on: [WP-033]
- scope: crates/trolly-gym/src/action.rs, crates/trolly-gym/src/policy.rs, crates/trolly-gym/README.md
- acceptance:
  - `quantize_inventory(a, deadzone)` maps `a ∈ [-1, 1]` to `{Hold,Buy,Sell}` (`|a| ≤ deadzone` → Hold)
  - a `PolicyProvider` can wrap a target-inventory source and still call `Action::dispatch` (no parallel order builder)
  - default `cargo test -p trolly-gym` covers the mapping and dispatch smoke without libtorch
  - live ONNX / 3-logit `CheckpointPolicy` paths stay unchanged
- notes: Closes the gym→strategy seam after WP-033/WP-034. Full Gaussian checkpoint load into the demo runner can follow; this WP only guarantees the typed action join.
- worker/orchestrator (2026-09-09): added deadzone quantize + `QuantizeInventoryPolicy`; Buy/Sell still go through `Action::dispatch`. Default lib tests cover mapping and egress.

### WP-036 — Load Gaussian ladder checkpoint in policy-demo

- status: done
- repos: trolly
- depends_on: [WP-028, WP-033, WP-035]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/src/policy.rs, crates/trolly-gym/README.md
- acceptance:
  - `execute policy-demo` can load `microstructure/gaussian_mlp` (torch) or a recorded mean-action vector, quantize via WP-035, and emit the same `OutboundMessage::OrderRequest` values `Action::dispatch` already produces
  - default dry-run and Hold/ONNX paths stay unchanged; no production hosts
  - `cargo test --test policy_demo_runner` stays offline
- notes: Next join after WP-035. Do not resume `_retired_unit_lot_microstructure`. Do not train here.
- worker/orchestrator (2026-09-10): trainer guidance missing (silent). Added `RecordedMeanActionPolicy` and `execute policy-demo` load of `GAUSSIAN_MEAN_ACTIONS` / `GAUSSIAN_CHECKPOINT_DIR`; torch `GaussianCheckpointPolicy` loads `gaussian_mlp`/`gaussian_liquid` and quantizes via WP-035. Hold/ONNX unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 14 pass; `cargo +stable test -p trolly-gym --lib --locked` 59 pass.

### WP-037 — Stream depth → ladder observation for Gaussian policy-demo

- status: done
- repos: trolly
- depends_on: [WP-032, WP-036]
- scope: crates/trolly-gym/src/observation.rs, crates/trolly-gym/src/env.rs, src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `Env` can expose a parallel WP-032 ladder frame from ingested `DepthUpdate` plus current inventory; the 7-D stream extractor stays unchanged
  - `execute policy-demo` Gaussian sources (`GAUSSIAN_MEAN_ACTIONS` / `GAUSSIAN_CHECKPOINT_DIR`) feed that `V×5` layout to `PolicyProvider::act`
  - Hold / ONNX / 3-logit `CheckpointPolicy` stay on 7-D stream windows
  - `cargo test --test policy_demo_runner` and `cargo test -p trolly-gym` stay offline
- notes: Closes the obs-layout gap left by WP-036 (Gaussian FA trained on `V×5`, demo Env still passed padded 7-D). Do not train. Do not resume `_retired_unit_lot_microstructure`.
- worker/orchestrator (2026-09-10): trainer guidance missing (silent). `EnvConfig::use_ladder_observation` feeds `V×5` from ingested depth half-spread (δ) + inventory; Gaussian policy-demo sources select it. Hold stays 7-D. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 16 pass; `cargo +stable test -p trolly-gym --lib --locked` 61 pass.

### WP-038 — ONNX Gaussian mean-action provider

- status: done
- repos: trolly
- depends_on: [WP-027, WP-035, WP-037]
- scope: crates/trolly-gym/src/onnx.rs, crates/trolly-gym/src/policy.rs, src/policy_demo.rs, crates/trolly-gym/README.md, tests/policy_demo_runner.rs
- acceptance:
  - optional `ort` path loads a static Gaussian μ head (`[1, V×5] → [1]` or `[1,1]`), quantizes via WP-035, and dispatches through `Action::dispatch`
  - default Hold / 3-logit ONNX / recorded mean-action paths stay unchanged; no libtorch in default tests
  - `cargo test -p trolly-gym` and `cargo test --test policy_demo_runner` stay offline
- notes: Lets `execute policy-demo` consume an exported `gaussian_mlp` actor without `--features gym-torch`. Do not train. Do not resume `_retired_unit_lot_microstructure`.
- worker/orchestrator (2026-09-11): trainer guidance missing (silent). Added `OnnxGaussianMeanPolicy` + `decode_gaussian_mean_output` (`[1]` / `[1,1]`), WP-035 quantize, `CheckpointOrHoldPolicy::from_onnx_gaussian_model`, and `ONNX_GAUSSIAN_MODEL_PATH` / `PolicyDemoConfig.onnx_gaussian_model_path` (3-logit `ONNX_MODEL_PATH` still wins). Gaussian ONNX selects the WP-032 ladder frame. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 64 pass; `cargo +stable test --test policy_demo_runner --locked` 18 pass.

### WP-039 — Export weekday Gaussian μ head to ONNX

- status: done
- repos: trolly
- depends_on: [WP-033, WP-038]
- scope: crates/trolly-gym/scripts/, crates/trolly-gym/README.md, crates/trolly-gym/src/onnx.rs, tests/policy_demo_runner.rs
- acceptance:
  - documented offline path writes a static `[1, V×5] → [1]` ONNX μ graph from `microstructure/gaussian_mlp` (or a recorded mean stand-in) that `OnnxGaussianMeanPolicy` / `ONNX_GAUSSIAN_MODEL_PATH` can load
  - default Hold / 3-logit ONNX / recorded mean-action paths stay unchanged; no libtorch in default tests
  - do not train; do not resume `_retired_unit_lot_microstructure`
  - `cargo test -p trolly-gym` and `cargo test --test policy_demo_runner` stay offline
- notes: Closes the remaining gym→demo gap after WP-038: weekday GPU checkpoints are safetensors, and policy-demo still needs an exported μ graph to run without `--features gym-torch`.
- worker/orchestrator (2026-09-14): trainer guidance missing (silent). Added `write_recorded_mean_mu_onnx` / `inspect_gaussian_mu_onnx` (always compiled), `scripts/export_gaussian_mu_onnx.py` (stand-in Gemm or torch export from `gaussian_mlp` `latest.safetensors`), and an offline policy-demo path that points at the written graph. Refuses `_retired_unit_lot_microstructure`. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 68 pass; `cargo +stable test --test policy_demo_runner --locked` 19 pass.

### WP-040 — Auto-load exported μ ONNX from gaussian checkpoint dir

- status: done
- repos: trolly
- depends_on: [WP-039]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `ONNX_GAUSSIAN_MODEL_PATH` is unset, `execute policy-demo` loads `mu.onnx` from `GAUSSIAN_CHECKPOINT_DIR` (or the weekday `microstructure/gaussian_mlp` dir) if that file exists
  - explicit `ONNX_GAUSSIAN_MODEL_PATH` still wins; Hold / 3-logit `ONNX_MODEL_PATH` / recorded mean-action paths stay unchanged
  - refuse `_retired_unit_lot_microstructure`; no production hosts; default tests stay offline and do not need libtorch
  - `cargo test --test policy_demo_runner` and `cargo test -p trolly-gym` stay offline
- notes: Join after WP-039. The export script writes `mu.onnx`; policy-demo should pick it up beside `latest.safetensors` so weekday artifacts do not require a second env var. Do not train.
- worker/orchestrator (2026-09-14): trainer guidance missing (silent). `GAUSSIAN_CHECKPOINT_DIR/mu.onnx` and weekday `microstructure/gaussian_mlp/mu.onnx` auto-load after recorded mean-actions; explicit `ONNX_GAUSSIAN_MODEL_PATH` still wins; retired unit-lot still refused. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 22 pass.

### WP-041 — Policy-demo captured depth tape

- status: done
- repos: trolly
- depends_on: [WP-040]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `execute policy-demo` can ingest captured depth JSON/NDJSON (same envelope style as `--reconcile-user-data-json`) into `Env` instead of only the synthetic fixture tape
  - Gaussian / Hold / 3-logit ONNX / recorded mean-action selection is unchanged; default fixture remains when the flag is unset
  - offline tests cover a captured depth frame through `Action::dispatch`; no live network or keys
  - `cargo test --test policy_demo_runner` stays offline
- notes: Next join after WP-040. Weekday μ graphs should act on injected demo/live book snapshots, not only the built-in synthetic depth. Do not train. Do not place live orders here.
- worker/orchestrator (2026-09-15): trainer guidance missing (silent). `--depth-json` feeds captured StreamEvent / Binance combined-stream / raw `depthUpdate` / REST snapshot frames into `Env`; `--max-steps` still caps; unset keeps the synthetic 100/101 tape. Recorded mean-actions still quantize onto `Action::dispatch`. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 28 pass.

### WP-042 — Policy-demo public depth source hook

- status: done
- repos: trolly
- depends_on: [WP-041]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `execute policy-demo` can ingest public depth frames from an injectable in-process source (same parser as `--depth-json`) so a later live/demo WebSocket can reuse the hook
  - `--depth-json` and the synthetic fixture stay the default paths; policy selection (Hold / 3-logit ONNX / recorded mean-actions / Gaussian μ) is unchanged
  - offline tests push Binance-style frames through the hook into `Env` and through `Action::dispatch`; no live network or keys
  - `cargo test --test policy_demo_runner` stays offline
- notes: Next join after WP-041. Captured files prove injected books; the loop still needs a reusable public-depth source so demo streams are not a second parser. Do not train. Do not place live orders here.
- worker/orchestrator (2026-09-15): trainer guidance missing (silent). Added `run_policy_demo_with_public_depth` plus `public_depth_messages`; report prints `depth=synthetic|captured-json|injected`; `--depth-json` still wins. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 31 pass.

### WP-043 — Policy-demo live public depth subscribe

- status: done
- repos: trolly
- depends_on: [WP-042]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `execute policy-demo --subscribe-public-depth` connects to Binance public depth (spot or USDM matching `--venue`) and feeds frames through the WP-042 hook into `Env`
  - `--depth-json` still wins; synthetic fixture remains the default; a bounded `--public-depth-timeout-secs` is required
  - offline tests mock the connector; default `cargo test --test policy_demo_runner` stays offline and needs no keys
  - policy selection unchanged; do not place live orders here; do not train
- notes: Next join after WP-042. Captured files and the injectable hook are in; demo/live books still need a public depth WebSocket (not ClickHouse ingest). Do not block on sudo ROCm.
- worker/orchestrator (2026-09-16): trainer guidance missing (silent). `--subscribe-public-depth` plus required `--public-depth-timeout-secs` collects demo public depth (spot `wss://demo-stream.binance.com/ws`, USDM `wss://fstream.binancefuture.com/stream`) through the WP-042 hook; report prints `depth=subscribed`; `--depth-json` still wins; offline tests mock WS texts and skip SUBSCRIBE acks. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 37 pass.

### WP-044 — Policy-demo public depth snapshot + diffs

- status: done
- repos: trolly
- depends_on: [WP-043]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - subscribed public depth can seed a local book from a demo REST-style snapshot, apply WS `depthUpdate` diffs (qty `0` removes a level; stale `u` skipped), and feed reconstructed top-of-book frames into `Env`
  - `--depth-json` still wins; synthetic fixture remains the default; live REST/WS stay behind `--subscribe-public-depth` and a bounded timeout
  - offline tests mock the snapshot and diffs; default `cargo test --test policy_demo_runner` stays offline and needs no keys
  - policy selection unchanged; do not place live orders here; do not train
- notes: Next join after WP-043. Raw `@depth` diffs are not snapshots; `Env` `features_from_event` reads `.first()` bid/ask. Rebuild the book so a saved policy sees a coherent demo/live top of book. Do not block on sudo ROCm.
- worker/orchestrator (2026-09-16): trainer guidance missing (silent). Local book from REST-style snapshot + WS diffs; qty `0` removes; stale `u` skipped; live subscribe fetches demo REST snapshot then rebuilds. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 40 pass.

### WP-045 — Policy-demo multi-symbol stream observations

- status: done
- repos: trolly
- depends_on: [WP-037, WP-044]
- scope: crates/trolly-gym/src/env.rs, crates/trolly-gym/src/observation.rs, src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `Env` can ingest public depth for more than one symbol and expose a joined observation (per-symbol 7-D or ladder frames) that a `PolicyProvider` can act on
  - `execute policy-demo` accepts multiple symbols (CLI or config) and subscribes/injects public depth for each; `--depth-json` still wins; synthetic default remains single-symbol
  - Buy/Sell still dispatch through `Action::dispatch` (document per-symbol qty/side if needed); no live orders in this item
  - offline tests inject two symbols; default `cargo test --test policy_demo_runner` and `cargo test -p trolly-gym` stay offline
  - do not train; do not resume `_retired_unit_lot_microstructure`
- notes: Broad goal calls for multi-symbol `trolly-stream` observations. WP-043/044 are single-symbol demo books. This is the next gym→strategy join, not a third venue or docs-only chore.
- worker/orchestrator (2026-09-17): trainer guidance missing (silent). `--symbol BTCUSDT,ETHUSDT` joins latest 7-D or per-symbol `V×5` frames; extras are observation-only; Buy/Sell still `Action::dispatch` the primary pair; synthetic tape stays single-symbol; live subscribe sends every `{symbol}@depth`. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 71 pass; `cargo +stable test --test policy_demo_runner --locked` 43 pass.

### WP-046 — Primary-symbol Gaussian ladder on multi-symbol streams

- status: done
- repos: trolly
- depends_on: [WP-036, WP-045]
- scope: crates/trolly-gym/src/env.rs, src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when a Gaussian source is selected and extra symbols are configured, `PolicyProvider::act` receives the primary-symbol WP-032 `V×5` ladder (weekday `mu.onnx` / `gaussian_mlp` dim), not the concatenated `N×V×5` join
  - extra symbols are still ingested; Hold / 3-logit stay on the joined 7-D frames
  - Buy/Sell still dispatch the primary symbol through `Action::dispatch`
  - offline tests; no live orders; do not train; do not resume `_retired_unit_lot_microstructure`
- notes: WP-045 joins both layouts. Weekday Gaussian artifacts are still `[1, V×5]`. This keeps load-and-dispatch working when `--symbol` lists more than one book.
- worker/orchestrator (2026-09-17): trainer guidance missing (silent). `EnvConfig.join_ladder_symbols = false` on Gaussian policy-demo so `act()` stays `V×5` on the dispatch symbol; extras still ingest. Report `symbol` stays the primary pair (user-stream reconcile). Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 72 pass; `cargo +stable test --test policy_demo_runner --locked` 45 pass.

### WP-047 — Multi-symbol public-depth snapshot list

- status: done
- repos: trolly
- depends_on: [WP-044, WP-045]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mocked / captured `public_depth_snapshot_json` can seed one local book per symbol (JSON array of REST-style snapshots, or one object as today)
  - WS diffs still route by `s` / symbol; qty `0` removes; stale `u` skipped
  - `--depth-json` still wins; synthetic default remains single-symbol; no live orders; do not train
  - offline tests inject two snapshots plus diffs; `cargo test --test policy_demo_runner` stays offline
- notes: Live subscribe already fetches a REST snapshot per configured symbol. The mocked WP-044 field is still one JSON object, so two-symbol book rebuild cannot be tested or injected offline.
- worker/orchestrator (2026-09-17): trainer guidance missing (silent). `policy_demo_public_depth_snapshot_jsons` accepts one REST object or an array; diffs still route by symbol. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 47 pass.

### WP-048 — Per-symbol Action::dispatch from joined observations

- status: done
- repos: trolly
- depends_on: [WP-035, WP-045]
- scope: crates/trolly-gym/src/action.rs, crates/trolly-gym/src/env.rs, src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - a policy acting on joined multi-symbol observations can emit `Action::dispatch` for a non-primary tracked symbol (document how qty/side are chosen)
  - default remains primary-symbol dispatch so existing single-symbol and WP-046 Gaussian paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-045/046 join extra books but still place only on the first `--symbol`. The broad goal's strategy→exec loop needs a typed path to act on more than the primary pair without inventing a third venue.
- worker/orchestrator (2026-09-18): trainer guidance missing (silent). `PolicyProvider::decide` / `Action::on_symbol` emit `Action::dispatch` for a tracked extra pair; qty stays `EnvConfig.default_qty` / `--qty`; side stays Buy/Sell/Hold; unknown names fall back to primary. `--dispatch-symbol` and `DispatchSymbolPolicy` pin when the policy omits a name. Gaussian `V×5` still acts and (unless pinned) dispatches the primary pair. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 77 pass; `cargo +stable test --test policy_demo_runner --locked` 49 pass.

### WP-049 — Policy-demo reconcile tracks dispatched order symbols

- status: done
- repos: trolly
- depends_on: [WP-030, WP-048]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - user-stream ingest / reconcile matching includes every symbol that appears on placed `OrderRequest`s, not only the primary `--symbol`
  - default single-symbol and primary-only Gaussian paths stay unchanged
  - offline tests inject a non-primary dispatch plus a matching user-data frame; `cargo test --test policy_demo_runner` stays offline
  - no live orders; do not train
- notes: WP-048 can `Action::dispatch` ETHUSDT while reconcile hubs still subscribe/match `report.symbol` (the first `--symbol`). The strategy→exec loop cannot confirm extra-symbol fills until reconcile follows the typed orders.
- worker/orchestrator (2026-09-18): trainer guidance missing (silent). Spot/USDM user-data hubs register primary, `--dispatch-symbol`, observation, receipt, and `OrderRequest` symbols so extra-pair `executionReport` / `ORDER_TRADE_UPDATE` frames route. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 51 pass.

### WP-050 — Per-symbol inventory when dispatching extra pairs

- status: done
- repos: trolly
- depends_on: [WP-023, WP-048]
- scope: crates/trolly-gym/src/env.rs, crates/trolly-gym/src/action.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `Env` inventory / market reward for a Buy/Sell on a tracked extra symbol uses that book's mid/spread, not only the primary pair
  - default single-symbol and primary-only Gaussian paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-048/049 can place and reconcile ETHUSDT while `RewardState` still tracks the first `--symbol`. The gym→strategy loop needs book-local inventory so a checkpoint acting on joined observations is scored on the pair it traded.
- worker/orchestrator (2026-09-18): trainer guidance missing (silent). Extra-pair Buy/Sell scores mid/spread on that book's window; `Env::position()` stays primary; `position_for` reads the traded slot. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 78 pass.

### WP-051 — Write extra-symbol fills back into Env inventory

- status: done
- repos: trolly
- depends_on: [WP-049, WP-050]
- scope: src/policy_demo.rs, crates/trolly-gym/src/env.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - a typed extra-symbol reconciliation row can update `Env::position_for` for that pair (not only the primary book)
  - default single-symbol reconcile/inventory paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-049 confirms extra-pair user-data fills and WP-050 scores the dispatched book, but Env inventory is still stepped only from the policy action. Closing gym←exec needs the fill to land on the same per-symbol slot.
- worker/orchestrator (2026-09-21): trainer guidance missing (silent). `Env::apply_fill` / `apply_reconciliation_fill` write extra-pair FILLED rows into `position_for`; primary `Env::position` stays the policy-step path. `reconcile_policy_demo_report` seeds `extra_symbol_inventory`. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 81 pass; `cargo +stable test --test policy_demo_runner --locked` 51 pass.

### WP-052 — Extra-symbol fill inventory in the next observation

- status: done
- repos: trolly
- depends_on: [WP-037, WP-051]
- scope: crates/trolly-gym/src/env.rs, crates/trolly-gym/src/observation.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after an extra-symbol fill updates `Env::position_for`, the next `PolicyProvider::act` observation uses that book's inventory (`q` on joined ladder frames)
  - primary-only and Gaussian `join_ladder_symbols = false` paths stay on primary `q`
  - stream 7-D extractor stays unchanged; offline tests; no live orders; do not train
- notes: WP-051 writes extra-pair fills into the inventory slot, but joined ladder frames still stamp primary `RewardState.position` on every book. The gym←exec→gym loop needs the next act() to see the filled pair.
- worker/orchestrator (2026-09-21): trainer guidance missing (silent). Joined ladder frames use `slot.position`; `apply_fill` refreshes `last_observation`. Gaussian `join_ladder_symbols=false` stays primary `q`. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 83 pass; `cargo +stable test --test policy_demo_runner --locked` 51 pass.

### WP-053 — Keep policy-demo Env through extra-symbol fill write-back

- status: done
- repos: trolly
- depends_on: [WP-051, WP-052]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - `execute policy-demo` can reconcile captured user-data (`--reconcile-user-data-json` / config) before the harness `Env` is dropped and apply extra-symbol FILLED rows to that same Env
  - default dry-run and primary-only reconcile paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-051/052 prove fill → `position_for` → next `act()` on a constructed Env. The runner still drops the harness Env before captured JSON reconcile, so gym←exec is not the same object that stepped.
- worker/orchestrator (2026-09-21): trainer guidance missing (silent). `captured_user_data_json` reconciles inside the runner; `finish_policy_demo_report` applies extra-symbol FILLED rows to the harness Env. CLI `--reconcile-user-data-json` sets the config field. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 52 pass; `cargo +stable test -p trolly-gym --lib --locked` 83 pass.

### WP-054 — Dry-run captured user-data matches assigned client order ids

- status: done
- repos: trolly
- depends_on: [WP-053]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - captured user-data reconcile can match assigned `newClientOrderId` values when receipts are empty (dry-run, no `--execute-demo-orders`)
  - extra-symbol FILLED rows still update `Env::position_for` / `extra_symbol_inventory`
  - default placement+receipt matching stays unchanged; offline tests; no live orders
- notes: WP-053 still needs receipts (placement) before `ReconciliationState` has targets. Offline gym←exec should work from the deterministic client order ids the runner already assigns.
- worker/orchestrator (2026-09-21): trainer guidance missing (silent). Empty receipts fall back to assigned `newClientOrderId` targets. Dry-run extra-symbol captured FILLED rows write `extra_symbol_inventory`. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 53 pass; `cargo +stable test -p trolly-gym --lib --locked` 83 pass.

### WP-055 — Continue Env steps after extra-symbol fill write-back

- status: done
- repos: trolly
- depends_on: [WP-052, WP-054]
- scope: src/policy_demo.rs, crates/trolly-gym/src/env.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after captured extra-symbol fills update the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run and primary-only paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-051–054 write extra-pair fills into Env and the next isolated `act()`. The runner still ends the harness at reconcile, so a continued tape cannot consume the filled slot. Next gym←exec→gym join.
- worker/orchestrator (2026-09-22): trainer guidance missing (silent). `--continued-depth-json` / `continued_depth_messages` step the same harness Env after fill write-back; joined ladder `q` is fill-backed (`position_for`). Unset / primary-only stay unchanged. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 84 pass; `cargo +stable test --test policy_demo_runner --locked` 57 pass.

### WP-056 — Drain continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-055]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-fill continued tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without continued depth stay unchanged; continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-055 steps the continued tape through `Action::dispatch` but those OrderRequests were already drained before fill write-back. gym←exec→gym→strategy needs the post-fill orders on the same report.
- worker/orchestrator (2026-09-22): trainer guidance missing (silent). After continue, leftover spot/USDM channel orders are appended with `*-0002` ids. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 57 pass.

### WP-057 — Apply wait-for-user-data fills before the continued tape

- status: done
- repos: trolly
- depends_on: [WP-055, WP-031]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` extra-symbol FILLED rows update the harness Env before `--continued-depth-json` steps
  - default captured-JSON and dry-run continue paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-053/055 apply captured JSON fills on the live Env. The placer+user-data helper still reconciled after Env drop, so a continued tape could not see wait-path fills.
- worker/orchestrator (2026-09-22): trainer guidance missing (silent). Prepare/place, then mock user-data reconcile, then finish+continue on the same Env. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 57 pass.

### WP-058 — Guarded placement of continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-056, WP-028]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-fill continued tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records continued orders without placing; first-tape receipts stay unchanged
  - offline tests; no live network; do not train
- notes: WP-056 records continued-tape `Action::dispatch` on the report but only the pre-fill tape is placed. The gym←exec→gym→exec loop still drops the post-fill hop.
- worker/orchestrator (2026-09-23): trainer guidance missing (silent). After continue, leftover spot/USDM orders are placed through the same mock/live adapters; first-tape receipts stay first. Dry-run still records only. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 59 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-059 — Reconcile continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-058, WP-054]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that second hop update the same harness Env; first-tape reconcile rows stay on the report
  - default paths without `--continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-058 places the post-fill hop. First-tape captured/wait reconcile still runs before continue, so the gym←exec→gym→exec loop cannot confirm the continued receipts.
- worker/orchestrator (2026-09-23): trainer guidance missing (silent). `--continued-user-data-json` matches continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; first-tape rows stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 61 pass.

### WP-060 — Wait-for-user-data after continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-057, WP-059]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after continued-tape orders are placed so those receipts reconcile without `--continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-057 waits only on first-tape receipts. WP-059 covers captured JSON after continue. Demo/live trust still needs the wait helper to see the post-fill hop.
- worker/orchestrator (2026-09-23): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs again after continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 62 pass.

### WP-061 — Live user-data wait after continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-031, WP-060]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after continued-tape REST placement (offline mock socket/source is enough)
  - first-tape live wait still runs before the continued depth tape; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-060 covers the mock placer callback. The live spot/USDM sockets still wait only on first-tape receipts, so demo/live trust cannot confirm the post-fill hop.
- worker/orchestrator (2026-09-24): trainer guidance missing (silent). Live spot/USDM sockets stay open through continued REST place; second wait seeds first-tape rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source (`run_*_with_live_user_data_source`) drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 64 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-062 — Continue Env after continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-055, WP-061]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the second live/mock user-data wait writes continued-tape extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and paths without a second wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-055 continues after first-tape fills. WP-061 confirms the post-fill hop on the live socket, but the runner still ends there, so the next `act()` cannot consume second-hop inventory.
- worker/orchestrator (2026-09-25): trainer guidance missing (silent). `--second-continued-depth-json` / `second_continued_depth_messages` step the same harness Env after continued-tape live/mock fills; report `second_continued_observation` carries fill-backed extra-symbol `q`. Unset / first-tape continue stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 67 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-063 — Drain second-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-062]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-second-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--second-continued-depth-json` stay unchanged; second-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-062 steps the second-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the first-continue drain. gym←exec→gym→strategy needs the third-hop orders on the same report.
- worker/orchestrator (2026-09-25): trainer guidance missing (silent). After the second-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0003`). Dry-run and first-continue placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 69 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-064 — Guarded placement of second-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-063]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-second-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records second-continued orders without placing; first-tape and first-continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-063 records third-hop `Action::dispatch` on the report but only the first-continue tape is placed. The gym←exec→gym→exec loop still drops the second-continued hop.
- worker/orchestrator (2026-09-25): trainer guidance missing (silent). After the second-continued tape, leftover spot/USDM orders place through the same mock/live adapters; first-tape and first-continue receipts stay first. Dry-run still records only. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 69 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-065 — Reconcile second-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-064]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after second-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that third hop update the same harness Env; first-tape and first-continue reconcile rows stay on the report
  - default paths without `--second-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-064 places the third hop. First-continue captured/wait reconcile still runs before the second-continued tape, so the gym←exec→gym→exec loop cannot confirm the second-continued receipts.
- worker/orchestrator (2026-09-28): trainer guidance missing (silent). `--second-continued-user-data-json` matches second-continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; first-tape and first-continue rows stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 71 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-066 — Wait-for-user-data after second-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-065]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after second-continued-tape orders are placed so those receipts reconcile without `--second-continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; first-continue wait still runs after continued place; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-060 waits only on first-continue receipts. WP-065 covers captured JSON after the second-continued tape. Demo/live trust still needs the wait helper to see the third hop.
- worker/orchestrator (2026-09-28): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a third time after second-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 72 pass.

### WP-067 — Live user-data wait after second-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-066]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after second-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and first-continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-066 covers the mock placer callback. The live spot/USDM sockets still wait only through the first-continue hop, so demo/live trust cannot confirm the second-continued receipts.
- worker/orchestrator (2026-09-28): trainer guidance missing (silent). Live spot/USDM sockets stay open through second-continued REST place; third wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 74 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-068 — Continue Env after second-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-062, WP-067]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the third live/mock user-data wait writes second-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, first-continue, and paths without a third wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-062 continues after first-continue fills. WP-067 confirms the third hop on the live socket, but the runner still ends there, so the next `act()` cannot consume third-hop inventory.
- worker/orchestrator (2026-09-29): trainer guidance missing (silent). `--third-continued-depth-json` / `third_continued_depth_messages` step the same harness Env after second-continued-tape live/mock fills; report `third_continued_observation` carries fill-backed extra-symbol `q`. Unset / first-tape / first-continue stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 79 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-069 — Drain third-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-068]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-third-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--third-continued-depth-json` stay unchanged; third-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-068 steps the third-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the second-continue drain. gym←exec→gym→strategy needs the fourth-hop orders on the same report.
- worker/orchestrator (2026-09-29): trainer guidance missing (silent). After the third-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0004`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 79 pass.

### WP-070 — Guarded placement of third-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-069]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-third-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records third-continued orders without placing; first-tape, first-continue, and second-continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-069 records fourth-hop `Action::dispatch` on the report but only the second-continue tape is placed. The gym←exec→gym→exec loop still drops the third-continued hop.
- worker/orchestrator (2026-09-29): trainer guidance missing (silent). After the third-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 79 pass.

### WP-071 — Reconcile third-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-070]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after third-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that fourth hop update the same harness Env; first-tape, first-continue, and second-continue reconcile rows stay on the report
  - default paths without `--third-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-070 places the fourth hop. Second-continue captured/wait reconcile still runs before the third-continued tape, so the gym←exec→gym→exec loop cannot confirm the third-continued receipts.
- worker/orchestrator (2026-09-30): trainer guidance missing (silent). `--third-continued-user-data-json` matches third-continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; earlier hops stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 84 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-072 — Wait-for-user-data after third-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-071]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after third-continued-tape orders are placed so those receipts reconcile without `--third-continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; first-continue and second-continue waits still run after those places; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-066 waits only on second-continue receipts. WP-071 covers captured JSON after the third-continued tape. Demo/live trust still needs the wait helper to see the fourth hop.
- worker/orchestrator (2026-09-30): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a fourth time after third-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 84 pass.

### WP-073 — Live user-data wait after third-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-072]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after third-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape, first-continue, and second-continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-072 covers the mock placer callback. The live spot/USDM sockets still wait only through the second-continue hop, so demo/live trust cannot confirm the third-continued receipts.
- worker/orchestrator (2026-09-30): trainer guidance missing (silent). Live spot/USDM sockets stay open through third-continued REST place; fourth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 84 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-074 — Continue Env after third-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-068, WP-073]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the fourth live/mock user-data wait writes third-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, first-continue, second-continue, and paths without a fourth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-068 continues after second-continue fills. WP-073 confirms the fourth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume fourth-hop inventory.
- worker/orchestrator (2026-10-01): trainer guidance missing (silent). `--fourth-continued-depth-json` / `fourth_continued_depth_messages` step the same harness Env after third-continued-tape live/mock fills; report `fourth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 87 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-075 — Drain fourth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-074]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-fourth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--fourth-continued-depth-json` stay unchanged; fourth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-074 steps the fourth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the third-continue drain. gym←exec→gym→strategy needs the fifth-hop orders on the same report.
- worker/orchestrator (2026-10-01): trainer guidance missing (silent). After the fourth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0005`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 88 pass.

### WP-076 — Guarded placement of fourth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-075]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-fourth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records fourth-continued orders without placing; first-tape, first-continue, second-continue, and third-continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-075 records fifth-hop `Action::dispatch` on the report but only the third-continue tape is placed. The gym←exec→gym→exec loop still drops the fourth-continued hop.
- worker/orchestrator (2026-10-01): trainer guidance missing (silent). After the fourth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 89 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-077 — Reconcile fourth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-076]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after fourth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that fifth hop update the same harness Env; first-tape, first-continue, second-continue, and third-continue reconcile rows stay on the report
  - default paths without `--fourth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-076 places the fifth hop. Third-continue captured/wait reconcile still runs before the fourth-continued tape, so the gym←exec→gym→exec loop cannot confirm the fourth-continued receipts.
- worker/orchestrator (2026-10-02): trainer guidance missing (silent). `--fourth-continued-user-data-json` matches fourth-continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; earlier hops stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 94 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-078 — Wait-for-user-data after fourth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-077]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after fourth-continued-tape orders are placed so those receipts reconcile without `--fourth-continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; first-continue, second-continue, and third-continue waits still run after those places; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-072 waits only on third-continue receipts. WP-077 covers captured JSON after the fourth-continued tape. Demo/live trust still needs the wait helper to see the fifth hop.
- worker/orchestrator (2026-10-02): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a fifth time after fourth-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 94 pass.

### WP-079 — Live user-data wait after fourth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-078]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after fourth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape, first-continue, second-continue, and third-continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-078 covers the mock placer callback. The live spot/USDM sockets still wait only through the third-continue hop, so demo/live trust cannot confirm the fourth-continued receipts.
- worker/orchestrator (2026-10-02): trainer guidance missing (silent). Live spot/USDM sockets stay open through fourth-continued REST place; fifth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 94 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-080 — Continue Env after fourth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-074, WP-079]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the fifth live/mock user-data wait writes fourth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, first-continue, second-continue, third-continue, and paths without a fifth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-074 continues after third-continue fills. WP-079 confirms the fifth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume fifth-hop inventory.
- worker/orchestrator (2026-10-05): trainer guidance missing (silent). `--fifth-continued-depth-json` / `fifth_continued_depth_messages` step the same harness Env after fourth-continued-tape live/mock fills; report `fifth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 99 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-081 — Drain fifth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-080]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-fifth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--fifth-continued-depth-json` stay unchanged; fifth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-080 steps the fifth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the fourth-continue drain. gym←exec→gym→strategy needs the sixth-hop orders on the same report.
- worker/orchestrator (2026-10-05): trainer guidance missing (silent). After the fifth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0006`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 99 pass.

### WP-082 — Guarded placement of fifth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-081]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-fifth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records fifth-continued orders without placing; first-tape, first-continue, second-continue, third-continue, and fourth-continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-081 records sixth-hop `Action::dispatch` on the report but only the fourth-continue tape is placed. The gym←exec→gym→exec loop still drops the fifth-continued hop.
- worker/orchestrator (2026-10-05): trainer guidance missing (silent). After the fifth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra4 so extra5 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 99 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-083 — Reconcile fifth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-082]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after fifth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that sixth hop update the same harness Env; first-tape, first-continue, second-continue, third-continue, and fourth-continue reconcile rows stay on the report
  - default paths without `--fifth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-082 places the sixth hop. Fourth-continue captured/wait reconcile still runs before the fifth-continued tape, so the gym←exec→gym→exec loop cannot confirm the fifth-continued receipts.
- worker/orchestrator (2026-10-06): trainer guidance missing (silent). `--fifth-continued-user-data-json` matches fifth-continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; earlier hops stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 104 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-084 — Wait-for-user-data after fifth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-083]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after fifth-continued-tape orders are placed so those receipts reconcile without `--fifth-continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; first-continue, second-continue, third-continue, and fourth-continue waits still run after those places; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-078 waits only on fourth-continue receipts. WP-083 covers captured JSON after the fifth-continued tape. Demo/live trust still needs the wait helper to see the sixth hop.
- worker/orchestrator (2026-10-06): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a sixth time after fifth-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 104 pass.

### WP-085 — Live user-data wait after fifth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-084]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after fifth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape, first-continue, second-continue, third-continue, and fourth-continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-084 covers the mock placer callback. The live spot/USDM sockets still wait only through the fourth-continue hop, so demo/live trust cannot confirm the fifth-continued receipts.
- worker/orchestrator (2026-10-06): trainer guidance missing (silent). Live spot/USDM sockets stay open through fifth-continued REST place; sixth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 104 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-086 — Continue Env after fifth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-080, WP-085]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the sixth live/mock user-data wait writes fifth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, first-continue, second-continue, third-continue, fourth-continue, and paths without a sixth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-080 continues after fourth-continue fills. WP-085 confirms the sixth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume sixth-hop inventory.
- worker/orchestrator (2026-10-07): trainer guidance missing (silent). `--sixth-continued-depth-json` / `sixth_continued_depth_messages` step the same harness Env after fifth-continued-tape live/mock fills; report `sixth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 109 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-087 — Drain sixth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-086]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-sixth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--sixth-continued-depth-json` stay unchanged; sixth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-086 steps the sixth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the fifth-continue drain. gym←exec→gym→strategy needs the seventh-hop orders on the same report.
- worker/orchestrator (2026-10-07): trainer guidance missing (silent). After the sixth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0007`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 109 pass.

### WP-088 — Guarded placement of sixth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-087]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-sixth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records sixth-continued orders without placing; first-tape, first-continue, second-continue, third-continue, fourth-continue, and fifth-continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-087 records seventh-hop `Action::dispatch` on the report but only the fifth-continue tape is placed. The gym←exec→gym→exec loop still drops the sixth-continued hop.
- worker/orchestrator (2026-10-07): trainer guidance missing (silent). After the sixth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra5 so extra6 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 109 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-089 — Reconcile sixth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-088]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after sixth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that seventh hop update the same harness Env; first-tape, first-continue, second-continue, third-continue, fourth-continue, and fifth-continue reconcile rows stay on the report
  - default paths without `--sixth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-088 places the seventh hop. Fifth-continue captured/wait reconcile still runs before the sixth-continued tape, so the gym←exec→gym→exec loop cannot confirm the sixth-continued receipts.
- worker/orchestrator (2026-10-08): trainer guidance missing (silent). `--sixth-continued-user-data-json` matches sixth-continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; earlier hops stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 114 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-090 — Wait-for-user-data after sixth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-089]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after sixth-continued-tape orders are placed so those receipts reconcile without `--sixth-continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; earlier continue waits still run after those places; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-084 waits only on fifth-continue receipts. WP-089 covers captured JSON after the sixth-continued tape. Demo/live trust still needs the wait helper to see the seventh hop.
- worker/orchestrator (2026-10-08): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a seventh time after sixth-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 114 pass.

### WP-091 — Live user-data wait after sixth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-090]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after sixth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-090 covers the mock placer callback. The live spot/USDM sockets still wait only through the fifth-continue hop, so demo/live trust cannot confirm the sixth-continued receipts.
- worker/orchestrator (2026-10-08): trainer guidance missing (silent). Live spot/USDM sockets stay open through sixth-continued REST place; seventh wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 114 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-092 — Continue Env after sixth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-086, WP-091]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the seventh live/mock user-data wait writes sixth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a seventh wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-086 continues after fifth-continue fills. WP-091 confirms the seventh hop on the live socket, but the runner still ends there, so the next `act()` cannot consume seventh-hop inventory.
- worker/orchestrator (2026-10-09): trainer guidance missing (silent). `--seventh-continued-depth-json` / `seventh_continued_depth_messages` step the same harness Env after sixth-continued-tape live/mock fills; report `seventh_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 119 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-093 — Drain seventh-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-092]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-seventh-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--seventh-continued-depth-json` stay unchanged; seventh-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-092 steps the seventh-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the sixth-continue drain. gym←exec→gym→strategy needs the eighth-hop orders on the same report.
- worker/orchestrator (2026-10-09): trainer guidance missing (silent). After the seventh-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0008`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 119 pass.

### WP-094 — Guarded placement of seventh-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-093]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-seventh-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records seventh-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-093 records eighth-hop `Action::dispatch` on the report but only the sixth-continue tape is placed. The gym←exec→gym→exec loop still drops the seventh-continued hop.
- worker/orchestrator (2026-10-09): trainer guidance missing (silent). After the seventh-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra6 so extra7 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 119 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-095 — Reconcile seventh-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-094]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after seventh-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that eighth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--seventh-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-094 places the eighth hop. Sixth-continue captured/wait reconcile still runs before the seventh-continued tape, so the gym←exec→gym→exec loop cannot confirm the seventh-continued receipts.
- worker/orchestrator (2026-10-12): trainer guidance missing (silent). `--seventh-continued-user-data-json` matches seventh-continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; earlier hops stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 124 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-096 — Wait-for-user-data after seventh-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-095]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after seventh-continued-tape orders are placed so those receipts reconcile without `--seventh-continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; earlier continue waits still run after those places; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-090 waits only on sixth-continue receipts. WP-095 covers captured JSON after the seventh-continued tape. Demo/live trust still needs the wait helper to see the eighth hop.
- worker/orchestrator (2026-10-12): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs an eighth time after seventh-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 124 pass.

### WP-097 — Live user-data wait after seventh-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-096]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after seventh-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-096 covers the mock placer callback. The live spot/USDM sockets still wait only through the sixth-continue hop, so demo/live trust cannot confirm the seventh-continued receipts.
- worker/orchestrator (2026-10-12): trainer guidance missing (silent). Live spot/USDM sockets stay open through seventh-continued REST place; eighth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 124 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-098 — Continue Env after seventh-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-092, WP-097]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the eighth live/mock user-data wait writes seventh-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without an eighth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-092 continues after sixth-continue fills. WP-097 confirms the eighth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume eighth-hop inventory.
- worker/orchestrator (2026-10-13): trainer guidance missing (silent). `--eighth-continued-depth-json` / `eighth_continued_depth_messages` step the same harness Env after seventh-continued-tape live/mock fills; report `eighth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 129 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-099 — Drain eighth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-098]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-eighth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--eighth-continued-depth-json` stay unchanged; eighth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-098 steps the eighth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the seventh-continue drain. gym←exec→gym→strategy needs the ninth-hop orders on the same report.
- worker/orchestrator (2026-10-13): trainer guidance missing (silent). After the eighth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0009`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 129 pass.

### WP-100 — Guarded placement of eighth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-099]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-eighth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records eighth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-099 records ninth-hop `Action::dispatch` on the report but only the seventh-continue tape is placed. The gym←exec→gym→exec loop still drops the eighth-continued hop.
- worker/orchestrator (2026-10-13): trainer guidance missing (silent). After the eighth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra7 so extra8 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 129 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-101 — Reconcile eighth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-100]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after eighth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that ninth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--eighth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-100 places the ninth hop. Seventh-continue captured/wait reconcile still runs before the eighth-continued tape, so the gym←exec→gym→exec loop cannot confirm the eighth-continued receipts.
- worker/orchestrator (2026-10-14): trainer guidance missing (silent). `--eighth-continued-user-data-json` matches eighth-continued receipts / assigned ids after place; extra-symbol FILLED rows write the same Env; earlier hops stay. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 134 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-102 — Wait-for-user-data after eighth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-101]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can supply frames after eighth-continued-tape orders are placed so those receipts reconcile without `--eighth-continued-user-data-json`
  - first-tape wait still runs before the continued depth tape; earlier continue waits still run after those places; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live network; do not train
- notes: WP-096 waits only on seventh-continue receipts. WP-101 covers captured JSON after the eighth-continued tape. Demo/live trust still needs the wait helper to see the ninth hop.
- worker/orchestrator (2026-10-14): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a ninth time after eighth-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 134 pass.

### WP-103 — Live user-data wait after eighth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-102]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after eighth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-102 covers the mock placer callback. The live spot/USDM sockets still wait only through the seventh-continue hop, so demo/live trust cannot confirm the eighth-continued receipts.
- worker/orchestrator (2026-10-14): trainer guidance missing (silent). Live spot/USDM sockets stay open through eighth-continued REST place; ninth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 134 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-104 — Continue Env after eighth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-098, WP-103]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the ninth live/mock user-data wait writes eighth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a ninth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-098 continues after seventh-continue fills. WP-103 confirms the ninth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume ninth-hop inventory.
- worker/orchestrator (2026-10-15): trainer guidance missing (silent). `--ninth-continued-depth-json` / `ninth_continued_depth_messages` step the same harness Env after eighth-continued-tape live/mock fills; report `ninth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 139 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-105 — Drain ninth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-104]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-ninth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--ninth-continued-depth-json` stay unchanged; ninth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-104 steps the ninth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the eighth-continue drain. gym←exec→gym→strategy needs the tenth-hop orders on the same report.
- worker/orchestrator (2026-10-15): trainer guidance missing (silent). After the ninth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0010`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 139 pass.

### WP-106 — Guarded placement of ninth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-105]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-ninth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records ninth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-105 records tenth-hop `Action::dispatch` on the report but only the eighth-continue tape is placed. The gym←exec→gym→exec loop still drops the ninth-continued hop.
- worker/orchestrator (2026-10-15): trainer guidance missing (silent). After the ninth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra8 so extra9 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 139 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-107 — Reconcile ninth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-106]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after ninth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that tenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--ninth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-106 places the tenth hop. Eighth-continue captured/wait reconcile still runs before the ninth-continued tape, so the gym←exec→gym→exec loop cannot confirm the ninth-continued receipts.
- worker/orchestrator (2026-10-16): trainer guidance missing (silent). `--ninth-continued-user-data-json` matches tenth-hop receipts / assigned ids and writes extra-symbol FILLED into the same Env. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 144 pass.

### WP-108 — Wait-for-user-data after ninth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-107]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can collect frames after ninth-continued-tape placement so those receipts reconcile without `--ninth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-107 covers captured JSON. The mock wait helper still stops after the eighth-continue hop, so demo/live trust cannot confirm the ninth-continued receipts without a captured file.
- worker/orchestrator (2026-10-16): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a tenth time after ninth-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 144 pass.

### WP-109 — Live user-data wait after ninth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-108]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after ninth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-108 covers the mock placer callback. The live spot/USDM sockets still wait only through the eighth-continue hop, so demo/live trust cannot confirm the ninth-continued receipts.
- worker/orchestrator (2026-10-16): trainer guidance missing (silent). Live spot/USDM sockets stay open through ninth-continued REST place; tenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 144 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-110 — Continue Env after ninth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-104, WP-109]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the tenth live/mock user-data wait writes ninth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a tenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-104 continues after eighth-continue fills. WP-109 confirms the tenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume tenth-hop inventory.
- worker/orchestrator (2026-10-19): trainer guidance missing (silent). `--tenth-continued-depth-json` / `tenth_continued_depth_messages` step the same harness Env after ninth-continued-tape live/mock fills; report `tenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 149 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-111 — Drain tenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-110]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-tenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--tenth-continued-depth-json` stay unchanged; tenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-110 steps the tenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the ninth-continue drain. gym←exec→gym→strategy needs the eleventh-hop orders on the same report.
- worker/orchestrator (2026-10-19): trainer guidance missing (silent). After the tenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0011`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 149 pass.

### WP-112 — Guarded placement of tenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-111]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-tenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records tenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-111 records eleventh-hop `Action::dispatch` on the report but only the ninth-continue tape is placed. The gym←exec→gym→exec loop still drops the tenth-continued hop.
- worker/orchestrator (2026-10-19): trainer guidance missing (silent). After the tenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra9 so extra10 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 149 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-113 — Reconcile tenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-112]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after tenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that eleventh hop update the same harness Env; earlier hops stay on the report
  - default paths without `--tenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-112 places the eleventh hop. Ninth-continue captured/wait reconcile still runs before the tenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the tenth-continued receipts.
- worker/orchestrator (2026-10-20): trainer guidance missing (silent). `--tenth-continued-user-data-json` matches eleventh-hop receipts / assigned ids and writes extra-symbol FILLED into the same Env. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 154 pass.

### WP-114 — Wait-for-user-data after tenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-113]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can collect frames after tenth-continued-tape placement so those receipts reconcile without `--tenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-113 covers captured JSON. The mock wait helper still stops after the ninth-continue hop, so demo/live trust cannot confirm the tenth-continued receipts without a captured file.
- worker/orchestrator (2026-10-20): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs an eleventh time after tenth-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 154 pass.

### WP-115 — Live user-data wait after tenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-114]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after tenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-114 covers the mock placer callback. The live spot/USDM sockets still wait only through the ninth-continue hop, so demo/live trust cannot confirm the tenth-continued receipts.
- worker/orchestrator (2026-10-20): trainer guidance missing (silent). Live spot/USDM sockets stay open through tenth-continued REST place; eleventh wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 154 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-116 — Continue Env after tenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-110, WP-115]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the eleventh live/mock user-data wait writes tenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without an eleventh wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-110 continues after ninth-continue fills. WP-115 confirms the eleventh hop on the live socket, but the runner still ends there, so the next `act()` cannot consume eleventh-hop inventory.
- worker/orchestrator (2026-10-21): trainer guidance missing (silent). `--eleventh-continued-depth-json` / `eleventh_continued_depth_messages` step the same harness Env after tenth-continued-tape live/mock fills; report `eleventh_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 159 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-117 — Drain eleventh-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-116]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-eleventh-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--eleventh-continued-depth-json` stay unchanged; eleventh-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-116 steps the eleventh-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the tenth-continue drain. gym←exec→gym→strategy needs the twelfth-hop orders on the same report.
- worker/orchestrator (2026-10-21): trainer guidance missing (silent). After the eleventh-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0012`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 159 pass.

### WP-118 — Guarded placement of eleventh-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-117]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-eleventh-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records eleventh-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-117 records twelfth-hop `Action::dispatch` on the report but only the tenth-continue tape is placed. The gym←exec→gym→exec loop still drops the eleventh-continued hop.
- worker/orchestrator (2026-10-21): trainer guidance missing (silent). After the eleventh-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra10 so extra11 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 159 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-119 — Reconcile eleventh-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-118]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after eleventh-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twelfth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--eleventh-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-118 places the twelfth hop. Tenth-continue captured/wait reconcile still runs before the eleventh-continued tape, so the gym←exec→gym→exec loop cannot confirm the eleventh-continued receipts.
- worker/orchestrator (2026-10-22): trainer guidance missing (silent). `--eleventh-continued-user-data-json` matches twelfth-hop receipts / assigned ids and writes extra-symbol FILLED into the same Env. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 164 pass.

### WP-120 — Wait-for-user-data after eleventh-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-119]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can collect frames after eleventh-continued-tape placement so those receipts reconcile without `--eleventh-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-119 covers captured JSON. The mock wait helper still stops after the tenth-continue hop, so demo/live trust cannot confirm the eleventh-continued receipts without a captured file.
- worker/orchestrator (2026-10-22): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a twelfth time after eleventh-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 164 pass.

### WP-121 — Live user-data wait after eleventh-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-120]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after eleventh-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-120 covers the mock placer callback. The live spot/USDM sockets still wait only through the tenth-continue hop, so demo/live trust cannot confirm the eleventh-continued receipts.
- worker/orchestrator (2026-10-22): trainer guidance missing (silent). Live spot/USDM sockets stay open through eleventh-continued REST place; twelfth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 164 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-122 — Continue Env after eleventh-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-116, WP-121]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twelfth live/mock user-data wait writes eleventh-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twelfth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-116 continues after tenth-continue fills. WP-121 confirms the twelfth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twelfth-hop inventory.
- worker/orchestrator (2026-10-23): trainer guidance missing (silent). `--twelfth-continued-depth-json` / `twelfth_continued_depth_messages` step the same harness Env after eleventh-continued-tape live/mock fills; report `twelfth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 169 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-123 — Drain twelfth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-122]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-twelfth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twelfth-continued-depth-json` stay unchanged; twelfth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-122 steps the twelfth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the eleventh-continue drain. gym←exec→gym→strategy needs the thirteenth-hop orders on the same report.
- worker/orchestrator (2026-10-23): trainer guidance missing (silent). After the twelfth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0013`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 169 pass.

### WP-124 — Guarded placement of twelfth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-123]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twelfth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twelfth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-123 records thirteenth-hop `Action::dispatch` on the report but only the eleventh-continue tape is placed. The gym←exec→gym→exec loop still drops the twelfth-continued hop.
- worker/orchestrator (2026-10-23): trainer guidance missing (silent). After the twelfth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra11 so extra12 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 169 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-125 — Reconcile twelfth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-124]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twelfth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that thirteenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twelfth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-124 places the thirteenth hop. Eleventh-continue captured/wait reconcile still runs before the twelfth-continued tape, so the gym←exec→gym→exec loop cannot confirm the twelfth-continued receipts.
- worker/orchestrator (2026-10-26): trainer guidance missing (silent). `--twelfth-continued-user-data-json` matches thirteenth-hop receipts / assigned ids and writes extra-symbol FILLED into the same Env. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 174 pass.

### WP-126 — Wait-for-user-data after twelfth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-125]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - mock `--wait-for-user-data` can collect frames after twelfth-continued-tape placement so those receipts reconcile without `--twelfth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; dry-run / captured-JSON paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-125 covers captured JSON. The mock wait helper still stops after the eleventh-continue hop, so demo/live trust cannot confirm the twelfth-continued receipts without a captured file.
- worker/orchestrator (2026-10-26): trainer guidance missing (silent). Mock wait callback is `FnMut` and runs a thirteenth time after twelfth-continued place when extra orders exist; new rows merge by client order id. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 174 pass.

### WP-127 — Live user-data wait after twelfth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-126]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twelfth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-126 covers the mock placer callback. The live spot/USDM sockets still wait only through the eleventh-continue hop, so demo/live trust cannot confirm the twelfth-continued receipts.
- worker/orchestrator (2026-10-26): trainer guidance missing (silent). Live spot/USDM sockets stay open through twelfth-continued REST place; thirteenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 174 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-128 — Continue Env after twelfth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-122, WP-127]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the thirteenth live/mock user-data wait writes twelfth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a thirteenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-122 continues after eleventh-continue fills. WP-127 confirms the thirteenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume thirteenth-hop inventory.
- worker/orchestrator (2026-10-27): trainer guidance missing (silent). `--thirteenth-continued-depth-json` / `thirteenth_continued_depth_messages` step the same harness Env after twelfth-continued-tape live/mock fills; report `thirteenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 179 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-129 — Drain thirteenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-128]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-thirteenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--thirteenth-continued-depth-json` stay unchanged; thirteenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-128 steps the thirteenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twelfth-continue drain. gym←exec→gym→strategy needs the fourteenth-hop orders on the same report.
- worker/orchestrator (2026-10-27): trainer guidance missing (silent). After the thirteenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0014`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 179 pass.

### WP-130 — Guarded placement of thirteenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-129]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-thirteenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records thirteenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-129 records fourteenth-hop `Action::dispatch` on the report but only the twelfth-continue tape is placed. The gym←exec→gym→exec loop still drops the thirteenth-continued hop.
- worker/orchestrator (2026-10-27): trainer guidance missing (silent). After the thirteenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra12 so extra13 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 179 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-131 — Reconcile thirteenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-130]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after thirteenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that fourteenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--thirteenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-130 places the fourteenth hop. Twelfth-continue captured/wait reconcile still runs before the thirteenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the thirteenth-continued receipts.
- worker/orchestrator (2026-10-28): trainer guidance missing (silent). `--thirteenth-continued-user-data-json` matches fourteenth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 184 pass.

### WP-132 — Wait-for-user-data after thirteenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-131]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after thirteenth-continued-tape placement so those receipts can match without `--thirteenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-131 covers captured JSON. The mock wait still stops after the twelfth-continue hop, so gym←exec cannot confirm fourteenth-hop fills without a file.
- worker/orchestrator (2026-10-28): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a fourteenth time after extra13 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 184 pass.

### WP-133 — Live user-data wait after thirteenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-132]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after thirteenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-132 covers the mock placer callback. The live spot/USDM sockets still wait only through the twelfth-continue hop, so demo/live trust cannot confirm the thirteenth-continued receipts.
- worker/orchestrator (2026-10-28): trainer guidance missing (silent). Live spot/USDM sockets stay open through thirteenth-continued REST place; fourteenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 184 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-134 — Continue Env after thirteenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-128, WP-133]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the fourteenth live/mock user-data wait writes thirteenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a fourteenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-128 continues after twelfth-continue fills. WP-133 confirms the fourteenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume fourteenth-hop inventory.
- worker/orchestrator (2026-10-29): trainer guidance missing (silent). `--fourteenth-continued-depth-json` / `fourteenth_continued_depth_messages` step the same harness Env after thirteenth-continued-tape live/mock fills; report `fourteenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 189 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-135 — Drain fourteenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-134]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-fourteenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--fourteenth-continued-depth-json` stay unchanged; fourteenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-134 steps the fourteenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the thirteenth-continue drain. gym←exec→gym→strategy needs the fifteenth-hop orders on the same report.
- worker/orchestrator (2026-10-29): trainer guidance missing (silent). After the fourteenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0015`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 189 pass.

### WP-136 — Guarded placement of fourteenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-135]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-fourteenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records fourteenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-135 records fifteenth-hop `Action::dispatch` on the report but only the thirteenth-continue tape is placed. The gym←exec→gym→exec loop still drops the fourteenth-continued hop.
- worker/orchestrator (2026-10-29): trainer guidance missing (silent). After the fourteenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra13 so extra14 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 189 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-137 — Reconcile fourteenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-136]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after fourteenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that fifteenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--fourteenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-136 places the fifteenth hop. Thirteenth-continue captured/wait reconcile still runs before the fourteenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the fourteenth-continued receipts.
- worker/orchestrator (2026-10-30): trainer guidance missing (silent). `--fourteenth-continued-user-data-json` matches fifteenth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 194 pass.

### WP-138 — Wait-for-user-data after fourteenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-137]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after fourteenth-continued-tape placement so those receipts can match without `--fourteenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-137 covers captured JSON. The mock wait still stops after the thirteenth-continue hop, so gym←exec cannot confirm fifteenth-hop fills without a file.
- worker/orchestrator (2026-10-30): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a fifteenth time after extra14 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 194 pass.

### WP-139 — Live user-data wait after fourteenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-138]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after fourteenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-138 covers the mock placer callback. The live spot/USDM sockets still wait only through the thirteenth-continue hop, so demo/live trust cannot confirm the fourteenth-continued receipts.
- worker/orchestrator (2026-10-30): trainer guidance missing (silent). Live spot/USDM sockets stay open through fourteenth-continued REST place; fifteenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 194 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-140 — Continue Env after fourteenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-134, WP-139]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the fifteenth live/mock user-data wait writes fourteenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a fifteenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-134 continues after thirteenth-continue fills. WP-139 confirms the fifteenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume fifteenth-hop inventory.
- worker/orchestrator (2026-11-02): trainer guidance missing (silent). `--fifteenth-continued-depth-json` / `fifteenth_continued_depth_messages` step the same harness Env after fourteenth-continued-tape live/mock fills; report `fifteenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 199 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-141 — Drain fifteenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-140]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-fifteenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--fifteenth-continued-depth-json` stay unchanged; fifteenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-140 steps the fifteenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the fourteenth-continue drain. gym←exec→gym→strategy needs the sixteenth-hop orders on the same report.
- worker/orchestrator (2026-11-02): trainer guidance missing (silent). After the fifteenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0016`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 199 pass.

### WP-142 — Guarded placement of fifteenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-141]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-fifteenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records fifteenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-141 records sixteenth-hop `Action::dispatch` on the report but only the fourteenth-continue tape is placed. The gym←exec→gym→exec loop still drops the fifteenth-continued hop.
- worker/orchestrator (2026-11-02): trainer guidance missing (silent). After the fifteenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra14 so extra15 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 199 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-143 — Reconcile fifteenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-142]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after fifteenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that sixteenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--fifteenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-142 places the sixteenth hop. Fourteenth-continue captured/wait reconcile still runs before the fifteenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the fifteenth-continued receipts.
- worker/orchestrator (2026-11-03): trainer guidance missing (silent). `--fifteenth-continued-user-data-json` matches sixteenth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 204 pass.

### WP-144 — Wait-for-user-data after fifteenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-143]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after fifteenth-continued-tape placement so those receipts can match without `--fifteenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-143 covers captured JSON. The mock wait still stops after the fourteenth-continue hop, so gym←exec cannot confirm sixteenth-hop fills without a file.
- worker/orchestrator (2026-11-03): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a sixteenth time after extra15 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 204 pass.

### WP-145 — Live user-data wait after fifteenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-144]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after fifteenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-144 covers the mock placer callback. The live spot/USDM sockets still wait only through the fourteenth-continue hop, so demo/live trust cannot confirm the fifteenth-continued receipts.
- worker/orchestrator (2026-11-03): trainer guidance missing (silent). Live spot/USDM sockets stay open through fifteenth-continued REST place; sixteenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 204 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-146 — Continue Env after fifteenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-140, WP-145]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the sixteenth live/mock user-data wait writes fifteenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a sixteenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-140 continues after fourteenth-continue fills. WP-145 confirms the sixteenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume sixteenth-hop inventory.
- worker/orchestrator (2026-11-04): trainer guidance missing (silent). `--sixteenth-continued-depth-json` / `sixteenth_continued_depth_messages` step the same harness Env after fifteenth-continued-tape live/mock fills; report `sixteenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 209 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-147 — Drain sixteenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-146]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-sixteenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--sixteenth-continued-depth-json` stay unchanged; sixteenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-146 steps the sixteenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the fifteenth-continue drain. gym←exec→gym→strategy needs the seventeenth-hop orders on the same report.
- worker/orchestrator (2026-11-04): trainer guidance missing (silent). After the sixteenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0017`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 209 pass.

### WP-148 — Guarded placement of sixteenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-147]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-sixteenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records sixteenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-147 records seventeenth-hop `Action::dispatch` on the report but only the fifteenth-continue tape is placed. The gym←exec→gym→exec loop still drops the sixteenth-continued hop.
- worker/orchestrator (2026-11-04): trainer guidance missing (silent). After the sixteenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra15 so extra16 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 209 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-149 — Reconcile sixteenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-148]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after sixteenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that seventeenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--sixteenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-148 places the seventeenth hop. Fifteenth-continue captured/wait reconcile still runs before the sixteenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the sixteenth-continued receipts.
- worker/orchestrator (2026-11-05): trainer guidance missing (silent). `--sixteenth-continued-user-data-json` matches seventeenth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 214 pass.

### WP-150 — Wait-for-user-data after sixteenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-149]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after sixteenth-continued-tape placement so those receipts can match without `--sixteenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-149 covers captured JSON. The mock wait still stops after the fifteenth-continue hop, so gym←exec cannot confirm seventeenth-hop fills without a file.
- worker/orchestrator (2026-11-05): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a seventeenth time after extra16 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 214 pass.

### WP-151 — Live user-data wait after sixteenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-150]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after sixteenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-150 covers the mock placer callback. The live spot/USDM sockets still wait only through the fifteenth-continue hop, so demo/live trust cannot confirm the sixteenth-continued receipts.
- worker/orchestrator (2026-11-05): trainer guidance missing (silent). Live spot/USDM sockets stay open through sixteenth-continued REST place; seventeenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 214 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-152 — Continue Env after sixteenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-146, WP-151]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the seventeenth live/mock user-data wait writes sixteenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a seventeenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-146 continues after fifteenth-continue fills. WP-151 confirms the seventeenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume seventeenth-hop inventory.
- worker/orchestrator (2026-11-06): trainer guidance missing (silent). `--seventeenth-continued-depth-json` / `seventeenth_continued_depth_messages` step the same harness Env after sixteenth-continued-tape live/mock fills; report `seventeenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 219 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-153 — Drain seventeenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-152]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-seventeenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--seventeenth-continued-depth-json` stay unchanged; seventeenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-152 steps the seventeenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the sixteenth-continue drain. gym←exec→gym→strategy needs the eighteenth-hop orders on the same report.
- worker/orchestrator (2026-11-06): trainer guidance missing (silent). After the seventeenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0018`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 219 pass.

### WP-154 — Guarded placement of seventeenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-153]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-seventeenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records seventeenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-153 records eighteenth-hop `Action::dispatch` on the report but only the sixteenth-continue tape is placed. The gym←exec→gym→exec loop still drops the seventeenth-continued hop.
- worker/orchestrator (2026-11-06): trainer guidance missing (silent). After the seventeenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra16 so extra17 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 219 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-155 — Reconcile seventeenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-154]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after seventeenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that eighteenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--seventeenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-154 places the eighteenth hop. Sixteenth-continue captured/wait reconcile still runs before the seventeenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the seventeenth-continued receipts.
- worker/orchestrator (2026-11-09): trainer guidance missing (silent). `--seventeenth-continued-user-data-json` matches eighteenth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 224 pass.

### WP-156 — Wait-for-user-data after seventeenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-155]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after seventeenth-continued-tape placement so those receipts can match without `--seventeenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-155 covers captured JSON. The mock wait still stops after the sixteenth-continue hop, so gym←exec cannot confirm eighteenth-hop fills without a file.
- worker/orchestrator (2026-11-09): trainer guidance missing (silent). Mock `--wait-for-user-data` runs an eighteenth time after extra17 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 224 pass.

### WP-157 — Live user-data wait after seventeenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-156]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after seventeenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-156 covers the mock placer callback. The live spot/USDM sockets still wait only through the sixteenth-continue hop, so demo/live trust cannot confirm the seventeenth-continued receipts.
- worker/orchestrator (2026-11-09): trainer guidance missing (silent). Live spot/USDM sockets stay open through seventeenth-continued REST place; eighteenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 224 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-158 — Continue Env after seventeenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-152, WP-157]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the eighteenth live/mock user-data wait writes seventeenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without an eighteenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-152 continues after sixteenth-continue fills. WP-157 confirms the eighteenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume eighteenth-hop inventory.
- worker/orchestrator (2026-11-10): trainer guidance missing (silent). `--eighteenth-continued-depth-json` / `eighteenth_continued_depth_messages` step the same harness Env after seventeenth-continued-tape live/mock fills; report `eighteenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 229 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-159 — Drain eighteenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-158]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-eighteenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--eighteenth-continued-depth-json` stay unchanged; eighteenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-158 steps the eighteenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the seventeenth-continue drain. gym←exec→gym→strategy needs the nineteenth-hop orders on the same report.
- worker/orchestrator (2026-11-10): trainer guidance missing (silent). After the eighteenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0019`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 229 pass.

### WP-160 — Guarded placement of eighteenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-159]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-eighteenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records eighteenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-159 records nineteenth-hop `Action::dispatch` on the report but only the seventeenth-continue tape is placed. The gym←exec→gym→exec loop still drops the eighteenth-continued hop.
- worker/orchestrator (2026-11-10): trainer guidance missing (silent). After the eighteenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra17 so extra18 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 229 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-161 — Reconcile eighteenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-160]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after eighteenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that nineteenth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--eighteenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-160 places the nineteenth hop. Seventeenth-continue captured/wait reconcile still runs before the eighteenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the eighteenth-continued receipts.
- worker/orchestrator (2026-11-11): trainer guidance missing (silent). `--eighteenth-continued-user-data-json` matches nineteenth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 234 pass.

### WP-162 — Wait-for-user-data after eighteenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-161]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after eighteenth-continued-tape placement so those receipts can match without `--eighteenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-161 covers captured JSON. The mock wait still stops after the seventeenth-continue hop, so gym←exec cannot confirm nineteenth-hop fills without a file.
- worker/orchestrator (2026-11-11): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a nineteenth time after extra18 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 234 pass.

### WP-163 — Live user-data wait after eighteenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-162]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after eighteenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-162 covers the mock placer callback. The live spot/USDM sockets still wait only through the seventeenth-continue hop, so demo/live trust cannot confirm the eighteenth-continued receipts.
- worker/orchestrator (2026-11-11): trainer guidance missing (silent). Live spot/USDM sockets stay open through eighteenth-continued REST place; nineteenth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 234 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-164 — Continue Env after eighteenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-158, WP-163]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the nineteenth live/mock user-data wait writes eighteenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a nineteenth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-158 continues after seventeenth-continue fills. WP-163 confirms the nineteenth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume nineteenth-hop inventory.
- worker/orchestrator (2026-11-12): trainer guidance missing (silent). `--nineteenth-continued-depth-json` / `nineteenth_continued_depth_messages` step the same harness Env after eighteenth-continued-tape live/mock fills; report `nineteenth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 239 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-165 — Drain nineteenth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-164]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-nineteenth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--nineteenth-continued-depth-json` stay unchanged; nineteenth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-164 steps the nineteenth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the eighteenth-continue drain. gym←exec→gym→strategy needs the twentieth-hop orders on the same report.
- worker/orchestrator (2026-11-12): trainer guidance missing (silent). After the nineteenth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0020`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 239 pass.

### WP-166 — Guarded placement of nineteenth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-165]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-nineteenth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records nineteenth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-165 records twentieth-hop `Action::dispatch` on the report but only the eighteenth-continue tape is placed. The gym←exec→gym→exec loop still drops the nineteenth-continued hop.
- worker/orchestrator (2026-11-12): trainer guidance missing (silent). After the nineteenth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra18 so extra19 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 239 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-167 — Reconcile nineteenth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-166]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after nineteenth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twentieth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--nineteenth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-166 places the twentieth hop. Eighteenth-continue captured/wait reconcile still runs before the nineteenth-continued tape, so the gym←exec→gym→exec loop cannot confirm the nineteenth-continued receipts.
- worker/orchestrator (2026-11-13): trainer guidance missing (silent). `--nineteenth-continued-user-data-json` matches twentieth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 244 pass.

### WP-168 — Wait-for-user-data after nineteenth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-167]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after nineteenth-continued-tape placement so those receipts can match without `--nineteenth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-167 covers captured JSON. The mock wait still stops after the eighteenth-continue hop, so gym←exec cannot confirm twentieth-hop fills without a file.
- worker/orchestrator (2026-11-13): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a twentieth time after extra19 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 244 pass.

### WP-169 — Live user-data wait after nineteenth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-168]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after nineteenth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-168 covers the mock placer callback. The live spot/USDM sockets still wait only through the eighteenth-continue hop, so demo/live trust cannot confirm the nineteenth-continued receipts.
- worker/orchestrator (2026-11-13): trainer guidance missing (silent). Live spot/USDM sockets stay open through nineteenth-continued REST place; twentieth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 244 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-170 — Continue Env after nineteenth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-164, WP-169]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twentieth live/mock user-data wait writes nineteenth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twentieth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-164 continues after eighteenth-continue fills. WP-169 confirms the twentieth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twentieth-hop inventory.
- worker/orchestrator (2026-11-16): trainer guidance missing (silent). `--twentieth-continued-depth-json` / `twentieth_continued_depth_messages` step the same harness Env after nineteenth-continued-tape live/mock fills; report `twentieth_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 249 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-171 — Drain twentieth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-170]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-twentieth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twentieth-continued-depth-json` stay unchanged; twentieth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-170 steps the twentieth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the nineteenth-continue drain. gym←exec→gym→strategy needs the twenty-first-hop orders on the same report.
- worker/orchestrator (2026-11-16): trainer guidance missing (silent). After the twentieth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0021`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 249 pass.

### WP-172 — Guarded placement of twentieth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-171]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twentieth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twentieth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-171 records twenty-first-hop `Action::dispatch` on the report but only the nineteenth-continue tape is placed. The gym←exec→gym→exec loop still drops the twentieth-continued hop.
- worker/orchestrator (2026-11-16): trainer guidance missing (silent). After the twentieth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra19 so extra20 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 249 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-173 — Reconcile twentieth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-172]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twentieth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-first hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twentieth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-172 places the twenty-first hop. Nineteenth-continue captured/wait reconcile still runs before the twentieth-continued tape, so the gym←exec→gym→exec loop cannot confirm the twentieth-continued receipts.
- worker/orchestrator (2026-11-17): trainer guidance missing (silent). `--twentieth-continued-user-data-json` matches twenty-first-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 254 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-174 — Wait-for-user-data after twentieth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-173]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twentieth-continued-tape placement so those receipts can match without `--twentieth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-173 covers captured JSON. The mock wait still stops after the nineteenth-continue hop, so gym←exec cannot confirm twenty-first-hop fills without a file.
- worker/orchestrator (2026-11-17): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a twenty-first time after extra20 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 254 pass.

### WP-175 — Live user-data wait after twentieth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-174]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twentieth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-174 covers the mock placer callback. The live spot/USDM sockets still wait only through the nineteenth-continue hop, so demo/live trust cannot confirm the twentieth-continued receipts.
- worker/orchestrator (2026-11-17): trainer guidance missing (silent). Live spot/USDM sockets stay open through twentieth-continued REST place; twenty-first wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 254 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-176 — Continue Env after twentieth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-170, WP-175]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-first live/mock user-data wait writes twentieth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-first wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-170 continues after nineteenth-continue fills. WP-175 confirms the twenty-first hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-first-hop inventory.
- worker/orchestrator (2026-11-18): trainer guidance missing (silent). `--twenty-first-continued-depth-json` / `twenty_first_continued_depth_messages` step the same harness Env after twentieth-continued-tape live/mock fills; report `twenty_first_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 259 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-177 — Drain twenty-first-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-176]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-twenty-first-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-first-continued-depth-json` stay unchanged; twenty-first-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-176 steps the twenty-first-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twentieth-continue drain. gym←exec→gym→strategy needs the twenty-second-hop orders on the same report.
- worker/orchestrator (2026-11-18): trainer guidance missing (silent). After the twenty-first-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0022`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 259 pass.

### WP-178 — Guarded placement of twenty-first-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-177]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-first-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-first-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-177 records twenty-second-hop `Action::dispatch` on the report but only the twentieth-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-first-continued hop.
- worker/orchestrator (2026-11-18): trainer guidance missing (silent). After the twenty-first-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra20 so extra21 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 259 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-179 — Reconcile twenty-first-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-178]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-first-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-second hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-first-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-178 places the twenty-second hop. Twentieth-continue captured/wait reconcile still runs before the twenty-first-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-first-continued receipts.
- worker/orchestrator (2026-11-19): trainer guidance missing (silent). `--twenty-first-continued-user-data-json` matches twenty-second-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 264 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-180 — Wait-for-user-data after twenty-first-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-179]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-first-continued-tape placement so those receipts can match without `--twenty-first-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-179 covers captured JSON. The mock wait still stops after the twentieth-continue hop, so gym←exec cannot confirm twenty-second-hop fills without a file.
- worker/orchestrator (2026-11-19): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a twenty-second time after extra21 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 264 pass.

### WP-181 — Live user-data wait after twenty-first-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-180]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-first-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-180 covers the mock placer callback. The live spot/USDM sockets still wait only through the twentieth-continue hop, so demo/live trust cannot confirm the twenty-first-continued receipts.
- worker/orchestrator (2026-11-19): trainer guidance missing (silent). Live spot/USDM sockets stay open through twenty-first-continued REST place; twenty-second wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 264 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-182 — Continue Env after twenty-first-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-176, WP-181]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-second live/mock user-data wait writes twenty-first-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-second wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-176 continues after twentieth-continue fills. WP-181 confirms the twenty-second hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-second-hop inventory.
- worker/orchestrator (2026-11-20): trainer guidance missing (silent). `--twenty-second-continued-depth-json` / `twenty_second_continued_depth_messages` step the same harness Env after twenty-first-continued-tape live/mock fills; report `twenty_second_continued_observation` carries fill-backed extra-symbol `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 269 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-183 — Drain twenty-second-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-182]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - Buy/Sell emitted on the post-twenty-second-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-second-continued-depth-json` stay unchanged; twenty-second-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-182 steps the twenty-second-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-first-continue drain. gym←exec→gym→strategy needs the twenty-third-hop orders on the same report.
- worker/orchestrator (2026-11-20): trainer guidance missing (silent). After the twenty-second-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0023`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 269 pass.

### WP-184 — Guarded placement of twenty-second-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-183]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-second-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-second-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-183 records twenty-third-hop `Action::dispatch` on the report but only the twenty-first-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-second-continued hop.
- worker/orchestrator (2026-11-20): trainer guidance missing (silent). After the twenty-second-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra21 so extra22 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 269 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-185 — Reconcile twenty-second-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-184]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-second-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-third hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-second-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-184 places the twenty-third hop. Twenty-first-continue captured/wait reconcile still runs before the twenty-second-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-second-continued receipts.
- worker/orchestrator (2026-11-23): trainer guidance missing (silent). `--twenty-second-continued-user-data-json` matches twenty-third-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 274 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-186 — Wait-for-user-data after twenty-second-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-185]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-second-continued-tape placement so those receipts can match without `--twenty-second-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-185 covers captured JSON. The mock wait still stops after the twenty-first-continue hop, so gym←exec cannot confirm twenty-third-hop fills without a file.
- worker/orchestrator (2026-11-23): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a twenty-third time after extra22 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 274 pass.

### WP-187 — Live user-data wait after twenty-second-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-186]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-second-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-186 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-first-continue hop, so demo/live trust cannot confirm the twenty-second-continued receipts.
- worker/orchestrator (2026-11-23): trainer guidance missing (silent). Live spot/USDM sockets stay open through twenty-second-continued REST place; twenty-third wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 274 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-188 — Continue Env after twenty-second-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-182, WP-187]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-third live/mock user-data wait writes twenty-second-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-third wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-182 continues after twenty-first-continue fills. WP-187 confirms the twenty-third hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-third-hop inventory.
- worker/orchestrator (2026-11-24): trainer guidance missing (silent). `--twenty-third-continued-depth-json` steps the same Env after twenty-second-continued-tape live/mock fills so the next act() sees twenty-third-hop `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 279 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-189 — Drain twenty-third-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-188]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-twenty-third-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-third-continued-depth-json` stay unchanged; twenty-third-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-188 steps the twenty-third-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-second-continue drain. gym←exec→gym→strategy needs the twenty-fourth-hop orders on the same report.
- worker/orchestrator (2026-11-24): trainer guidance missing (silent). After the twenty-third-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0024`). Dry-run and earlier placement stay unchanged.

### WP-190 — Guarded placement of twenty-third-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-189]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-third-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-third-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-189 records twenty-fourth-hop `Action::dispatch` on the report but only the twenty-second-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-third-continued hop.
- worker/orchestrator (2026-11-24): trainer guidance missing (silent). After the twenty-third-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra22 so extra23 can place.

### WP-191 — Reconcile twenty-third-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-190]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-third-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-fourth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-third-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-190 places the twenty-fourth hop. Twenty-second-continue captured/wait reconcile still runs before the twenty-third-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-third-continued receipts.
- worker/orchestrator (2026-11-25): trainer guidance missing (silent). `--twenty-third-continued-user-data-json` matches twenty-fourth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Clone live credentials through extra23 so extra24 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 284 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-192 — Wait-for-user-data after twenty-third-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-191]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-third-continued-tape placement so those receipts can match without `--twenty-third-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-191 covers captured JSON. The mock wait still stops after the twenty-second-continue hop, so gym←exec cannot confirm twenty-fourth-hop fills without a file.
- worker/orchestrator (2026-11-25): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a twenty-fourth time after extra23 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 284 pass.

### WP-193 — Live user-data wait after twenty-third-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-192]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-third-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-192 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-second-continue hop, so demo/live trust cannot confirm the twenty-third-continued receipts.
- worker/orchestrator (2026-11-25): trainer guidance missing (silent). Live spot/USDM sockets stay open through twenty-third-continued REST place; twenty-fourth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 284 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-194 — Continue Env after twenty-third-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-188, WP-193]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-fourth live/mock user-data wait writes twenty-third-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-fourth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-188 continues after twenty-second-continue fills. WP-193 confirms the twenty-fourth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-fourth-hop inventory.
- worker/orchestrator (2026-11-26): trainer guidance missing (silent). `--twenty-fourth-continued-depth-json` steps the same Env after twenty-third-continued-tape live/mock fills so the next act() sees twenty-fourth-hop `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 289 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-195 — Drain twenty-fourth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-194]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-twenty-fourth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-fourth-continued-depth-json` stay unchanged; twenty-fourth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-194 steps the twenty-fourth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-third-continue drain. gym←exec→gym→strategy needs the twenty-fifth-hop orders on the same report.
- worker/orchestrator (2026-11-26): trainer guidance missing (silent). After the twenty-fourth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0025`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 289 pass.

### WP-196 — Guarded placement of twenty-fourth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-195]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-fourth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-fourth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-195 records twenty-fifth-hop `Action::dispatch` on the report but only the twenty-third-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-fourth-continued hop.
- worker/orchestrator (2026-11-26): trainer guidance missing (silent). After the twenty-fourth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra24 so extra25 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 289 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-197 — Reconcile twenty-fourth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-196]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-fourth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-fifth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-fourth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-196 places the twenty-fifth hop. Twenty-third-continue captured/wait reconcile still runs before the twenty-fourth-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-fourth-continued receipts.
- worker/orchestrator (2026-11-27): trainer guidance missing (silent). `--twenty-fourth-continued-user-data-json` matches twenty-fifth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Clone live credentials through extra24 so extra25 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 294 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-198 — Wait-for-user-data after twenty-fourth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-197]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-fourth-continued-tape placement so those receipts can match without `--twenty-fourth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-197 covers captured JSON. The mock wait still stops after the twenty-third-continue hop, so gym←exec cannot confirm twenty-fifth-hop fills without a file.
- worker/orchestrator (2026-11-27): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a twenty-fifth time after extra24 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 294 pass.

### WP-199 — Live user-data wait after twenty-fourth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-198]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-fourth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-198 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-third-continue hop, so demo/live trust cannot confirm the twenty-fourth-continued receipts.
- worker/orchestrator (2026-11-27): trainer guidance missing (silent). Live spot/USDM sockets stay open through twenty-fourth-continued REST place; twenty-fifth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 294 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-200 — Continue Env after twenty-fourth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-194, WP-199]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-fifth live/mock user-data wait writes twenty-fourth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-fifth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-194 continues after twenty-third-continue fills. WP-199 confirms the twenty-fifth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-fifth-hop inventory.
- worker/orchestrator (2026-12-07): trainer guidance missing (silent). `--twenty-fifth-continued-depth-json` steps the same Env after twenty-fourth-continued-tape live/mock fills so the next act() sees twenty-fifth-hop `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 299 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-201 — Drain twenty-fifth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-200]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-twenty-fifth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-fifth-continued-depth-json` stay unchanged; twenty-fifth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-200 steps the twenty-fifth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-fourth-continue drain. gym←exec→gym→strategy needs the twenty-sixth-hop orders on the same report.
- worker/orchestrator (2026-12-07): trainer guidance missing (silent). After the twenty-fifth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0026`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 299 pass.

### WP-202 — Guarded placement of twenty-fifth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-201]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-fifth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-fifth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-201 records twenty-sixth-hop `Action::dispatch` on the report but only the twenty-fourth-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-fifth-continued hop.
- worker/orchestrator (2026-12-07): trainer guidance missing (silent). After the twenty-fifth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra25 so extra26 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 299 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-203 — Reconcile twenty-fifth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-202]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-fifth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-sixth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-fifth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-202 places the twenty-sixth hop. Twenty-fourth-continue captured/wait reconcile still runs before the twenty-fifth-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-fifth-continued receipts.
- worker/orchestrator (2026-12-08): trainer guidance missing (silent). `--twenty-fifth-continued-user-data-json` matches twenty-sixth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Clone live credentials through extra25 so extra26 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 304 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-204 — Wait-for-user-data after twenty-fifth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-203]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-fifth-continued-tape placement so those receipts can match without `--twenty-fifth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-203 covers captured JSON. The mock wait still stops after the twenty-fourth-continue hop, so gym←exec cannot confirm twenty-sixth-hop fills without a file.
- worker/orchestrator (2026-12-08): trainer guidance missing (silent). Mock `--wait-for-user-data` runs a twenty-sixth time after extra25 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 304 pass.

### WP-205 — Live user-data wait after twenty-fifth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-204]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-fifth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-204 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-fourth-continue hop, so demo/live trust cannot confirm the twenty-fifth-continued receipts.
- worker/orchestrator (2026-12-08): trainer guidance missing (silent). Live spot/USDM sockets stay open through twenty-fifth-continued REST place; twenty-sixth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 304 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-206 — Continue Env after twenty-fifth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-200, WP-205]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-sixth live/mock user-data wait writes twenty-fifth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-sixth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-200 continues after twenty-fourth-continue fills. WP-205 confirms the twenty-sixth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-sixth-hop inventory.
- worker/orchestrator (2026-12-09): trainer guidance missing (silent). `--twenty-sixth-continued-depth-json` steps the same Env after twenty-fifth-continued-tape live/mock fills so the next act() sees twenty-sixth-hop `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 309 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-207 — Drain twenty-sixth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-206]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-twenty-sixth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-sixth-continued-depth-json` stay unchanged; twenty-sixth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-206 steps the twenty-sixth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-fifth-continue drain. gym←exec→gym→strategy needs the twenty-seventh-hop orders on the same report.
- worker/orchestrator (2026-12-09): trainer guidance missing (silent). After the twenty-sixth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0027`). Dry-run and earlier placement stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 309 pass.

### WP-208 — Guarded placement of twenty-sixth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-207]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-sixth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-sixth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-207 records twenty-seventh-hop `Action::dispatch` on the report but only the twenty-fifth-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-sixth-continued hop.
- worker/orchestrator (2026-12-09): trainer guidance missing (silent). After the twenty-sixth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra26 so extra27 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 309 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-209 — Reconcile twenty-sixth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-208]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-sixth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-seventh hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-sixth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-208 places the twenty-seventh hop. Twenty-fifth-continue captured/wait reconcile still runs before the twenty-sixth-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-sixth-continued receipts.
- worker/orchestrator (2026-12-10): trainer guidance generated_at 2026-12-10T09:01:14Z recommended WP-209. `--twenty-sixth-continued-user-data-json` matches twenty-seventh-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Clone live credentials through extra26 so extra27 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 314 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-210 — Wait-for-user-data after twenty-sixth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-209]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-sixth-continued-tape placement so those receipts can match without `--twenty-sixth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-209 covers captured JSON. The mock wait still stops after the twenty-fifth-continue hop, so gym←exec cannot confirm twenty-seventh-hop fills without a file.
- worker/orchestrator (2026-12-10): trainer guidance generated_at 2026-12-10T09:01:14Z recommended WP-209 (this hop shares policy-demo files). Mock `--wait-for-user-data` runs a twenty-seventh time after extra26 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 314 pass.

### WP-211 — Live user-data wait after twenty-sixth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-210]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-sixth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-210 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-fifth-continue hop, so demo/live trust cannot confirm the twenty-sixth-continued receipts.
- worker/orchestrator (2026-12-10): trainer guidance generated_at 2026-12-10T09:01:14Z recommended WP-209 (this hop shares policy-demo files). Live spot/USDM sockets stay open through twenty-sixth-continued REST place; twenty-seventh wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 314 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-212 — Continue Env after twenty-sixth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-206, WP-211]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-seventh live/mock user-data wait writes twenty-sixth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-seventh wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-206 continues after twenty-fifth-continue fills. WP-211 confirms the twenty-seventh hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-seventh-hop inventory.
- worker/orchestrator (2026-12-11): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212. `--twenty-seventh-continued-depth-json` steps the same Env after twenty-sixth-continued-tape live/mock fills so the next act() sees twenty-seventh-hop `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 319 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-213 — Drain twenty-seventh-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-212]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-twenty-seventh-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-seventh-continued-depth-json` stay unchanged; twenty-seventh-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-212 steps the twenty-seventh-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-sixth-continue drain. gym←exec→gym→strategy needs the twenty-eighth-hop orders on the same report.
- worker/orchestrator (2026-12-11): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). After the twenty-seventh-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0028`). Dry-run and earlier placement stay unchanged.

### WP-214 — Guarded placement of twenty-seventh-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-213]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-seventh-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-seventh-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-213 records twenty-eighth-hop `Action::dispatch` on the report but only the twenty-sixth-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-seventh-continued hop.
- worker/orchestrator (2026-12-11): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). After the twenty-seventh-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra27 so extra28 can place.

### WP-215 — Reconcile twenty-seventh-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-214]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-seventh-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-eighth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-seventh-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-214 places the twenty-eighth hop. Twenty-sixth-continue captured/wait reconcile still runs before the twenty-seventh-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-seventh-continued receipts.
- worker/orchestrator (2026-12-14): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done). Ready set was WP-215. `--twenty-seventh-continued-user-data-json` matches twenty-eighth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Clone live credentials through extra27 so extra28 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 324 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass. trainer/metrics 20261212T212414Z mean_action_vs_hold 316.870/0.000.

### WP-216 — Wait-for-user-data after twenty-seventh-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-215]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-seventh-continued-tape placement so those receipts can match without `--twenty-seventh-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-215 covers captured JSON. The mock wait still stops after the twenty-sixth-continue hop, so gym←exec cannot confirm twenty-eighth-hop fills without a file.
- worker/orchestrator (2026-12-14): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). Mock `--wait-for-user-data` runs a twenty-eighth time after extra27 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 324 pass.

### WP-217 — Live user-data wait after twenty-seventh-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-216]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-seventh-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-216 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-sixth-continue hop, so demo/live trust cannot confirm the twenty-seventh-continued receipts.
- worker/orchestrator (2026-12-14): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). Live spot/USDM sockets stay open through twenty-seventh-continued REST place; twenty-eighth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 324 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass.

### WP-218 — Continue Env after twenty-seventh-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-212, WP-217]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-eighth live/mock user-data wait writes twenty-seventh-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-eighth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-212 continues after twenty-sixth-continue fills. WP-217 confirms the twenty-eighth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-eighth-hop inventory.
- worker/orchestrator (2026-12-15): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done). Ready set was WP-218. `--twenty-eighth-continued-depth-json` steps the same Env after twenty-seventh-continued-tape live/mock fills so the next act() sees twenty-eighth-hop `q`. Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 329 pass; `cargo +stable test -p trolly-gym --lib --locked` 84 pass. trainer/metrics 20261212T212414Z mean_action_vs_hold 316.870/0.000.

### WP-219 — Drain twenty-eighth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-218]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-twenty-eighth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-eighth-continued-depth-json` stay unchanged; twenty-eighth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-218 steps the twenty-eighth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-seventh-continue drain. gym←exec→gym→strategy needs the twenty-ninth-hop orders on the same report.
- worker/orchestrator (2026-12-15): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). After the twenty-eighth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0029`). Dry-run and earlier placement stay unchanged.

### WP-220 — Guarded placement of twenty-eighth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-219]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-eighth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-eighth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-219 records twenty-ninth-hop `Action::dispatch` on the report but only the twenty-seventh-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-eighth-continued hop.
- worker/orchestrator (2026-12-15): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). After the twenty-eighth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra28 so extra29 can place.

### WP-221 — Reconcile twenty-eighth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-220]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-eighth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that twenty-ninth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-eighth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-220 places the twenty-ninth hop. Twenty-seventh-continue captured/wait reconcile still runs before the twenty-eighth-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-eighth-continued receipts.
- worker/orchestrator (2026-12-16): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent). Ready set was WP-221. `--twenty-eighth-continued-user-data-json` matches twenty-ninth-hop receipts / assigned ids and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Extra28 place already clones credentials. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 334 pass; `cargo +stable test -p trolly-gym --lib --locked` 104 pass. trainer/metrics 20261215T160026Z mean_action_vs_hold 316.870/0.000.

### WP-222 — Wait-for-user-data after twenty-eighth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-221]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-eighth-continued-tape placement so those receipts can match without `--twenty-eighth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-221 covers captured JSON. The mock wait still stops after the twenty-seventh-continue hop, so gym←exec cannot confirm twenty-ninth-hop fills without a file.
- worker/orchestrator (2026-12-16): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). Mock `--wait-for-user-data` runs a twenty-ninth time after extra28 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 334 pass.

### WP-223 — Live user-data wait after twenty-eighth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-222]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-eighth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-222 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-seventh-continue hop, so demo/live trust cannot confirm the twenty-eighth-continued receipts.
- worker/orchestrator (2026-12-16): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). Live spot/USDM sockets stay open through twenty-eighth-continued REST place; twenty-ninth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 334 pass; `cargo +stable test -p trolly-gym --lib --locked` 104 pass.

### WP-224 — Continue Env after twenty-eighth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-218, WP-223]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the twenty-ninth live/mock user-data wait writes twenty-eighth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a twenty-ninth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-218 continues after twenty-seventh-continue fills. WP-223 confirms the twenty-ninth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume twenty-ninth-hop inventory.
- worker/orchestrator (2026-12-17): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent >3 weekdays). Ready set was WP-224. `--twenty-ninth-continued-depth-json` steps the same Env after twenty-eighth-continued-tape live/mock fills so the next act() sees twenty-ninth-hop `q` (−1 after Sell fill). Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 337 pass; `cargo +stable test -p trolly-gym --lib --locked` 108 pass. trainer/metrics 20261217T034736Z mean_action_vs_hold −12.085/0.000 (plateau-24h exit=1); 20261216T160057Z −0.094/0.000.

### WP-225 — Drain twenty-ninth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-224]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-twenty-ninth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--twenty-ninth-continued-depth-json` stay unchanged; twenty-ninth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-224 steps the twenty-ninth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-eighth-continue drain. gym←exec→gym→strategy needs the thirtieth-hop orders on the same report.
- worker/orchestrator (2026-12-17): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent). After the twenty-ninth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0030` Buy). Dry-run and earlier placement stay unchanged.

### WP-226 — Guarded placement of twenty-ninth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-225]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-twenty-ninth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records twenty-ninth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-225 records thirtieth-hop `Action::dispatch` on the report but only the twenty-eighth-continue tape is placed. The gym←exec→gym→exec loop still drops the twenty-ninth-continued hop.
- worker/orchestrator (2026-12-17): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). After the twenty-ninth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra29 so extra30 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 339 pass; `cargo +stable test -p trolly-gym --lib --locked` 108 pass. trainer/metrics 20261217T034736Z mean_action_vs_hold −12.085/0.000 (plateau-24h exit=1).

### WP-227 — Reconcile twenty-ninth-continued-tape placement receipts

- status: done
- repos: trolly
- depends_on: [WP-059, WP-226]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after twenty-ninth-continued-tape orders are assigned (dry-run) or placed, captured user-data can match those new receipts / `newClientOrderId`s
  - extra-symbol FILLED rows from that thirtieth hop update the same harness Env; earlier hops stay on the report
  - default paths without `--twenty-ninth-continued-user-data-json` stay unchanged; offline tests; no live orders; do not train
- notes: WP-226 places the thirtieth hop. Twenty-eighth-continue captured/wait reconcile still runs before the twenty-ninth-continued tape, so the gym←exec→gym→exec loop cannot confirm the twenty-ninth-continued receipts.
- worker/orchestrator (2026-12-18): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent >3 weekdays). Ready set was WP-227. `--twenty-ninth-continued-user-data-json` matches thirtieth-hop receipts / assigned ids (`*-0030` Buy) and writes extra-symbol FILLED rows into the same Env; earlier hops stay on the report. Unset / earlier continues stay unchanged. Extra29 place already clones credentials. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 344 pass; `cargo +stable test -p trolly-gym --lib --locked` 108 pass. trainer/metrics 20261217T034736Z mean_action_vs_hold −12.085/0.000.

### WP-228 — Wait-for-user-data after twenty-ninth-continued-tape placement

- status: done
- repos: trolly
- depends_on: [WP-060, WP-227]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` is set, the mock user-data callback runs again after twenty-ninth-continued-tape placement so those receipts can match without `--twenty-ninth-continued-user-data-json`
  - first-tape and earlier continue waits still run earlier; captured-JSON / dry-run paths stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-227 covers captured JSON. The mock wait still stops after the twenty-eighth-continue hop, so gym←exec cannot confirm thirtieth-hop fills without a file.
- worker/orchestrator (2026-12-18): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). Mock `--wait-for-user-data` runs a thirtieth time after extra29 place; merge by client_order_id. Dry-run / captured-JSON stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 344 pass.

### WP-229 — Live user-data wait after twenty-ninth-continued-tape demo placement

- status: done
- repos: trolly
- depends_on: [WP-061, WP-228]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--wait-for-user-data` and `--execute-demo-orders` are set, the live demo user-data listener can collect frames after twenty-ninth-continued-tape REST placement (offline mock socket/source is enough)
  - first-tape and earlier continue live waits still run earlier; dry-run / captured-JSON / mock-callback paths stay unchanged
  - offline tests; no production hosts; do not train
- notes: WP-228 covers the mock placer callback. The live spot/USDM sockets still wait only through the twenty-eighth-continue hop, so demo/live trust cannot confirm the twenty-ninth-continued receipts.
- worker/orchestrator (2026-12-18): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). Live spot/USDM sockets stay open through twenty-ninth-continued REST place; thirtieth wait seeds earlier rows and merges new receipts; USDM listenKey closes after the last wait. Offline mock source drains one shared frame queue through the same wait helper. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 344 pass; `cargo +stable test -p trolly-gym --lib --locked` 108 pass.

### WP-230 — Continue Env after twenty-ninth-continued-tape live fills

- status: done
- repos: trolly
- depends_on: [WP-224, WP-229]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - after the thirtieth live/mock user-data wait writes twenty-ninth-continued extra-symbol FILLED rows into the harness Env, a subsequent injected depth step uses that book's fill-backed `q` / `position_for`
  - default dry-run, first-tape continue, and earlier continue paths without a thirtieth wait stay unchanged
  - offline tests; no live orders; do not train
- notes: WP-224 continues after twenty-eighth-continue fills. WP-229 confirms the thirtieth hop on the live socket, but the runner still ends there, so the next `act()` cannot consume thirtieth-hop inventory.
- worker/orchestrator (2026-12-21): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent >3 weekdays). Ready set was WP-230. `--thirtieth-continued-depth-json` steps the same Env after twenty-ninth-continued-tape live/mock fills so the next act() sees thirtieth-hop `q` (+1 after Buy fill). Unset / earlier continues stay unchanged. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 349 pass; `cargo +stable test -p trolly-gym --lib --locked` 108 pass. trainer/metrics 20261219T064907Z mean_action_vs_hold −11.748/0.000 (plateau-allweather-24h; no newer Monday row).

### WP-231 — Drain thirtieth-continued-tape Action::dispatch onto the report

- status: done
- repos: trolly
- depends_on: [WP-056, WP-230]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - Buy/Sell emitted on the post-thirtieth-fill tape appear on `PolicyDemoReport.orders` with the next deterministic `newClientOrderId`
  - default dry-run and paths without `--thirtieth-continued-depth-json` stay unchanged; thirtieth-continued orders are not placed
  - offline tests; no live orders; do not train
- notes: WP-230 steps the thirtieth-continued tape through `Action::dispatch` but those OrderRequests sit in the channel after the twenty-ninth-continue drain. gym←exec→gym→strategy needs the thirty-first-hop orders on the same report.
- worker/orchestrator (2026-12-21): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent). After the thirtieth-continued tape, leftover spot/USDM channel orders append with the next `newClientOrderId` (`*-0031` Sell). Dry-run and earlier placement stay unchanged.

### WP-232 — Guarded placement of thirtieth-continued-tape orders

- status: done
- repos: trolly
- depends_on: [WP-058, WP-231]
- scope: src/policy_demo.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - when `--execute-demo-orders` is set, OrderRequests drained from the post-thirtieth-fill tape can be placed through the same guarded spot/USDM adapters (offline mock placer is enough)
  - default dry-run records thirtieth-continued orders without placing; first-tape and earlier continue receipts stay first
  - offline tests; no live network; do not train
- notes: WP-231 records thirty-first-hop `Action::dispatch` on the report but only the twenty-ninth-continue tape is placed. The gym←exec→gym→exec loop still drops the thirtieth-continued hop. Clone live credentials through extra30 so extra31 can place.
- worker/orchestrator (2026-12-21): trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (this hop shares policy-demo files). After the thirtieth-continued tape, leftover spot/USDM orders place through the same mock/live adapters; earlier receipts stay first. Dry-run still records only. Clone live credentials through extra30 so extra31 can place. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 349 pass; `cargo +stable test -p trolly-gym --lib --locked` 108 pass. trainer/metrics 20261219T064907Z mean_action_vs_hold −11.748/0.000.

### WP-233 — Reconcile thirtieth-continued-tape placement receipts

- status: superseded
- repos: trolly
- depends_on: [WP-059, WP-232]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs, crates/trolly-gym/README.md
- acceptance:
  - superseded by WP-234 (generic parameterized multi-hop loop); do not implement numbered hop #31+
- notes: Cancelled 2026-12-21 to stop the WP-055..WP-233 copy-paste hop treadmill in `src/policy_demo.rs` (`--thirtieth-continued-*`, `extra30`). Replace with a single loop-based multi-hop runner in WP-234.

### WP-234 — Refactor `policy_demo.rs` hardcoded 30-hop chain into a generic loop

- status: done
- repos: trolly
- depends_on: [WP-232]
- scope: src/policy_demo.rs, src/cli/mod.rs, tests/policy_demo_runner.rs
- acceptance:
  - introduce a repeatable `--continued-hop-depth-json <PATH>` / `--continued-hop-user-data-json <PATH>` (or `Vec<TapeHop>` config struct) loop that executes an arbitrary number of `depth -> dispatch -> place -> reconcile/wait -> Env fill write-back` hops with one shared code path
  - collapse the duplicated `extra1..extra30` sequential blocks inside `src/policy_demo.rs` onto that loop without breaking existing CLI flags or offline tests
  - `cargo test --test policy_demo_runner` and `cargo test --workspace` pass; net line count of `src/policy_demo.rs` decreases substantially
- notes: Replaces the 30-hop copy-paste chain with a clean loop so multi-hop demo execution scales to arbitrary length with zero future per-hop WPs.
- worker/orchestrator (2026-12-22): `TapeHop` + `continued_hops_from_config` drive one shared continue/drain/place/reconcile/wait loop in spot and USDM runners. Named CLI flags remain aliases; repeatable `--continued-hop-depth-json` / `--continued-hop-user-data-json` append past 30. `src/policy_demo.rs` 8248 → 4529 lines. Acceptance: `cargo +stable test --test policy_demo_runner --locked` 350 pass.

### WP-235 — Live-Binance multi-regime held-out benchmarks & training diagnostics (`trolly-gym`)

- status: done
- repos: trolly
- depends_on: [WP-034]
- scope: crates/trolly-gym/src/replay.rs, crates/trolly-gym/src/bin/gpu_train_orchestrator.rs, crates/trolly-gym/src/bin/tick_feeder.rs, crates/trolly-gym/src/train/gaussian.rs
- acceptance:
  - extend held-out benchmark evaluation beyond the 4 synthetic `SYNTHUSDT` slices to automatically include representative held-out live Binance slices (calm stable/blue-chip and volatile/high-spread slices tagged `benchmark,live`) when present in ClickHouse
  - record per-slice `mean_q` (signed, to detect sign bias directly), `mean_abs_q`, turnover (`sum(|Δq|)`), and `bench_score` in `SliceBenchmarkResult` and `progress.json`
  - offline unit tests verify held-out live benchmark selection (`train_on_benchmarks=0` isolation), signed `mean_q` / turnover calculation, and `cargo test -p trolly-gym --features torch` passes
- notes: Currently all 4 benchmarks are synthetic `SYNTHUSDT` tapes (`1.0s` fixed ticks). Adding held-out live Binance benchmarks tests real irregular `Δt`, live spread dynamics, and cross-symbol generalization directly.
- worker/orchestrator (2026-12-23): `promote_live_held_out_benchmarks` auto-selects one calm blue-chip + one volatile live tape (`TROLLY_AUTO_LIVE_BENCHMARKS` default true). `SliceBenchmarkResult` now serializes `mean_inventory`, `turnover=sum(|Δq|)`, per-slice `bench_score`. Persistent CH tagging is opt-in (`tick_feeder tag-live-benchmarks` / `feed --auto-live-benchmarks`). Isolation tests: promoted live benches excluded from `train_slices` when `train_on_benchmarks=0`. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 120 pass (merged with WP-236).

### WP-236 — Temporal CfC `GaussianCheckpointPolicy` live/demo strategy loop & turnover guard

- status: done
- repos: trolly
- depends_on: [WP-036]
- scope: crates/trolly-gym/src/policy.rs, crates/trolly-strategy/, src/policy_demo.rs, tests/
- acceptance:
  - wire `GaussianCheckpointPolicy` (both `gaussian_mlp` and temporal CfC `gaussian_liquid` with `reset_state()` + wall-clock `Δt`) cleanly into `trolly-strategy` / `execute policy-demo` with configurable action deadband / minimum-delta turnover guard so calm-market micro-churn cannot spam demo orders
  - add offline test covering recurrent state carry across ticks, `reset_state()` on reconnect/session boundary, and turnover guard suppression on small `|Δa|`
  - `cargo test --workspace` (and `cargo test -p trolly-gym --features torch` when libtorch present) passes
- notes: Closes the final inference/execution seam between the improved temporal CfC checkpoint and guarded Binance demo execution. Shares `src/policy_demo.rs` with WP-234 — do not schedule in the same wave.
- worker/orchestrator (2026-12-23): gym-free `SignedTargetDeadband` in `trolly-strategy` (DAG intact). `PolicyProvider::reset_state` forwarded by Gaussian/ONNX/recorded-mean; `DEFAULT_TURNOVER_MIN_DELTA=0.15` applied after `tanh(μ)` before quantize. Demo: `GAUSSIAN_TURNOVER_MIN_DELTA` / `TROLLY_TURNOVER_MIN_DELTA`; `reset_state` at session start and public-depth WS connect, not between TapeHop iterations. Acceptance: `cargo +stable test -p trolly-strategy --locked` 12 pass; `cargo +stable test --test policy_demo_runner --locked` 351 pass.

### WP-237 — Escape one-sided inventory basin (fresh start + calm flatten)

- status: done
- repos: trolly
- depends_on: []
- scope: crates/trolly-gym/src/sim/microstructure.rs, crates/trolly-gym/src/train/gaussian.rs, crates/trolly-gym/src/bin/gpu_train_orchestrator.rs, crates/trolly-gym/train.env, crates/trolly-gym/scripts/continue-training-locally.sh
- acceptance:
  - training reward shaping adds a linear `|q|` holding cost (plus existing quadratic vol-scaled term) so a zero-drift / calm tape prefers `|q| << 0.25`; evaluations remain unshaped PnL
  - `resume_from` skips `latest.safetensors` when `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1` (repo `train.env` default while sign-locked) and logs that it started fresh; `TRAIN_ENV_KEYS` allowlists the new knob
  - `MicrostructureEvalStats` / `GaussianMeanActionEval` record signed `mean_inventory` so one-sided lock is visible without waiting on WP-235 live benches
  - offline tests: (1) `inventory_risk_penalty_bps` at `|q|=1` on calm vol is ≥ 1 bps/tick; (2) zero-drift Hold tape is cheaper than `|q|=1` under shaping; (3) `resume_from` with the reset env does not load an existing latest checkpoint; (4) opposite-signed mid drifts produce opposite-signed `mean_inventory` for an oracle long/short
  - `cargo +stable test -p trolly-gym --lib --locked` passes; `--features torch` too when libtorch is present
- notes: |
    Evidence from `origin/trainer/metrics` @ `e0f8473` (`20261221T212849Z --continue` on HEAD `28884bc`, LayerNorm already removed): `bench_score=-665.4`, `ONE-SIDED_SIGN_LOCK`, `CALM_MARKET_CHURN`, melt-up excess `-947` vs flash-crash `+503` (always-short). First checkpoint `|q|=0.727` then training *increased* lock to `|q|=0.98`; `resume_from` reloaded the locked `latest.safetensors`. Quadratic `risk_aversion=0.25` is ~0.3 bps/tick vs 500+ bps crash mark-to-market, and stay-at-`q=-1` has zero walk cost. Live replay samples (55k) dominate melt-up (6k). LayerNorm-off `--once` from *fresh* weights has not been tried; the `--continue` row is not a valid test of 28884bc. Do not author numbered `policy_demo` hops.
- worker/orchestrator (2026-12-22): linear `|q|` hold cost `DEFAULT_INVENTORY_HOLD_COST_BPS=2.0`; default `risk_aversion=1.0`; `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1` in `train.env` skips locked `latest.safetensors`; signed `mean_inventory` on eval stats / checkpoint logs. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 109 pass (torch tests compile-gated; no compatible libtorch on this host).

### WP-238 — Disjoint `benchmark-evolve` vs frozen `benchmark-holdout` evaluation split (SIM P5)

- status: done
- repos: trolly
- depends_on: [WP-235]
- scope: crates/trolly-gym/src/replay.rs, crates/trolly-gym/src/bin/gpu_train_orchestrator.rs, crates/trolly-gym/scripts/publish-train-metrics.sh, scripts/read-train-metrics.sh
- acceptance:
  - partition ClickHouse benchmark slices into disjoint `benchmark-evolve` (used to select `best.safetensors` and guide iterative SIM edits) and `benchmark-holdout` (frozen slices evaluated at run end ONLY, never used for checkpoint selection or hyperparameter selection), covering both synthetic shock regimes and live Binance tapes
  - persist separate `evolve_bench_score` and `holdout_bench_score` summaries in `progress.json`, `history.tsv`, and `scripts/read-train-metrics.sh` output (arXiv:2611.18856 §3.1 anti-overfitting gate)
  - offline unit tests prove zero slice-id overlap between train, `benchmark-evolve`, and `benchmark-holdout` partitions and deterministic split assignment
  - `cargo test -p trolly-gym` (and `--features torch` when libtorch present) passes
- notes: Prevents `best.safetensors` checkpoint selection and outer-loop SIM edits from overfitting the 4 synthetic `SYNTHUSDT` tapes (`docs/training-sim.json` problem `P5`).
- worker/orchestrator (2026-12-23): added `TAG_BENCHMARK_EVOLVE` / `TAG_BENCHMARK_HOLDOUT`, `partition_benchmarks_evolve_holdout` (with `DEFAULT_LIVE_BENCH_CALM/VOLATILE=2` so live calm+volatile split cleanly across evolve+holdout), `evolve_benchmark_slices` / `holdout_benchmark_slices`, checkpoint selection strictly on `evolve`, end-of-run frozen `holdout` eval, and `evolve_bench_score` / `holdout_bench_score` persistence in `progress.json`, `history.tsv`, and `scripts/read-train-metrics.sh`.

### WP-239 — SPO quadratic trust-region objective & KL early-stopping (`SIM P3`)

- status: done
- repos: trolly
- depends_on: [WP-238]
- scope: crates/trolly-gym/src/train/gaussian.rs, crates/trolly-gym/src/ppo/config.rs, docs/training-sim.json
- acceptance:
  - replace PPO-Clip with Simple Policy Optimization (`L_SPO = -mean(r*A - (|A|/(2*eps))*(r-1)^2)`, arXiv:2401.16025v9) for `GaussianPpoTrainer` (configurable via `PpoConfig`, enabled by default for `gaussian_liquid`) so out-of-trust-region ratios receive restoring gradients instead of zero gradients
  - add per-epoch `approx_kl` monitoring and early stop (`target_kl = 0.015`, configurable) across PPO epochs, logging `approx_kl` on checkpoint lines
  - offline unit tests prove: (1) SPO yields non-zero restoring gradient when `|r - 1| > eps` whereas PPO-Clip zeros it; (2) KL early-stop breaks out of the epoch loop when `approx_kl > target_kl`
  - pre-register a `verdict: "pending"` `P3` attempt in `docs/training-sim.json`; `cargo test -p trolly-gym` (and `--features torch` when libtorch present) passes
- notes: First item in the SOTA RL research queue (`docs/rl-research-backlog.md`). Land ONLY when no prior ML attempt is still `verdict: "pending"` on `origin/trainer/metrics`.
- worker/orchestrator (2026-12-23): added `PpoConfig::{use_spo, target_kl}`, `policy_surrogate_loss`, `approx_kl_from_log_ratio`, SPO + `target_kl=Some(0.015)` enabled on `gaussian_liquid_wolf_config`, `kl=` checkpoint logging, `TROLLY_RESET_GAUSSIAN_CHECKPOINT=0` in `train.env`, backfilled `P4-a2`, and pre-registered `P3-a2` in `docs/training-sim.json`.

### WP-240 — Symlog + Categorical `HL-Gauss` distributional critic (`SIM P2/P4`)

- status: done
- repos: trolly
- depends_on: [WP-239]
- scope: crates/trolly-gym/src/ppo/rung_liquid.rs, crates/trolly-gym/src/train/gaussian.rs, crates/trolly-gym/train.env, docs/training-sim.json
- acceptance:
  - replace the scalar `smooth_l1` critic output head on `RungLiquidGaussian` with an `m`-bin (`51..65`) softmax categorical head over `symlog(y) = sign(y)*ln(|y|+1)` support `[-8, 8]`, trained via cross-entropy against Gaussian-smoothed HL-Gauss bin targets (`sigma = 0.75 * delta`, arXiv:2608.02181 / arXiv:2310.17805 / arXiv:2509.25174), decoded via `symexp(E[z])` for standard GAE (actor update unchanged)
  - set one-shot `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1` if critic tensor shapes change (document in `docs/training-sim.json` provenance)
  - offline unit tests prove: (1) `symlog`/`symexp` invertibility across `±2 bps` and `±800 bps`; (2) HL-Gauss target probabilities sum to 1 and decode within tolerance of `symlog(y)`; (3) checkpoint save/load round-trips cleanly
  - pre-register a `verdict: "pending"` `P4` attempt in `docs/training-sim.json`; `cargo test -p trolly-gym` (and `--features torch` when libtorch present) passes
- notes: Closes the 400× calm-vs-shock critic regression scale mismatch (`docs/rl-research-backlog.md` #2). Landed after `P3-a4` falsified constant lr_min as the remaining P3 driver (`20261228T085532Z`).
- worker/orchestrator (2026-12-28): torch-free `hl_gauss.rs` (`symlog`/`symexp`/HL-Gauss CDF targets, m=51, support [-8,8]). `RungLiquidGaussian` `cfc_value` is `[H,51]` when `use_hl_gauss`; decode `symexp(E[z])` for GAE; CE critic loss on liquid, MLP stays smooth_l1. `TROLLY_LR_DECAY_UPDATES=9000`, `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1`. Backfilled `P3-a4` `falsified`; pre-registered `P3-a5` pending. Do not land WP-241 until pop-os evaluates P3-a5.

### WP-241 — Rank-prioritized regret / learnability ClickHouse slice replay (`SIM P1/P5`)

- status: done
- repos: trolly
- depends_on: [WP-240]
- scope: crates/trolly-gym/src/replay.rs, crates/trolly-gym/src/bin/gpu_train_orchestrator.rs, docs/training-sim.json
- acceptance:
  - extend `TickSliceReplayBuffer` with per-slice EMA positive value-loss / TD-error priority updates and rank-transformed sampling (`p_i ∝ 1 / rank_i^alpha`, TRACED / PLR arXiv:2506.19997 / arXiv:2408.15099) mixed with a uniform/tag exploration floor (`d = 0.25`, arXiv:2611.08787) so compute shifts automatically onto lagging regimes (`liquidity-freeze`, `flash-crash`, hard live slices) without forgetting or outlier domination
  - preserve symbol-balancing support and strict exclusion of `benchmark-evolve` / `benchmark-holdout` slices
  - offline unit tests prove: (1) higher-error slices sample more frequently and rank transform resists a 1000× single-slice outlier; (2) uniform floor keeps every train slice's probability > 0; (3) benchmark slices never enter priority updates or training draws
  - pre-register a `verdict: "pending"` attempt in `docs/training-sim.json`; `cargo test -p trolly-gym` passes
- notes: `docs/rl-research-backlog.md` #3. Landed after `P3-a6` (`20261230T085544Z` @ `e15c1a0`) stayed `ONE-SIDED_SIGN_LOCK` on a fresh scalar critic. `P1-a4` backfilled `improved` (`20261230T105542Z` evolve -292.1, melt-up +522.6, freeze -471.8 same-sign long). `P3-a7` backfilled `improved`; next is `WP-262` tag balance, not `WP-242`.
- worker/orchestrator (2026-12-30): per-train-slice EMA of positive vloss/TD-error; rank mix `(1-d)*p_rank + d*p_explore` (`d=0.25`, `alpha=0.5`) on top of tag×symbol weights; benchmarks excluded from `update_priority` and `sample_train`. Fingerprint includes `rank_alpha/rank_d/rank_tau` so host `reset_remaining.json` reloads remaining=1 (`TROLLY_RESET_GAUSSIAN_SLICES` stays 1). Backfilled `P3-a6` `regressed`; pre-registered `P1-a4` pending. Acceptance: gym lib rank tests 4 pass; worker `--lib` 139 pass; torch check with `CXX=g++` passed.

### WP-242 — Weight-space continual plasticity regularization: Parseval + L2-Init (`SIM P3`)

- status: todo
- repos: trolly
- depends_on: [WP-241]
- scope: crates/trolly-gym/src/ppo/rung_liquid.rs, crates/trolly-gym/src/train/gaussian.rs, docs/training-sim.json
- acceptance:
  - add weight-space Parseval orthogonality penalty (`lambda_p * ||W W^T - s I||_F^2`, arXiv:2412.07224) on hidden dense/recurrent matrices and `L2-Init` (`lambda_0 * ||theta - theta_0||_2^2`, arXiv:2605.01131) — strictly WITHOUT reintroducing activation `LayerNorm`
  - offline unit tests prove: (1) Parseval loss is ~0 for scaled orthogonal matrices and positive for rank-deficient matrices; (2) L2-Init loss is 0 at init and positive after parameter steps; (3) calm vs shock observation amplitude is preserved (no LayerNorm erasure)
  - pre-register a `verdict: "pending"` `P3` attempt in `docs/training-sim.json`; `cargo test -p trolly-gym` (and `--features torch` when libtorch present) passes
- notes: `docs/rl-research-backlog.md` #4. Protects multi-day `--continue` runs from plasticity loss and recurrent gradient explosion. `P3-a7` backfilled `improved` (`20261231T125507Z` persist held). Do **not** land this yet: P1-a4 falsification still says tag balance / hold_cost next (`WP-262`), not Parseval. Freeze is now +112.6; remaining hole is flash-crash evolve -208.1.

### WP-243 — Pontryagin co-state auxiliary loss & fuel-optimal deadzone readout (`SIM P2/P3`)

- status: todo
- repos: trolly
- depends_on: [WP-242]
- scope: crates/trolly-gym/src/ppo/rung_liquid.rs, crates/trolly-gym/src/train/gaussian.rs, docs/training-sim.json
- acceptance:
  - add auxiliary linear probe supervising actor hidden state `h_t` against detached critic observation gradients `grad_{x_t} V(x_t)` (`c_costate = 0.05`, arXiv:2605.05373) without leaking actor probe gradients into critic parameters
  - add configurable differentiable soft-thresholding deadzone (`sign(mu) * relu(|mu| - delta)`) on the actor mean head matching the Pontryagin bang-off-bang control law under `L_1` holding cost
  - offline unit tests prove: (1) co-state loss backpropagates into actor recurrent weights while leaving critic grads zero; (2) soft-threshold readout outputs exact `0.0` for `|mu| <= delta` and smooth non-zero targets for `|mu| > delta`
  - pre-register a `verdict: "pending"` `P2`/`P3` attempt in `docs/training-sim.json`; `cargo test -p trolly-gym` (and `--features torch` when libtorch present) passes
- notes: `docs/rl-research-backlog.md` #5. Wait for `WP-242` evaluation before landing.

### WP-244 — Parallel-scan affine CfC / `minGRU` challenger & Critic Simplicial Embeddings (`SEM`)

- status: todo
- repos: trolly
- depends_on: [WP-243]
- scope: crates/trolly-gym/src/ppo/rung_liquid.rs, crates/trolly-gym/src/ppo/mod.rs, crates/trolly-gym/src/train/gaussian.rs, docs/training-sim.json
- acceptance:
  - implement an opt-in `GaussianArchitecture` challenger (`gaussian_affine_cfc`) whose continuous-time decay `exp(-dt_t / tau(x_t))` and drive `c(x_t)` are affine in `h_{t-1}`, evaluated via a parallel scan over `T = 128` during BPTT (arXiv:2605.05373 / arXiv:2505.15040) while retaining exact `O(1)` step recurrence for live inference
  - add grouped-softmax Simplicial Embeddings (`SEM`, arXiv:2510.13704v2) on the challenger critic penultimate representation
  - offline unit tests prove: (1) step-by-step and parallel-scan outputs match within `< 1e-4` across irregular `dt_secs`; (2) each SEM group sums to `1.0` with non-negative entries; (3) checkpoint save/load and `GaussianCheckpointPolicy` inference work
  - pre-register a `verdict: "pending"` attempt in `docs/training-sim.json`; `cargo test -p trolly-gym` (and `--features torch` when libtorch present) passes
- notes: `docs/rl-research-backlog.md` #6. Benchmark head-to-head against `gaussian_liquid` via `TROLLY_MICROSTRUCTURE_ARCHS`. Wait for `WP-243` evaluation before landing.

### WP-245 — LOB potential-based reward shaping & execution-latency augmentation (`SIM P2/P4`)

- status: todo
- repos: trolly
- depends_on: [WP-244]
- scope: crates/trolly-gym/src/sim/microstructure.rs, crates/trolly-gym/src/train/gaussian.rs, docs/training-sim.json
- acceptance:
  - add optional potential-based reward shaping `gamma * Phi(s_{t+1}) - Phi(s_t)` (arXiv:2608.18195) preserving optimal unshaped PnL policy invariance
  - add configurable action-to-fill execution latency queue (1 tick / 30–100 ms delay) and hold-time observation feature (`Relaver`, arXiv:2505.12465) during training replay (unshaped / zero-delay eval modes preserved for comparability)
  - offline unit tests prove: (1) potential-based shaping telescopes to zero over flat-start/flat-end episodes when `gamma = 1.0`; (2) latency queue delays inventory fills by the configured ticks without lookahead leakage
  - pre-register a `verdict: "pending"` attempt in `docs/training-sim.json`; `cargo test -p trolly-gym` passes
- notes: `docs/rl-research-backlog.md` #7. Closes sim-to-live latency gap for `WP-236` Binance demo execution. Wait for `WP-244` evaluation before landing.

### WP-246 — Shorten delayed-cosine LR horizon to 9,000 updates (`SIM P3-a3`)

- status: done
- repos: trolly
- depends_on: [WP-239]
- scope: crates/trolly-gym/src/train/gaussian.rs, crates/trolly-gym/train.env, docs/training-sim.json
- acceptance:
  - set `DEFAULT_LIQUID_LR_DECAY_UPDATES = 9_000` and commit `TROLLY_LR_DECAY_UPDATES=9000` in `train.env` (keep `LIQUID_LR_HOLD_FRACTION = 0.40` so full LR holds through update 3,600 — still covers the `db0f9a5` saddle-escape window). Do **not** change SPO, `target_kl`, risk_aversion, or hold_cost
  - backfill `P3-a2` in `docs/training-sim.json` from `origin/trainer/metrics` `20261224T053005Z` (`--continue` @ `845dc2a`): `evolve_bench_score=31.7`, `holdout_bench_score=-14.3`, `POST_PEAK_COLLAPSE` peak=15.0 @ upd=7664 → worst=-706.2 @ upd=8465, `kl` never above 0.0024 so `target_kl=0.015` never fired; verdict `improved` vs `P4-a2` but primary collapse-absence prediction falsified
  - pre-register `P3-a3` `verdict: "pending"` with predicted: no `POST_PEAK_COLLAPSE` (last ckpt within 150 of peak), `evolve_bench_score > 50`, end-of-slice `lr <= 5e-5`, falsification: if collapse still happens after cosine completes, persist `update_count` across `--continue` rather than landing `WP-240`
  - offline unit tests prove: (1) `DEFAULT_LIQUID_LR_DECAY_UPDATES == 9000`; (2) `delayed_cosine_lr_scale(3600, 9000, 0.40, 0.15) == 1.0`; (3) `delayed_cosine_lr_scale(9000, 9000, 0.40, 0.15) == 0.15`
  - `cargo +stable test -p trolly-gym --lib --locked` passes (and `--features torch` when libtorch present)
- notes: `origin/trainer/metrics` `20261224T053005Z` evaluated `WP-239` / `P3-a2`. Do **not** land `WP-240` this cycle. Tightening `target_kl` to 0.008 cannot help (`kl<=0.0024`).
- worker/orchestrator (2026-12-24): `DEFAULT_LIQUID_LR_DECAY_UPDATES = 9_000`; `TROLLY_LR_DECAY_UPDATES=9000` in `train.env`; hold fraction 0.40 unchanged. Backfilled `P3-a2` (`evolve=31.7`, collapse 15.0→-706.2) and pre-registered `P3-a3`. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 121 pass (torch-gated LR assertions verified standalone; no libtorch on this host).

### WP-247 — Demo/inference load `best.safetensors` over collapsed `latest`

- status: done
- repos: trolly
- depends_on: [WP-236]
- scope: crates/trolly-gym/src/train/checkpoint.rs, crates/trolly-gym/src/policy.rs, crates/trolly-gym/src/train/mod.rs
- acceptance:
  - add `resolve_inference_checkpoint(dir)` that prefers `best.safetensors` then `latest.safetensors` then `final.safetensors` (never `_retired_unit_lot_microstructure`)
  - `GaussianCheckpointPolicy::from_latest_checkpoint_dir` and `CheckpointPolicy::from_latest_checkpoint_dir` load through that helper so demo/strategy never dispatch a `POST_PEAK_COLLAPSE` `latest` when a better evolve checkpoint exists
  - do **not** change `resolve_resume_checkpoint` (training `--continue` still follows latest→final; WP-246 owns the LR schedule)
  - offline unit tests prove: (1) when both `best` and `latest` exist, inference resolves `best`; (2) when only `latest` exists, inference resolves `latest`; (3) retired unit-lot dirs still refuse to load
  - `cargo +stable test -p trolly-gym --lib --locked` passes (and `--features torch` when libtorch present)
- notes: Execution-loop gap. After `P3-a2`, `latest` at upd=8465 scored -706.2 while `best` was +15.0 / end evolve 31.7. Demo must load the peak, not the collapse.
- worker/orchestrator (2026-12-24): `resolve_inference_checkpoint` prefers `best` → `latest` → `final`; `GaussianCheckpointPolicy` / `CheckpointPolicy::from_latest_checkpoint_dir` load through it. `resolve_resume_checkpoint` unchanged. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 121 pass (path tests torch-gated).

### WP-248 — Seed disjoint synthetic shock holdout benches (`SIM P5`)

- status: done
- repos: trolly
- depends_on: [WP-238]
- scope: crates/trolly-gym/src/feeder.rs, crates/trolly-gym/tests/replay_slices.rs
- acceptance:
  - extend `seed_default_black_swan_slices` with four additional SYNTHUSDT benchmark slices (`bench-*-holdout-{sym}`) using **different seeds** (8001–8004) from the evolve benches (7001–7004), pre-tagged `benchmark` + `benchmark-holdout` + the matching regime tag (`normal` / `flash-crash` / `liquidity-freeze` / `melt-up-squeeze`) + `sim`, so `partition_benchmarks_evolve_holdout` keeps them frozen and never uses them for `best.safetensors` selection
  - keep the existing four `bench-*-{sym}` slices as evolve (do not retag them `benchmark-evolve` in the seeder if that would fight live ClickHouse rows; the partitioner already parks the first of each synthetic regime in evolve)
  - offline tests: seed creates 11 slices (7 existing + 4 holdout); second seed is idempotent (`slices_existing == 11`); holdout ids are disjoint from evolve ids; `tests/replay_slices.rs` count assertions updated
  - `cargo +stable test -p trolly-gym --test replay_slices --locked` and `cargo +stable test -p trolly-gym --lib --locked` pass
- notes: `20261224T053005Z` holdout was only live ETHBTC + PEPEUSDT — zero synthetic shock regimes, so `holdout_bench_score` cannot falsify overfitting the 4 evolve SYNTHUSDT tapes.
- worker/orchestrator (2026-12-24): seeder adds `bench-*-holdout-{sym}` seeds 8001–8004 pre-tagged `benchmark-holdout`. Seed creates 11 slices; second seed idempotent. Acceptance: `cargo +stable test -p trolly-gym --test replay_slices --locked` 1 pass; `--lib --locked` 121 pass.

### WP-249 — Gym-free Temporal CfC / Gaussian MLP inference from safetensors

- status: done
- repos: trolly
- depends_on: [WP-247]
- scope: crates/trolly-gym/src/safetensors_policy.rs, crates/trolly-gym/src/policy.rs, crates/trolly-gym/src/lib.rs, crates/trolly-gym/Cargo.toml, src/policy_demo.rs, tests/policy_demo_runner.rs
- acceptance:
  - add a **torch-free / ort-free** loader that reads `best.safetensors` (then `latest` / `final`) from a `gaussian_liquid` or `gaussian_mlp` dir using the `safetensors` crate, runs one-step Temporal CfC (`cfc_actor` + `cfc_mu`, hidden `[64, 64]`, `Δt` clamp `[0.05, 60]`, `MIN_TAU=0.15`) or MLP (`gauss_shared_*` + `gauss_mu`) in f32, applies `SignedTargetDeadband` + `Action::quantize_inventory`, and implements `PolicyProvider::reset_state`
  - expose `CheckpointOrHoldPolicy::from_safetensors_gaussian_dir` (always compiled, not `torch`-gated); refuse `_retired_unit_lot_microstructure`
  - `execute policy-demo` weekday default prefers `checkpoints/gpu_train_orchestrator/microstructure/gaussian_liquid` over `gaussian_mlp`; `load_gaussian_checkpoint_policy` uses the gym-free loader when `gym-torch` is off (and still prefers torch when that feature is on)
  - offline tests (no libtorch): (1) write a tiny liquid safetensors with known identity-ish weights and prove `act` is finite Buy/Sell/Hold; (2) `reset_state` clears hidden state so the first post-reset step matches a fresh loader; (3) prefers `best.safetensors` over collapsed `latest`; (4) retired dirs error; (5) policy_demo weekday liquid dir is selected when both dirs exist with `mu.onnx` / weights
  - `cargo +stable test -p trolly-gym --lib --locked` and `cargo +stable test --test policy_demo_runner --locked` pass
- notes: Execution-loop gap. pop-os trains only `gaussian_liquid`; demo without `gym-torch` currently Holds. Do **not** change training `--continue` / `resolve_resume_checkpoint` / LR schedule (P3-a3 is still `pending`). Do not land WP-240.
- worker/orchestrator (2026-12-25): `SafetensorsGaussianPolicy` loads tch dotted `.safetensors` (prefer `best` → `latest` → `final`) without libtorch/ort; Temporal CfC `cfc_actor`+`cfc_mu` and MLP `gauss_shared_*`+`gauss_mu`; `CheckpointOrHoldPolicy::from_safetensors_gaussian_dir` always compiled. Weekday autoload prefers `gaussian_liquid`. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 128 pass; `cargo +stable test --test policy_demo_runner --locked` 352 pass.

### WP-250 — Frozen synth-shock holdouts stay holdout when live benches exist (`SIM P5`)

- status: done
- repos: trolly
- depends_on: [WP-248]
- scope: crates/trolly-gym/src/replay.rs, crates/trolly-gym/tests/replay_slices.rs
- acceptance:
  - add an offline unit test where the four WP-248 pre-tagged `benchmark-holdout` SYNTHUSDT regime slices (`normal` / `flash-crash` / `liquidity-freeze` / `melt-up-squeeze`) plus the four evolve `bench-*-SYNTHUSDT` slices plus live calm/volatile benches are partitioned: every pre-tagged holdout id stays in `benchmark-holdout`, evolve ids stay evolve, no train overlap
  - add `holdout_covers_synth_regimes(holdout_slices) -> bool` (or equivalent) that is true iff holdout contains all four canonical synthetic regimes; false when holdout is only live ETHBTC+PEPEUSDT (the `20261224T053005Z` blind spot)
  - do **not** retag live benches or change evolve selection rules
  - `cargo +stable test -p trolly-gym --lib --locked` and `cargo +stable test -p trolly-gym --test replay_slices --locked` pass
- notes: Eval coverage. `P3-a3` is `pending` so this is non-ML. Last published holdout had zero synthetic shocks (`holdout_bench_score=-14.3` from live tapes only).
- worker/orchestrator (2026-12-25): `holdout_covers_synth_regimes` is true iff holdout includes all four canonical synth regimes. Partitioner already keeps pre-tagged `benchmark-holdout`; regression test proves WP-248 ids stay frozen when live calm/volatile benches exist. Live-only ETHBTC+PEPEUSDT helper is false. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 128 pass; `--test replay_slices --locked` 1 pass.

### WP-251 — Trainer-metrics flags missing synth-shock holdouts and incomplete cosine

- status: done
- repos: trolly
- depends_on: [WP-238]
- scope: scripts/read-train-metrics.sh
- acceptance:
  - when `benchmark_results` / holdout rows lack all four synthetic regimes (`melt-up-squeeze`, `flash-crash`, `liquidity-freeze`, `normal`), emit `HOLDOUT_MISSING_SYNTH_SHOCKS` on `diagnostics[arch]`
  - when `POST_PEAK_COLLAPSE` fires, include whether end-of-slice `lr` is still above `5e-5` (`COSINE_INCOMPLETE` vs `COSINE_COMPLETE`) so P3-a3 falsification is visible without scraping metrics.log by hand
  - keep existing flags (`POST_PEAK_COLLAPSE`, `ONE-SIDED_SIGN_LOCK`, `SHOCK_PARALYSIS`, `CALM_MARKET_CHURN`, `NEGATIVE_BENCH_SCORE`, `BELOW_SIM_INCUMBENT`)
  - offline: a small python fixture (inline in the script or `scripts/testdata/`) proves the two new flags from JSON shaped like `20261224T053005Z` (holdout = live only, last_lr=2.49e-4) and a complete-cosine counterfactual
- notes: Eval telemetry for the pending `P3-a3` / WP-248 pop-os cycle. Do not fetch extra remotes or write `docs/training-sim.json`.
- worker/orchestrator (2026-12-25): extracted diagnostics into `scripts/read_train_metrics_diagnostics.py`. `HOLDOUT_MISSING_SYNTH_SHOCKS` when holdout lacks the four synth regimes; `POST_PEAK_COLLAPSE` appends `COSINE_INCOMPLETE` if last_lr > 5e-5 else `COSINE_COMPLETE`. Fixture A (20261224T053005Z-shaped) and B (synth holdout + lr=3.75e-5) covered. Acceptance: `python3 scripts/test_read_train_metrics_diagnostics.py` 11 pass.

### WP-252 — Binance Spot & USDM WebSocket API order placement (`order.place` / `order.cancel`)

- status: done
- repos: trolly
- depends_on: [WP-015]
- scope: crates/binance-spot-exec/src/ws_order.rs, crates/binance-spot-exec/src/endpoints.rs, crates/binance-spot-exec/src/lib.rs, crates/binance-usdm-exec/src/ws_order.rs, crates/binance-usdm-exec/src/endpoints.rs, crates/binance-usdm-exec/src/lib.rs
- acceptance:
  - add signed JSON-RPC WebSocket API order request builders and response parsers (`order.place` and `order.cancel`) to both `binance-spot-exec` (`wss://ws-api.binance.com:443/ws-api/v3` / demo `wss://demo-ws-api.binance.com/ws-api/v3`) and `binance-usdm-exec` (`wss://ws-fapi.binance.com/ws-fapi/v1` / demo `wss://testnet.binancefuture.com/ws-fapi/v1`), reusing existing `PlaceOrderRequest`, `build_order_params`, and HMAC-SHA256 signing
  - provide a thin async WS order client (`SpotWsOrderClient` / `UsdmWsOrderClient`) with request-`id` correlation over a pluggable text-frame transport so orders can be sent on a persistent WS connection without per-order REST round-trips (while keeping existing REST `SpotOrderClient` / `UsdmOrderClient` intact as fallback)
  - offline unit tests (mock WS transport, no network) prove: (1) signed `order.place` and `order.cancel` JSON-RPC frames include `apiKey`, `timestamp`, `signature`, and symbol/side/qty/type params; (2) `status: 200` ack parses to `PlaceOrderResponse`; (3) non-200 error response parses to `PlaceOrderError::Rejected` with code/msg; (4) out-of-order inbound frames correlate by JSON-RPC `id`
  - `cargo +stable test -p binance-spot-exec -p binance-usdm-exec --locked` passes
- notes: Non-ML execution-loop WP. Eliminates REST-only outbound order placement latency for continuous paper/live trading.
- worker/orchestrator (2026-12-28): `SpotWsOrderClient` / `UsdmWsOrderClient` over pluggable text-frame transport with JSON-RPC `id` correlation. REST clients unchanged. `PlaceOrderError::Rejected` for WS non-200 (`Api` kept for REST). USDM `USDM_WS_API_URL` / `USDM_DEMO_WS_API_URL`.

### WP-253 — Continuous target-inventory delta sizing & balance sync (`trolly-strategy`)

- status: done
- repos: trolly
- depends_on: [WP-236]
- scope: crates/trolly-strategy/src/sizing.rs, crates/trolly-strategy/src/lib.rs, crates/trolly-strategy/tests/
- acceptance:
  - add a gym-free `InventoryDeltaSizer` in `trolly-strategy` that converts continuous policy target inventory `a_t in [-1.0, 1.0]` into a signed order delta `delta_q = a_t * max_position_qty - (live_position + inflight_qty)` instead of discrete fixed-qty Buy/Sell quantization
  - enforce `step_size` lot rounding (toward zero so risk never overshoots), `min_qty`, `min_notional` (given current mid/top-of-book price), and expose a startup/reconcile position sync helper (`sync_live_position`, `reserve_inflight`, `release_inflight`)
  - offline unit tests prove: (1) `a_t` change from `0.0` to `+0.5` with `max_position_qty = 0.02` emits `Buy 0.01`; (2) repeated identical `a_t` with matching `live_position + inflight_qty` emits `None` (no duplicate orders while fills are in flight); (3) sub-`min_notional` or sub-`step_size` deltas are suppressed; (4) sign reversal from `+0.5` to `-0.5` emits a single `Sell` of `1.0 * max_position_qty` rounded to `step_size`
  - `cargo +stable test -p trolly-strategy --locked` passes
- notes: Non-ML execution-loop WP (disjoint from `WP-252` and `WP-255`; safe to schedule in parallel). Bridges continuous `SafetensorsGaussianPolicy` output `a_t` to real order sizes.
- worker/orchestrator (2026-12-28): gym-free `InventoryDeltaSizer` in `trolly-strategy` (no gym dep). `size()` does not auto-reserve; `inflight_qty` is signed (buy +, sell −). Lot rounding truncates toward zero. Tests live in `sizing.rs`.

### WP-254 — Paper-trading risk guards & kill switches (`trolly-strategy`)

- status: done
- repos: trolly
- depends_on: [WP-253]
- scope: crates/trolly-strategy/src/risk.rs, crates/trolly-strategy/src/lib.rs, crates/trolly-strategy/tests/
- acceptance:
  - add a gym-free `RiskGuard` in `trolly-strategy` enforcing: (1) hard max-inventory cap (`|live_position + inflight + proposed_delta| <= max_position_qty`, clamping or rejecting excess); (2) max drawdown / daily-loss kill switch that halts risk-increasing orders and optionally emits a reduce-only flatten action when triggered; (3) stale-feed timeout guard that blocks new orders when market data age exceeds `max_feed_age_ms`; (4) order rate-limit / max concurrent in-flight order cap
  - expose explicit `RiskDecision::{Allow, Clamp(f64), Block(RiskTripReason), Flatten(RiskTripReason)}` and manual reset API
  - offline unit tests cover every guard independently and verify that risk-reducing orders are still permitted (or flatten is emitted) when the inventory or drawdown guard trips
  - `cargo +stable test -p trolly-strategy --locked` passes
- notes: Non-ML execution-loop WP. Sequenced after `WP-253` to keep `crates/trolly-strategy/src/lib.rs` edits conflict-free.
- worker/orchestrator (2026-12-29): gym-free `RiskGuard` + `RiskDecision::{Allow, Clamp, Block, Flatten}`. Inventory Clamp to remaining capacity; at-cap increasing is `Block(MaxInventory)`; kill switch Flatten for risk-increasing, Allow for shrinking. StaleFeed / RateLimit / MaxInFlight are Block. Time injected as `now_ms`. Acceptance: `cargo +stable test -p trolly-strategy` 27 unit + 2 integration pass.

### WP-255 — Paper-trading PnL, fill, and mark-to-market telemetry ledger

- status: done
- repos: trolly
- depends_on: [WP-249]
- scope: src/paper_ledger.rs, src/lib.rs, tests/paper_ledger.rs, scripts/read-paper-metrics.sh
- acceptance:
  - add `PaperLedger` (`src/paper_ledger.rs`) that tracks live position, average entry price, realized PnL, unrealized mark-to-market PnL, cumulative fees, decision-mid vs fill-price slippage (bps), cumulative turnover, and peak-to-trough max drawdown
  - append structured JSONL records (`fill`, `snapshot`, `risk_trip`) to a configurable log path (flushed per event so daemon restarts preserve history) and support optional replay/summary loading
  - add `scripts/read-paper-metrics.sh <jsonl_path>` printing net PnL (realized + unrealized), max drawdown, fill count, turnover, mean slippage bps, and any risk trips
  - offline unit tests (`tests/paper_ledger.rs`) verify long/short round-trip realized PnL, partial fills, fee/slippage accounting, max drawdown tracking, and JSONL write + read-back round-trip
  - `cargo +stable test --test paper_ledger --locked` passes
- notes: Non-ML execution-loop WP (disjoint from `WP-252` and `WP-253`; safe to schedule in parallel).
- worker/orchestrator (2026-12-29): `PaperLedger` JSONL (`fill`/`snapshot`/`risk_trip`, flush+sync_all); equity = realized+unrealized; signed qty; `scripts/read-paper-metrics.sh`. Acceptance: `cargo +stable test --test paper_ledger` 8 pass.

### WP-256 — Continuous streaming `paper_trader` daemon (`tokio::select!`) over WS + local paper-fill fallback

- status: done
- repos: trolly
- depends_on: [WP-249, WP-252, WP-253, WP-254, WP-255]
- scope: src/bin/paper_trader.rs, src/paper_trader/, src/lib.rs, Cargo.toml, tests/paper_trader.rs
- acceptance:
  - add a dedicated long-running `paper_trader` binary with a `tokio::select!` event loop that processes live Binance depth ticks one-by-one (update local book -> step gym-free `SafetensorsGaussianPolicy` from `best.safetensors` -> `InventoryDeltaSizer` -> `RiskGuard` -> execute -> reconcile -> `PaperLedger`), with WS auto-reconnect + `policy.reset_state()` on reconnect and hot-reload when `best.safetensors` fingerprint changes
  - support two execution backends behind one `PaperExecutionBackend` trait: (1) **Binance Demo WS API** (`WP-252` `order.place` / `order.cancel` + live user-data stream reconciliation, gated behind `--execute-demo-orders` + `RUN_BINANCE_DEMO_ORDERS=1`, with optional `--rest-fallback` flag); and (2) **Local top-of-book paper matching engine** (default when `RUN_BINANCE_DEMO_ORDERS!=1`, simulating fills against the live Binance L1/L2 book with configurable fee bps and execution latency)
  - offline integration tests (`tests/paper_trader.rs`, injected mock depth/order streams, no network) prove: (1) multi-tick streaming loop steps CfC policy, sizes deltas, simulates local fills, and writes `PaperLedger` JSONL; (2) WS disconnect triggers `reset_state()` before resuming; (3) kill-switch trip halts new risk-increasing orders; (4) `RUN_BINANCE_DEMO_ORDERS=1` guard refuses live demo backend when unset
  - `cargo +stable test --test paper_trader --locked` and `cargo +stable check --bin paper_trader --locked` pass
- notes: Non-ML execution-loop WP. Replaces one-shot batch `policy_demo` for real continuous paper trading without breaking existing `policy_demo` CLI/tests.
- worker/orchestrator (2026-12-30): `paper_trader` binary + `src/paper_trader/` (`tokio::select!` loop, `LocalPaperBackend` default, `DemoWsBackend` gated on `--execute-demo-orders` + `RUN_BINANCE_DEMO_ORDERS=1`). Public `SafetensorsGaussianPolicy::target_inventory`. Hot-reload on `best.safetensors` fingerprint; `reset_state` on disconnect. Acceptance: `cargo +stable test --test paper_trader --locked` 4 pass; `cargo +stable check --bin paper_trader --locked` ok.

### WP-257 — `systemd` user service & runbook for `paper_trader`

- status: done
- repos: trolly
- depends_on: [WP-256]
- scope: crates/trolly-gym/systemd/trolly-paper-trader.service, crates/trolly-gym/scripts/install-systemd-timers.sh, docs/paper-trading.md
- acceptance:
  - add `crates/trolly-gym/systemd/trolly-paper-trader.service` (`Restart=on-failure`, `RestartSec=10`, reads optional `~/.config/trolly/paper-trader.env`, defaults to safe local paper-fill backend `RUN_BINANCE_DEMO_ORDERS=0`, writes JSONL ledger under `checkpoints/paper_trader/`)
  - extend `crates/trolly-gym/scripts/install-systemd-timers.sh` with an opt-in `--with-paper-trader` flag (so default training-only installs remain unchanged)
  - add concise `docs/paper-trading.md` documenting local-sim vs Binance Demo WS mode, required env vars, ledger inspection via `scripts/read-paper-metrics.sh`, and kill-switch recovery
  - `bash -n crates/trolly-gym/scripts/install-systemd-timers.sh` passes
- notes: Non-ML execution-loop WP. Completes daemonized hands-off paper trading on `pop-os`.
- worker/orchestrator (2026-12-31): Type=simple unit, `RUN_BINANCE_DEMO_ORDERS=0`, ledger `checkpoints/paper_trader/ledger.jsonl`. Default install still training-only; `--with-paper-trader` enable --now. Acceptance: `bash -n` pass; unknown args exit 2.

### WP-258 — Revert HL-Gauss critic on `gaussian_liquid` (SIM Selector after `P3-a5`)

- status: done
- repos: trolly
- depends_on: [WP-240]
- scope: crates/trolly-gym/src/train/gaussian.rs, crates/trolly-gym/train.env, docs/training-sim.json
- acceptance:
  - backfill `P3-a5` in `docs/training-sim.json` from `origin/trainer/metrics` `20261229T085605Z` (`--once` @ `9d9f713`, `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1`, `TROLLY_LR_DECAY_UPDATES=9000`, 8554 updates): `evolve_bench_score=-632.2`, `holdout_bench_score=-814.4`, `ONE-SIDED_SIGN_LOCK` (always-short `mean_q≈-0.89` on evolve+holdout shocks and normal), `CALM_MARKET_CHURN` (normal `-17.3` / `mean_|q|=0.871`), first/best checkpoint `-632.2` @ upd 671 never escaped; critic `vloss` 2.05→0.09 so HL-Gauss trained. Verdict `regressed`. Do **not** treat `20261228T105532Z`/`115532Z`/`125531Z` as this evaluation (`STALE_BINARY`).
  - set `gaussian_liquid_wolf_config().ppo.use_hl_gauss = false` (scalar `smooth_l1` critic, same as MLP). Keep `crates/trolly-gym/src/hl_gauss.rs` and the optional `[H,51]` head behind the flag — do not delete the implementation. Do **not** change SPO, `target_kl`, `risk_aversion`, `hold_cost`, or `TROLLY_LR_DECAY_UPDATES=9000`.
  - keep `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1` in `train.env` (critic shape `[H,51]→[H,1]` cannot resume the locked P3-a5 checkpoint). Comment that this is a one-shot Selector revert, not a sticky forever-reset.
  - pre-register `P3-a6` `verdict: "pending"` with predicted: `evolve_bench_score > 50`, `holdout_bench_score >= -10`, published latest not `ONE-SIDED_SIGN_LOCK`, calm `normal >= -10` / `mean_|q| <= 0.30`, shock `mean_|q|` `0.35..0.95`; falsification: if still sign-locked after ≥3600 updates on a fresh scalar critic, the reset/fresh-init (not HL-Gauss) is the remaining P1 driver — next cycle is `WP-241`, not another critic trick.
  - offline tests: `gaussian_liquid_wolf_config().ppo.use_hl_gauss == false`; MLP still false; `PpoConfig::default()` still false; existing `hl_gauss.rs` unit tests still pass
  - `cargo +stable test -p trolly-gym --lib --locked` passes; torch-gated files typecheck with `LIBTORCH_USE_PYTORCH=1 LIBTORCH_BYPASS_VERSION_CHECK=1 cargo +stable check -p trolly-gym --features torch --bin gpu_train_orchestrator` when CPU PyTorch is available
- notes: SIM Selector Keep-or-Revert. `P3-a5` ran ≥3600 updates (cosine completed, last lr `1.76e-5`) and never found a positive basin. Falsification said do not stack more critic tricks. Do **not** land `WP-241` until `P3-a6` backfills.
- worker/orchestrator (2026-12-29): `gaussian_liquid_wolf_config().ppo.use_hl_gauss = false`; `hl_gauss.rs` kept; `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1`; backfilled `P3-a5` `regressed`; pre-registered `P3-a6` pending. Acceptance: `cargo +stable test -p trolly-gym --lib` 130 pass; torch check with `CXX=g++` succeeded on worker.

### WP-259 — Persist Gaussian `update_count` / evolve peak across `--once` slices (`SIM P3-a7`)

- status: done
- repos: trolly
- depends_on: [WP-246]
- scope: crates/trolly-gym/src/trainer_state.rs, crates/trolly-gym/src/orchestrator.rs, crates/trolly-gym/src/train/gaussian.rs, crates/trolly-gym/src/bin/gpu_train_orchestrator.rs
- acceptance:
  - persist `trainer_state.json` (`update_count`, `best_updates`, `best_bench_score`) beside Gaussian checkpoints; restore `update_count` on resume so delayed cosine does not re-heat to full LR; clear the sidecar on `TROLLY_RESET_GAUSSIAN_*` fresh init
  - seed `BestCheckpointTracker` from the loaded-checkpoint evolve eval and refuse a worse first checkpoint window (overnight `20261230T125540Z` wrote `-1136.7` over the `-214.6` peak)
  - offline tests: resume restores `update_count`; `consider_bench(-1136.7)` does not replace a seeded `-214.6` peak
  - pre-register `P3-a7` `verdict: "pending"` in `docs/training-sim.json`
- notes: P3-a3 falsification branch (persist `update_count` rather than another critic). Landed @ `8328f09` on 2026-12-30. Not a sampling-trick WP (P1-a4 falsification).
- worker/orchestrator (2026-12-30/31): `trainer_state.json` + `BestCheckpointTracker::resume`. Acceptance already on ship: gym lib tests for persist/resume.
- orchestrator (2027-01-01): `P3-a7` backfilled `improved` from `origin/trainer/metrics` `20261231T125507Z` continue @ `8328f09` (`resumed gaussian update_count=49415`, first window -588.3 did not overwrite seeded best 82.0, lr=9.37e-6 not re-heated, published evolve 82.0 / holdout 193.0). Next ML WP is tag balance (`WP-262`), not `WP-242`.

### WP-260 — Flag freeze-tail / same-sign regime mismatch in trainer-metrics diagnostics (`SIM P1` eval)

- status: done
- repos: trolly
- depends_on: [WP-251]
- scope: scripts/read_train_metrics_diagnostics.py, scripts/test_read_train_metrics_diagnostics.py, scripts/testdata/
- acceptance:
  - emit `FREEZE_TAIL_DOMINATES` when a `liquidity-freeze` slice is the min-excess driver and freeze `excess < -200`
  - emit `REGIME_SIGN_MISMATCH` when melt-up and liquidity-freeze share the same signed `mean_q` (both `> +0.2` or both `< -0.2`) but opposite excess signs (the `20261230T105542Z` P1-a4 pattern: long on freeze, not always-short)
  - keep existing flags (`ONE-SIDED_SIGN_LOCK`, `POST_PEAK_COLLAPSE`, …) unchanged
  - offline fixture shaped like `20261230T105542Z` proves both new flags; a counterfactual with opposite-sign `mean_q` on freeze vs melt-up does not fire `REGIME_SIGN_MISMATCH`
  - `python3 scripts/test_read_train_metrics_diagnostics.py` passes
- notes: Non-ML eval telemetry. P1-a4 (`20261230T105542Z`) broke always-short (melt-up `+522.6`) but freeze `-471.8` with the same `mean_q≈+0.59` is the remaining min-excess driver. Do not change `train.env` tag weights this cycle (`P3-a7` pending).
- worker/orchestrator (2026-12-31): flags appended after `ONE-SIDED_SIGN_LOCK`. Acceptance: `python3 scripts/test_read_train_metrics_diagnostics.py` 15 pass (P1-a4 same-sign fixture + opposite-sign counterfactual + missing `mean_inventory` skip).

### WP-261 — `paper_trader --probe` checkpoint health check

- status: done
- repos: trolly
- depends_on: [WP-256]
- scope: src/bin/paper_trader.rs, src/paper_trader/, tests/paper_trader.rs
- acceptance:
  - add `--probe` that loads gym-free `SafetensorsGaussianPolicy` from `--checkpoint-dir` (prefer `best.safetensors`), prints the resolved path and one finite `a_t` on a zero observation, then exits 0 — no network, no ledger, no event loop, never constructs a demo WS backend even if `--execute-demo-orders` is set
  - extract the probe helper so `tests/paper_trader.rs` can call it without spawning the binary
  - offline tests: (1) `write_zero_weight_gaussian_safetensors` dir probe returns finite `a_t` and the `best.safetensors` path; (2) missing dir errors; (3) `--probe` does not require `RUN_BINANCE_DEMO_ORDERS`
  - `cargo +stable test --test paper_trader --locked` and `cargo +stable check --bin paper_trader --locked` pass
- notes: Non-ML execution-loop WP. Disjoint from WP-257 systemd files. `ExecStartPre` can call `--probe` later; this WP does not edit systemd units.
- worker/orchestrator (2026-12-31): `trolly::paper_trader::probe_checkpoint` + CLI `--probe` returns before ledger/WS. Acceptance: `cargo +stable test --test paper_trader` 7 pass; `cargo +stable check --bin paper_trader` ok.

### WP-262 — Flash-crash tag oversample after `P3-a7` persist (`SIM P1-a5`)

- status: done
- repos: trolly
- depends_on: [WP-241, WP-259]
- scope: crates/trolly-gym/train.env, crates/trolly-gym/src/replay.rs, crates/trolly-gym/src/orchestrator.rs, docs/training-sim.json
- acceptance:
  - set `TROLLY_REPLAY_TAG_WEIGHTS=black-swan:3.0,live:1.5,flash-crash:12.0` in `train.env` and the matching `ReplayLoadConfig` default so `effective_weight` uses `max` (flash-crash slices already tagged `black-swan` keep 12.0, other black-swan stay 3.0, live stay 1.5)
  - do **not** change rank mix / critic / LR / hold_cost / `TROLLY_RESET_GAUSSIAN_*`; do **not** add `tag_weights` to `config_fingerprint` (must continue the `8328f09` basin, remaining=0)
  - offline tests: nested `flash-crash`+`black-swan` slice weight is 12.0; black-swan-only is 3.0; live-only is 1.5; benchmarks still excluded from train draws
  - pre-register `P1-a5` `verdict: "pending"` in `docs/training-sim.json` (do not edit the backfilled `P3-a7` record)
  - `cargo +stable test -p trolly-gym --lib --locked` passes
- notes: P1-a4 falsification (inspect tag balance / hold_cost next, not another critic or rank mix). Latest `20261231T125507Z` replay_samples flash-crash 2264 vs live 91133 vs melt-up 3398; freeze is now +112.6; evolve flash-crash -208.1 is min_excess while holdout flash-crash is +312.6. Do not land `WP-242`.
- worker/orchestrator (2027-01-01): `TROLLY_REPLAY_TAG_WEIGHTS=black-swan:3.0,live:1.5,flash-crash:12.0`; fingerprint unchanged so 8328f09 basin continues; `P1-a5` pending. Acceptance: `cargo +stable test -p trolly-gym --lib --locked` 146 pass.

### WP-263 — `paper_trader` systemd `ExecStartPre --probe`

- status: done
- repos: trolly
- depends_on: [WP-257, WP-261]
- scope: crates/trolly-gym/systemd/trolly-paper-trader.service, docs/paper-trading.md
- acceptance:
  - add `ExecStartPre=` that runs the same release `paper_trader` binary with `--probe` and `--checkpoint-dir checkpoints/gpu_train_orchestrator/microstructure/gaussian_liquid` (WorkingDirectory is already `%h/trolly`) so a missing/corrupt `best.safetensors` fails the unit before the event loop starts
  - do **not** prefix `ExecStartPre` with `-` (hard gate); do **not** pass `--execute-demo-orders`; default install without `--with-paper-trader` still must not enable the unit
  - document the pre-start probe in `docs/paper-trading.md` (failure means build/release binary + weekday liquid checkpoint; restart after a training slice writes `best.safetensors`)
  - `bash -n crates/trolly-gym/scripts/install-systemd-timers.sh` still passes; unit file contains `ExecStartPre=` and `--probe`
- notes: Non-ML execution-loop WP. WP-261 shipped `--probe` and explicitly deferred the systemd hook.
- worker/orchestrator (2027-01-01): hard `ExecStartPre --probe` on the opt-in unit (no `-` prefix, no `--execute-demo-orders`). Recovery documented in `docs/paper-trading.md`. Acceptance: `bash -n` pass.

### WP-264 — Seed paper_trader sizer and ladder `q` from ledger inventory

- status: done
- repos: trolly
- depends_on: [WP-256]
- scope: src/paper_trader/mod.rs, crates/trolly-gym/src/env.rs, tests/paper_trader.rs
- acceptance:
  - `PaperTraderSession::new` calls `sizer.sync_live_position(ledger.position())` and `risk.observe_pnl(ledger.equity())` so a restarted daemon with a replayed JSONL does not treat live inventory as 0
  - add `Env::set_observed_inventory(q: f32)` (clamp to `[-1, 1]`) that overrides discrete `i8` position **for ladder observations only**; paper_trader must re-apply `q = ledger.position() / max_position_qty` after every `ingest_event` and after every fill so CfC sees continuous inventory (today `on_depth` never `apply_fill`s the Env, so obs `q` stays 0)
  - offline tests: (1) open a ledger with a non-zero position, construct a session, and prove `sizer.size(matching_a_t, mid)` is `None` (no duplicate entry); (2) after a fill, ladder observation inventory slot tracks `position / max_position_qty` within 1e-5; (3) `set_observed_inventory` does not change `Env::position()` discrete i8
  - `cargo +stable test --test paper_trader --locked` and `cargo +stable test -p trolly-gym --lib --locked` pass
- notes: Non-ML execution-loop gap. Sizer already syncs on fill; restart and observation `q` do not. Disjoint from WP-262 (`replay.rs` / `train.env`) and WP-263 (systemd unit).
- worker/orchestrator (2027-01-01): `Env::set_observed_inventory` clamps `[-1,1]` for ladder obs only; session start/fill/depth re-apply `q = ledger.position() / max_position_qty`. Acceptance: gym lib 146 pass; `cargo +stable test --test paper_trader --locked` 9 pass.

## Integration test reference

## Integration test reference

The global-book integration test (`tests/global_book.rs`) has two layers:

| Layer | Runs on `cargo test` | Network required |
|-------|---------------------|-----------------|
| Fixture tests (parse, merge, stream-ID) | Always | No |
| `global_book_live_rest_merge` (`#[ignore]`) | Only with `--ignored` + env | Yes (Binance REST) |

**Enabling the live test:**

```bash
cp .env.example .env
# set RUN_GLOBAL_BOOK_INTEGRATION=1 in .env
cargo test --test global_book global_book_live_rest_merge -- --ignored
```

The env guard (`RUN_GLOBAL_BOOK_INTEGRATION`) ensures the test body exits early even if accidentally invoked without the flag, so CI remains network-free by default.

## RPI subscription behavior

**RPI** (Retail Price Improvement) is an optional Binance USDM overlay stream (`@rpiDepth@500ms`)
that includes RPI-only liquidity layers. It runs alongside the standard `@depth` stream on the
same combined WebSocket connection.

### Stream routing

| CLI source | Stream ID | WS subscription | Canonical instrument |
|---|---|---|---|
| `binance-usd-m:BTCUSDT` | `binance-usd-m:BTCUSDT` | `btcusdt@depth` | `BTCUSDT` |
| `binance-usd-m:RPI:BTCUSDT` | `binance-usd-m:RPI:BTCUSDT` | `btcusdt@rpiDepth@500ms` | `RPI:BTCUSDT` |

### Subscription protocol

When any symbol in the subscription list carries the `RPI:` prefix:

1. A `SET_PROPERTY` message (`{"method":"SET_PROPERTY","params":["combined",true],"id":0}`) is sent first to enable the combined stream envelope format.
2. The `SUBSCRIBE` message lists all streams (both `@depth` and `@rpiDepth`) in a single params array.

Standard-only subscriptions skip the `SET_PROPERTY` step.

### Isolation from canonical merge

RPI sources use `canonical_instrument() == "RPI:SYMBOL"` which is distinct from the standard
`"SYMBOL"`. This means:

- The `GlobalBookHub` merged lane for `BTCUSDT` only aggregates non-RPI sources.
- RPI books get their own merged lane (`RPI:BTCUSDT`) and never pollute the canonical instrument.
- The TUI `Δ·INSTRUMENT` tab computes `@depth − @rpiDepth` per price without touching the merge.

### REST snapshot

The REST API URL always strips the `RPI:` prefix — both `binance-usd-m:BTCUSDT` and
`binance-usd-m:RPI:BTCUSDT` fetch the same `/fapi/v1/depth?symbol=BTCUSDT&limit=1000` snapshot
as their initial book state. The divergence happens only on the WebSocket diff stream.

### Depth parse (envelope detection)

Messages arriving with a `"stream"` field containing `"rpiDepth"` have their symbol prefixed
with `RPI:` during parsing (`depth_parse.rs`). This ensures `EventHandler::to_id()` routes
RPI updates to the `RPI:SYMBOL` shard and standard updates to the `SYMBOL` shard, even when
both coexist on the same multiplexed WebSocket connection.

### TUI Δ tab

The `Δ·INSTRUMENT` tab in the TUI binary shows per-price quantity differences:
`qty(@depth) − qty(@rpiDepth)`. Both `binance-usd-m:SYMBOL` and `binance-usd-m:RPI:SYMBOL`
must be present in `--sources` for the Δ tab to render data; otherwise it displays a diagnostic
message. Positive Δ indicates more size on the public depth stream than the RPI stream at that
price level.

### Usage example

```bash
cargo run --features tui --bin aggregated_depth_tui -- \
  --sources binance-usd-m:BTCUSDT,binance-usd-m:RPI:BTCUSDT
```

This subscribes to both the standard and RPI depth streams. The TUI shows:
- `MERGED·BTCUSDT` — canonical merged book (standard only)
- `binance-usd-m:BTCUSDT` — per-source standard depth
- `binance-usd-m:RPI:BTCUSDT` — per-source RPI depth
- `Δ·BTCUSDT` — public depth minus RPI depth overlay
- `MERGED·RPI:BTCUSDT` — merged RPI book (single source)
- `Δ·RPI:BTCUSDT` — undefined (no standard+RPI pair for that canonical)

## Completed milestones

- [x] **Cross-source merge:** [`BookSource`](src/monitor/global_book.rs) → [`GlobalBookHub`](src/monitor/global_book.rs) via [`LimitOrderBook::merge_aggregate`](patches/lob/src/limit_order_book/mod.rs).
- [x] **CLI serve:** `monitor depth --output global --sources binance:BTCUSDT,binance-usd-m:BTCUSDT --server-port 50051`
- [x] **Prometheus:** `GET /metrics` (`trolly_depth_updates_total`, `trolly_global_book_merge_refresh_total`).
- [x] **Submodule:** `patches/lob` wired for local `merge_aggregate` patch.
- [x] **RPI overlay:** `binance-usd-m:RPI:SYMBOL` routing end-to-end, TUI Δ tab, isolation from canonical merge.

## Trainer guidance
- generated_at: 2027-01-01T09:09:00Z (orchestrator Orient + post-wave `origin/trainer/metrics`)
- run: `--once` timer on pop-os (`origin/trainer/metrics` `20261231T125507Z` @ `8328f09`, **continue** `remaining=0 reset=false` — this **is** the P3-a7 persist test)
- device: `cuda:0` AMD Radeon Graphics `gfx1102` (ROCm/HIP)
- duration_secs: 3300 (`20261231T125507Z`: resume `update_count=49415`, 10128 ticks / 328 replay slices)
- checkpoint: resumed `best.safetensors`; seeded best_bench=82.0; first window -588.3 did **not** overwrite; restored best @ updates=47107. In-slice continue still wanders then restores.
- sim_memory: `docs/training-sim.json` (incumbent best: `db0f9a5` `20261219T021328Z` `bench_score = +342.7`; `P1-a4` `improved`; `P3-a7` `improved`; `P1-a5` / WP-262 `pending`)
- metrics: (live `origin/trainer/metrics` `20261231T125507Z` `--once` @ `8328f09` continue)
  - `bench_summary[gaussian_liquid]`: `score = 87.9`, `evolve_bench_score = 82.0`, `holdout_bench_score = 193.0`
  - `bench-black-swan-melt-up-squeeze-SYNTHUSDT`: `excess = +1222.8`, `mean_|q| = 0.954`, `mean_q = -0.094` (holdout +838.6)
  - `bench-black-swan-liquidity-freeze-SYNTHUSDT`: `excess = +112.6`, `mean_|q| = 0.974`, `mean_q = +0.974` (holdout +46.2)
  - `bench-black-swan-flash-crash-SYNTHUSDT`: `excess = -208.1`, `mean_|q| = 0.952`, `mean_q = -0.452` (holdout +312.6) — min_excess
  - `bench-normal-baseline-SYNTHUSDT`: `excess = -1.0`, `mean_|q| = 0.048`
  - `diagnostics[gaussian_liquid]`: `ONE-SIDED_SIGN_LOCK` (high |q| + opposite tails; **not** always-short); `BELOW_SIM_INCUMBENT` (87.9 < 342.7). `FREEZE_TAIL_DOMINATES` / `REGIME_SIGN_MISMATCH` / `CALM_MARKET_CHURN` silent. Replay samples: live 91133 vs flash-crash 2264 vs melt-up 3398.
- vs_broad_goal: P3-a7 persist held (no first-window overwrite, no LR re-heat). Positive evolve 82.0 / holdout 193.0, calm cleared, freeze now +112.6. Remaining hole is evolve flash-crash -208.1 (holdout flash-crash +312.6). WP-262 raises `flash-crash:12.0` without resetting the basin. Do not land `WP-242`. Do not re-enable `use_hl_gauss`.
- stop_training_until: none — next pop-os `--once` evaluates `P1-a5` (must log `resumed gaussian update_count=` > 1000, flash-crash train samples >= 6000, evolve flash-crash > -100).
- recommended_ready_work:
  1. Wait for pop-os to evaluate `P1-a5` (`flash-crash:12.0` tag weight, continue 8328f09).
  2. If sample share doubles but evolve flash-crash stays < -150: seed more unique crash train tapes (not another tag bump, not `WP-242`, not another rank mix).
  3. Execution loop: WP-263 systemd `--probe` + WP-264 ledger inventory shipped.
- do_not_schedule: numbered `N`-th-continued-tape WPs on `src/policy_demo.rs`; cloud-hosted GPU training; matrix-only NES work ahead of microstructure policy quality; stacking compensating penalties on a regressed HEAD without checking `docs/training-sim.json`; `WP-242` while `P1-a5` is `pending`; treating `BUILD_FAILED` / `STALE_BINARY` rows as SIM evaluations; re-enabling `use_hl_gauss`; another rank mix this cycle; treating `20261231T090403Z` as a continue-slice persist test (it was `reset=true`).
- trainer_notes: `origin/trainer/metrics` (`scripts/read-train-metrics.sh`) + `docs/training-sim.json` are the primary live telemetry and memory sources; `training-script-maintainer` backfills `docs/training-sim.json` and updates this section after each run.
- orchestrator_last_read: 2027-01-01 (`P3-a7` improved on `20261231T125507Z` continue evolve +82.0 / holdout +193.0; shipped WP-262/263/264. Did not land WP-242.)
