# GPU training ↔ orchestration feedback (committed artifacts)

Host **systemd timers** split ticker ingestion (`trolly-tick-feeder.timer`) from GPU training (`trolly-gpu-train.timer`) on pop-os — see [`docs/training-architecture.md`](training-architecture.md) for the sequence diagram and tagged black-swan / benchmark replay slices. Cloud automations edit training tooling on `main` and schedule feature work from the ship branch. Canonical Cursor prompts: [`docs/automations/README.md`](automations/README.md). **Metrics and decisions flow through git commits**, not ad-hoc chat.

## Diagram

```mermaid
flowchart TB
  subgraph host["pop-os (GPU host)"]
    Cron["cron: run-training-from-main.sh"]
    Train["Train slice\nClickHouse trolly.ticks"]
  LocalSide["Local sidecars (not in git)\nprogress.json, *.safetensors\nlatest.fingerprint.json\nlatest.guidance.md"]
    Cron --> Train
    Train --> LocalSide
  end

  subgraph git_main["origin/main (committed)"]
    Scripts["Training entrypoints\nscripts/, crates/trolly-gym/scripts/\ndocs/trainer-local-gpu-loop.md"]
    TrainAuto["Cloud automation:\nTraining script maintainer"]
    TrainAuto -->|commit| Scripts
  end

  subgraph git_ship["origin/integrate/orchestrator-branches (committed)"]
    WP["WORKPLAN.md\n§ Trainer guidance\n§ Items / Meta"]
    CL["changelog.md\n+ trainer / orchestrator lines"]
    OrchAuto["Cloud automation:\nDaily workplan orchestrator"]
    OrchAuto -->|commit WPs, meta| WP
    OrchAuto -->|commit| CL
  end

  GH_main[(GitHub main)]
  GH_ship[(GitHub ship branch)]

  Scripts --- GH_main
  WP --- GH_ship
  CL --- GH_ship

  GH_main -->|git pull --ff-only| Cron
  Scripts -.->|read hyperparams / jobs| Train

  Train -->|summarize metrics| WP
  Train -->|append + line| CL
  GH_ship -->|push guidance only| WP

  GH_ship -->|read Trainer guidance\nrecommended_ready_work\nstop_training_until| OrchAuto
  GH_ship -->|read Trainer guidance\nmetrics, trainer_notes| TrainAuto
  WP -->|feature WPs shipped| GH_main

  LocalSide -.->|fingerprints quoted in guidance| WP
```

## Committed files (feedback contract)

| File | Branch | Writer | Reader(s) | Carries |
|------|--------|--------|-----------|---------|
| `WORKPLAN.md` → **Trainer guidance** | `integrate/orchestrator-branches` | Local GPU trainer | Orchestrator automation, Training script automation | `device`, `duration_secs`, `ticks`, fingerprint SHAs, `metrics`, `vs_broad_goal`, `stop_training_until`, `recommended_ready_work`, `do_not_schedule`, `trainer_notes` |
| `WORKPLAN.md` → **Items / Meta** | ship branch | Orchestrator automation | Orchestrator (next wave), humans | WP status, `depends_on`, scopes, `last_run`, `ship_branch` |
| `changelog.md` | ship branch | Trainer + orchestrator | Both automations (recency context) | `+` lines per slice/run, WIP trim |
| Training scripts & `docs/trainer-local-gpu-loop.md` | `main` | Training script automation | Host cron / trainer | CLI flags, `TROLLY_TRAIN_*` defaults, ingest paths, duration hooks |
| `docs/gpu-train-orchestration-flow.md` | `main` | Humans / agents | Onboarding | This diagram |
| `crates/trolly-gym/train.env` | branch the host tracks (`@{u}`) | Training script automation | `continue-training-locally.sh` | Allowlisted knobs: `TROLLY_TRAIN_JOBS`, `TROLLY_TRAIN_DURATION_SECS`, `TROLLY_CHECKPOINT_INTERVAL_SECS`, `TROLLY_TRAIN_DEVICE`, `TROLLY_TRAIN_GPU_MATCH`, `TROLLY_CLICKHOUSE_WAIT_SECS`. Host-exported values win. |
| `trainer/metrics` branch | `trainer/metrics` | `publish-train-metrics.sh` (runs on exit of every host slice) | Training script automation, orchestrator | `history.tsv` (one row per run), `latest/` and `runs/<UTC stamp>/` with `run.json` (exit code, git head, effective steering + source), `progress.json` (only if written this run), `fingerprints.json`, `metrics.log` (checkpoint loss / mean_action vs hold / nes_dist lines), `tail.log` |

**Not committed (host-only):** checkpoints, `latest.safetensors`, ClickHouse data, `.env`. Fingerprints in guidance **cite** local SHAs; orchestration does not clone weights from git.

The repository is public, so `publish-train-metrics.sh` commits only the allowlisted files above, with `$HOME`, the host user name and URL credentials scrubbed. It builds the commit with plumbing and a temporary index, so the host checkout is never modified. It is a no-op for `--probe` and for `--once` runs outside working hours, and `TROLLY_PUBLISH_METRICS=0` disables it.

## Automation read order

### Training script maintainer (cloud)

1. `git fetch`; run `scripts/read-train-metrics.sh` for what actually ran (exit code, device, effective knobs, per-checkpoint metrics). Then read **`WORKPLAN.md` Trainer guidance** on `origin/integrate/orchestrator-branches` if present.
2. If `stop_training_until` names a code gap → change scripts/config, not longer slices.
3. If metrics are flat or show ingest/reward mismatch → change trainer code or `crates/trolly-gym/train.env`. If `run.json` shows a knob tagged `(host)`, the repo value is being overridden on pop-os; say so instead of re-pushing it.
4. Commit to the branch the host tracks. On the next cron run, `continue-training-locally.sh` rebases, re-executes itself if it changed, re-reads `train.env`, and rebuilds `gpu_train_orchestrator` (release) from the synced tree.

### Daily workplan orchestrator (cloud, ship branch)

1. `git fetch`; rebase ship branch onto `origin/main`.
2. Read **Trainer guidance** (overwrite section; single source of truth).
3. Honor `do_not_schedule` and `stop_training_until`.
4. Schedule `recommended_ready_work` / ready WPs; do **not** open GPU training chores when guidance says the bottleneck is interface/code, not hours.
5. Push ship branch; append orchestrator `changelog.md` line.

### Local GPU trainer (pop-os)

1. Pull `main` (scripts).
2. Train; update local sidecars.
3. Rewrite Trainer guidance from **this slice’s metrics** (and prior sidecars if skipping train due to lock).
4. Push **only** guidance + changelog on ship branch.

## Closed loop (one cycle)

```text
main (scripts) ──pull──► train ──metrics──► ship: Trainer guidance
       ▲                                        │
       │                                        ▼
       └── training automation reads guidance ──┤
                                                  ▼
                                         orchestrator reads guidance
                                                  │
                                                  ▼
                                         WPs + code on main / ship
```

See also: [`trainer-local-gpu-loop.md`](trainer-local-gpu-loop.md).