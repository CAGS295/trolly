# Split Training Architecture: Ticker Feeder + ClickHouse Tagged-Slice Replay

Host training on pop-os is split into two independent systemd user timers backed by ClickHouse:

1. **Job 1 — Ticker Feeder (`trolly-tick-feeder.timer`)**: runs 24/7 (default every 15m) with **no libtorch/GPU dependency**. Ingests live Binance (or synthetic) ticks into `trolly.ticks`, auto-tags shock/spread-blowout windows as `black-swan`, and maintains tagged replay slices in `trolly.replay_slices`.
2. **Job 2 — GPU Trainer (`trolly-gpu-train.timer`)**: runs during weekday working hours (`Mon..Fri 09:00–17:00`). Loads tagged slices + recent ticks from ClickHouse into `TickSliceReplayBuffer`, oversamples `black-swan` / `live` slices during WoLF-PPO updates, evaluates held-out `benchmark` slices deterministically, and publishes metrics to `trainer/metrics`.

## Sequence Diagram

```mermaid
sequenceDiagram
  autonumber
  participant TF as systemd<br/>trolly-tick-feeder.timer<br/>(every 15m, 24/7)
  participant FS as feed-ticks-locally.sh<br/>+ tick_feeder (no torch)
  participant BN as Binance REST /<br/>Black-Swan Sim
  participant CH as ClickHouse<br/>trolly.ticks +<br/>trolly.replay_slices
  participant TT as systemd<br/>trolly-gpu-train.timer<br/>(Mon-Fri 09:00)
  participant TS as continue-training-locally.sh<br/>+ gpu_train_orchestrator
  participant RB as TickSliceReplayBuffer<br/>(weighted tags + held-out bench)
  participant GPU as WoLF-PPO (RX GPU)<br/>GaussianMicrostructure
  participant TM as git trainer/metrics

  loop Every 15m (Job 1: Feeder)
    TF->>FS: ExecStart feed
    FS->>CH: ensure ClickHouse up + schema
    FS->>BN: poll depth ticks (or sim/black-swan)
    BN-->>FS: TickRow batch
    FS->>CH: INSERT INTO trolly.ticks
    opt Anomaly detected or --tags passed
      FS->>CH: INSERT INTO trolly.replay_slices (tags=['black-swan',...], weight=3.0)
    end
  end

  loop Weekday window (Job 2: GPU Trainer)
    TT->>TS: ExecStart --once (TROLLY_TRAIN_DATA_MODE=replay)
    TS->>CH: ensure ClickHouse reachable (bail if down)
    TS->>CH: SELECT tagged slices (trolly.replay_slices FINAL) + ticks
    TS->>CH: SELECT recent ticks (excluding benchmark sessions)
    CH-->>RB: TaggedTickSlice pool (train vs held-out benchmark)
    loop Time budget
      RB->>GPU: sample_train_window (oversample black-swan/live by weight)
      GPU->>GPU: MicrostructureSim::with_tape (spread-aware ladder) + WoLF-PPO
    end
    GPU->>RB: evaluate_benchmarks() (mean-action vs Hold + max_drawdown)
    TS->>TM: publish-train-metrics.sh (metrics.log, progress.json, fingerprints)
  end
```

## Tagged Slices (`trolly.replay_slices`)

Slices reference `trolly.ticks` by `session_id`, by `[start_ts_ms, end_ts_ms]` + `symbol`, or both, using `ReplacingMergeTree(created_at_ms)` keyed by `slice_id`. Historical ticks never need to be rewritten to tag an event after the fact.

- **Training weighting**: `TickSliceReplayBuffer` samples training slices with effective weight `slice.weight * max_matching_tag_multiplier` (configured via `TROLLY_REPLAY_TAG_WEIGHTS`, default `black-swan:3.0,live:1.5`).
- **Held-out benchmarks**: slices with `is_benchmark = 1` or a tag in `TROLLY_BENCHMARK_TAGS` (default `benchmark`) are excluded from training updates (and their `session_id`s are excluded from `recent` tick loading to prevent data leakage) unless `TROLLY_TRAIN_ON_BENCHMARKS=1`.
- **Spread-aware, pair-magnitude-agnostic bps simulation**: `DepthLadderSpec`, `ladder_features_from_depth`, `MicrostructureSim`, and `Env` rewards are all normalized into **basis points of `mid` (`1 bps = 1e-4`)** — `delta_bps = (half_spread / mid) * 10_000` and `r_bps = q_new * ((mid - old_mid) / old_mid) * 10_000 - walk_cost_bps(old_q, new_q)`. Pairs spanning $0.0001 to $100,000+ (e.g. `BTCUSDT`, `ETHUSDT`, `SOLUSDT`, `SYNTHUSDT`) share identical observation and reward scales in one replay buffer, and black-swan spread blowouts are directly visible in `ladder_observation()` and penalized in `walk_cost()`.

## Tagging Black-Swan and Benchmark Slices

```bash
# 1. Check ClickHouse tick count and existing tagged slices
cargo run -p trolly-gym --bin tick_feeder -- probe

# 2. Seed baseline synthetic black-swan training + held-out benchmark slices (idempotent)
cargo run -p trolly-gym --bin tick_feeder -- seed-black-swan --symbol SYNTHUSDT

# 3. Tag a real historical black-swan window in trolly.ticks (for training oversampling)
cargo run -p trolly-gym --bin tick_feeder -- tag \
  --slice-id btc-flash-crash-2026-12-12 \
  --symbol BTCUSDT \
  --start-ts-ms 1765500000000 \
  --end-ts-ms 1765503600000 \
  --tags black-swan,live,flash-crash \
  --weight 4.0 \
  --notes "sudden -12% liquidation cascade"

# 4. Tag a held-out benchmark slice (evaluated after each GPU training slice)
cargo run -p trolly-gym --bin tick_feeder -- tag \
  --slice-id bench-btc-liquidation-2026-12-12 \
  --symbol BTCUSDT \
  --start-ts-ms 1765503600000 \
  --end-ts-ms 1765507200000 \
  --tags black-swan,benchmark,live \
  --benchmark \
  --notes "held-out liquidation benchmark"

# 5. List all tagged slices (or filter by tag / benchmark)
cargo run -p trolly-gym --bin tick_feeder -- slices
cargo run -p trolly-gym --bin tick_feeder -- slices --tags black-swan
cargo run -p trolly-gym --bin tick_feeder -- slices --benchmark-only
```

## Installing Both Systemd User Timers on pop-os

```bash
# Install/update both timers and run an end-to-end feeder + 30s GPU trainer sanity check:
crates/trolly-gym/scripts/install-systemd-timers.sh --sanity-check
```

Or manually:

```bash
mkdir -p ~/.config/systemd/user
cp crates/trolly-gym/systemd/trolly-tick-feeder.* ~/.config/systemd/user/
cp crates/trolly-gym/systemd/trolly-gpu-train.* ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now trolly-tick-feeder.timer
systemctl --user enable --now trolly-gpu-train.timer
systemctl --user list-timers 'trolly-*'
```

## Key Steering Knobs (`crates/trolly-gym/train.env`)

| Variable | Job | Purpose |
| --- | --- | --- |
| `TROLLY_FEED_SOURCE` | Feeder | `binance-spot-ws` (multiplexed WS via `MonitorMultiplexor`), `binance-spot`, `binance-usdm`, `sim`, or `black-swan` |
| `TROLLY_FEED_SYMBOLS` | Feeder | Comma-separated symbols (default 16-pair market basket in `train.env`: stables, blue-chip L1s, zero-fee USDC/FDUSD, `ETHBTC`, memes, infra, DeFi, `PAXGUSDT`) |
| `TROLLY_FEED_DURATION_SECS` | Feeder | Stream/poll window per timer run (default `60`) |
| `TROLLY_FEED_INTERVAL_MS` | Feeder | Per-symbol write throttle / poll cadence in ms (default `1000`) |
| `TROLLY_FEED_AUTO_TAG_BLACK_SWAN` | Feeder | Auto-register `black-swan` slice on shock/spread blowout (`1`) |
| `TROLLY_BLACK_SWAN_RETURN_BPS` | Feeder | Mid range threshold in bps for auto-tagging (default `300`) |
| `TROLLY_BLACK_SWAN_SPREAD_BPS` | Feeder | Spread threshold in bps for auto-tagging (default `50`) |
| `TROLLY_FEED_SEED_BLACK_SWAN` | Feeder | Idempotently seed baseline black-swan + benchmark slices (`1`) |
| `TROLLY_TRAIN_DATA_MODE` | Trainer | `replay` (default; read-only ClickHouse buffer) or `legacy-sim` |
| `TROLLY_REPLAY_SYMBOL` | Trainer | Optional symbol filter for replay slices (empty = load per-symbol across all pairs) |
| `TROLLY_REPLAY_TAGS` | Trainer | Optional required tags filter for training slices |
| `TROLLY_REPLAY_TAG_WEIGHTS` | Trainer | Tag multipliers, e.g. `black-swan:3.0,live:1.5` |
| `TROLLY_REPLAY_RECENT_TICKS` | Trainer | Total recent tick budget split per symbol across all stored pairs (default `8192`, min `256`/symbol) |
| `TROLLY_REPLAY_BALANCE_BY_SYMBOL` | Trainer | Normalize per-slice sampling weight by symbol slice count (`1` default) so every pair gets balanced updates |
| `TROLLY_BENCHMARK_TAGS` | Trainer | Tags treated as held-out benchmarks (default `benchmark`) |
| `TROLLY_TRAIN_ON_BENCHMARKS` | Trainer | `0` keeps benchmarks held-out (default); `1` includes in training |
| `TROLLY_ALLOW_SEED_IF_EMPTY` | Trainer | Seed baseline slices if ClickHouse has 0 trainable ticks (`1` in `train.env`) |
