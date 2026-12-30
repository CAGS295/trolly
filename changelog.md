# Changelog

Project journal for shipped work. Active backlog lives in [`WORKPLAN.md`](WORKPLAN.md).

## WIP

- Live demo place + user-stream reconcile of a Gaussian-quantized policy on Binance demo (keys / `RUN_BINANCE_DEMO_ORDERS=1`). Offline load-and-dispatch through gym-free CfC, WS `order.place`/`order.cancel`, `InventoryDeltaSizer`, `RiskGuard`, `PaperLedger`, and streaming `paper_trader` (WP-256, local L1 match by default). Next: WP-257 systemd user service + paper-trading runbook.
- Policy quality: `P3-a6` (`20261230T085544Z` @ `e15c1a0`) fresh scalar critic still `ONE-SIDED_SIGN_LOCK` (evolve -637.2 / holdout -843.6; BEST -637.2 @ 2352). WP-241 rank-prioritized replay (`P1-a4`) trained locally on 2026-12-30 (`20261230T100035Z` fresh evolve -292.1; later continue peaked -214.6 then the per-slice best overwrite published -700.7). SIM `P1-a4` is still `pending` until maintainer backfill. Do not land WP-242 until `P1-a4` backfills.
- Harness: persist Gaussian `update_count` / best evolve score in `trainer_state.json`, seed the resumed best tracker from the loaded checkpoint eval, and refuse a worse first-window overwrite of `best.safetensors`.
- Keep local GPU training checkpoint metrics improving via ClickHouse `trolly.ticks`, trajectory FIFO replay, daily `--once`/`--continue` slices, and checkpoint fingerprints.
- Add more exchange providers beyond Binance spot + USDM (stub scaffold landed; full venues remain).

## change log
+ `trolly-gym`: persist Gaussian `update_count` and evolve best score in host-local `trainer_state.json`; seed resumed `best.safetensors` from the loaded-checkpoint evolve eval and refuse a worse first checkpoint window. Overnight 2026-12-30 slices restarted `update_count=0` (full LR re-heat) and wrote `[BEST]` on the first window even when it scored worse than the resumed peak (`-214.6` → first window `-1136.7` → published `-700.7`).
+ `trolly-gym` / paper: rank-prioritized ClickHouse slice replay after `P3-a6` (`20261230T085544Z` @ `e15c1a0`) stayed always-short (evolve -637.2); mix rank(TD-error) with tag/uniform floor `d=0.25` (WP-241 / SIM `P1-a4` pending). Streaming `paper_trader` daemon: gym-free CfC → `InventoryDeltaSizer` → `RiskGuard` → local L1 match or gated Binance demo WS (WP-256). Do not land WP-242 until pop-os evaluates `P1-a4`.
+ `trolly-gym`: replace the sticky Gaussian reset toggle with `TROLLY_RESET_GAUSSIAN_SLICES` plus a host-local decreasing `reset_remaining.json` counter; resume training from `best.safetensors` so overnight hourly slices cannot wipe a fresh-init basin.
+ `trolly-gym` / strategy / paper: Selector revert of liquid HL-Gauss critic after `P3-a5` (`20261229T085605Z` @ `9d9f713`) locked always-short (evolve -632.2); `use_hl_gauss=false`, one-shot `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1`, SIM `P3-a6` pending (WP-258). Gym-free `RiskGuard` inventory/drawdown/stale-feed/rate-limit/in-flight kill switches (WP-254). `PaperLedger` JSONL PnL/fill/mtm + `scripts/read-paper-metrics.sh` (WP-255). Do not land WP-241 until pop-os evaluates `P3-a6`.
+ `trolly-gym`: fix HL-Gauss `--features torch` compile (`&spec` at `gaussian.rs:782`) so WP-240 can actually train; re-arm one-shot `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1` because 2026-12-28 10:00Z–12:00Z slices ran a stale scalar-critic binary. Fail the timer slice on a failed release build (no stale fallback), flag `BUILD_FAILED`/`STALE_BINARY` in `read-train-metrics.sh`, and CI-typecheck `--features torch` with CPU PyTorch.
+ `trolly-gym` / exec / strategy: HL-Gauss categorical critic on `gaussian_liquid` (`cfc_value` 51-bin, CE vs HL-Gauss targets, `symexp(E[z])` GAE; SIM `P3-a5`) after `P3-a4` (`20261228T085532Z`) falsified collapse-absence at constant lr_min; restore `TROLLY_LR_DECAY_UPDATES=9000` and one-shot `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1` (WP-240). Binance spot/USDM WebSocket API `order.place`/`order.cancel` with JSON-RPC id correlation (WP-252). Gym-free `InventoryDeltaSizer` maps `a_t` to lot-rounded order deltas (WP-253). Do not land WP-241 until pop-os evaluates `P3-a5`.
+ `trolly-gym` / `execute policy-demo`: gym-free Temporal CfC / Gaussian MLP inference from `best.safetensors` (no libtorch/ort) and weekday default prefers `gaussian_liquid` (WP-249); `holdout_covers_synth_regimes` plus partition regression that WP-248 frozen synth-shock holdouts stay holdout when live benches exist (WP-250); `read-train-metrics.sh` flags `HOLDOUT_MISSING_SYNTH_SHOCKS` and `COSINE_INCOMPLETE`/`COSINE_COMPLETE` on `POST_PEAK_COLLAPSE` (WP-251). trainer/metrics still `20261224T053005Z` P3-a2; do not land WP-240 until pop-os evaluates `P3-a3`.
+ `trolly-gym`: shorten delayed-cosine LR horizon 20k→9k (`TROLLY_LR_DECAY_UPDATES=9000`, SIM `P3-a3` / WP-246) after `20261224T053005Z` `P3-a2` kept `POST_PEAK_COLLAPSE` (peak 15.0@7664 → -706.2@8465, kl≤0.0024 never tripped target_kl); demo/inference prefers `best.safetensors` over collapsed `latest` (WP-247); seed disjoint SYNTHUSDT `benchmark-holdout` shock/normal tapes (seeds 8001–8004, WP-248). Do not land WP-240 until pop-os evaluates `P3-a3`.
+ `trolly-gym`: disjoint `benchmark-evolve` vs frozen `benchmark-holdout` evaluation split persisted to `progress.json` / `history.tsv` / `read-train-metrics.sh` (WP-238); Simple Policy Optimization (SPO, arXiv:2401.16025v9) quadratic trust-region surrogate + per-epoch `approx_kl` early-stopping (`target_kl=0.015`) on `gaussian_liquid` (WP-239, SIM `P3-a2`); backfilled `P4-a2` (`20261223T160043Z`, `bench_score=-3.0` 6-slice / `+41.6` 4-slice, `POST_PEAK_COLLAPSE` after upd 3,870) and cleared `TROLLY_RESET_GAUSSIAN_CHECKPOINT=0`.
+ `trolly-gym` / `execute policy-demo`: held-out live Binance calm/volatile benches + serialized `mean_q`/`turnover`/`bench_score` (WP-235); gym-free `SignedTargetDeadband` + CfC `reset_state` turnover guard (`DEFAULT_TURNOVER_MIN_DELTA=0.15`) in strategy/demo (WP-236). trainer/metrics still `20261222T172645Z` P4-a1 `bench_score=-260.9` `SHOCK_PARALYSIS`; P4-a2 pending pop-os.
+ `trolly-gym` / SIM: add persistent Self-Improvement Memory (`docs/training-sim.json`, arXiv:2611.18856) with keep-or-revert Selector discipline wired into both automation prompts + `scripts/read-train-metrics.sh` (`SHOCK_PARALYSIS` / `BELOW_SIM_INCUMBENT` flags), author `WP-238` (disjoint evolve/holdout benchmark split), and land `P4-a2` CfC shock-sizing recovery (`risk_aversion=0.25`, `hold_cost=0.75`, `mu_smooth=0.0`, `delayed_cosine_lr_scale`; verified in 180s RX 7600 live replay harness: `bench_score=-119.5`, `melt-up=+212.8`, `normal=-1.7 bps`).
+ `trolly-gym`: escape one-sided inventory basin — linear `|q|` hold cost (2 bps/tick at `|q|=1`), default `risk_aversion=1.0`, `TROLLY_RESET_GAUSSIAN_CHECKPOINT=1` skips locked `latest.safetensors`, signed `mean_q` on eval logs (WP-237). trainer/metrics 20261221T212849Z `--continue` @ `28884bc` `bench_score=-665.4` `ONE-SIDED_SIGN_LOCK` (melt-up −947 vs flash-crash +503); next pop-os `--once` should start fresh.
+ `execute policy-demo`: collapse hardcoded extra1..extra30 hop chain onto `TapeHop` + one continue/drain/place/reconcile/wait loop; named CLI flags stay aliases; `src/policy_demo.rs` 8248 → 4529 lines (WP-234).
+ `execute policy-demo`: `--thirtieth-continued-depth-json` steps the same Env after twenty-ninth-continued-tape live/mock fills so the next act() sees thirtieth-hop `q`; thirtieth-continued Buy/Sell drain and place through guarded adapters (WP-230–WP-232). Trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent >3 weekdays). trainer/metrics 20261219T064907Z `mean_action_vs_hold` −11.748/0.000 (plateau-allweather-24h; no newer Monday `--once` row; 20261218T160028Z −12.274/0.000).
+ `execute policy-demo`: `--twenty-ninth-continued-user-data-json` matches thirtieth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-ninth-continued-tape REST place (WP-227–WP-229). Trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent >3 weekdays). trainer/metrics 20261217T034736Z `mean_action_vs_hold` −12.085/0.000 (plateau-24h exit=1; 20261216T160057Z −0.094/0.000).
+ `execute policy-demo`: `--twenty-ninth-continued-depth-json` steps the same Env after twenty-eighth-continued-tape live/mock fills so the next act() sees twenty-ninth-hop `q`; twenty-ninth-continued Buy/Sell drain and place through guarded adapters (WP-224–WP-226). Trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent >3 weekdays). trainer/metrics 20261217T034736Z `mean_action_vs_hold` −12.085/0.000 (plateau-24h exit=1; 20261216T160057Z −0.094/0.000).
+ `execute policy-demo`: `--twenty-eighth-continued-user-data-json` matches twenty-ninth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-eighth-continued-tape REST place (WP-221–WP-223). Trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done; silent >3 weekdays). trainer/metrics 20261215T160026Z `mean_action_vs_hold` 316.870/0.000 (gaussian_liquid excess; gaussian_mlp −329.370 on replay).
+ `execute policy-demo`: `--twenty-eighth-continued-depth-json` steps the same Env after twenty-seventh-continued-tape live/mock fills so the next act() sees twenty-eighth-hop `q`; twenty-eighth-continued Buy/Sell drain and place through guarded adapters (WP-218–WP-220). Trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done). trainer/metrics 20261212T212414Z `mean_action_vs_hold` 316.870/0.000 (gaussian_liquid excess; gaussian_mlp still negative on sim benches).
+ `execute policy-demo`: `--twenty-seventh-continued-user-data-json` matches twenty-eighth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-seventh-continued-tape REST place (WP-215–WP-217). Trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (already done). trainer/metrics 20261212T212414Z `mean_action_vs_hold` 316.870/0.000 (gaussian_liquid excess; gaussian_mlp still negative on sim benches).
+ `execute policy-demo`: `--twenty-seventh-continued-depth-json` steps the same Env after twenty-sixth-continued-tape live/mock fills so the next act() sees twenty-seventh-hop `q`; twenty-seventh-continued Buy/Sell drain and place through guarded adapters (WP-212–WP-214). Trainer guidance generated_at 2026-12-11T09:00:58Z recommended WP-212 (`trainer/metrics` still absent; no new weight fingerprint).
+ Trainer guidance (2026-12-11T09:00:58Z): cloud GPU cron stopped on host gate (no `/dev/kfd`/Docker/checkpoints); no new weight fingerprint — orchestrator should run WP-212 and unblock pop-os `trainer/metrics` publish (`mean_action_vs_hold` still unknown).
+ `execute policy-demo`: `--twenty-sixth-continued-user-data-json` matches twenty-seventh-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-sixth-continued-tape REST place (WP-209–WP-211). Trainer guidance generated_at 2026-12-10T09:01:14Z recommended WP-209 (`trainer/metrics` still absent; no new weight fingerprint).
+ Trainer guidance (2026-12-10): cloud GPU cron aborted on host gate (no `/dev/kfd`/Docker/checkpoints); PR #30 merged but `trainer/metrics` not on origin yet — orchestrator should run WP-209 and unblock pop-os metrics publish (no new weight fingerprint this run).
+ `execute policy-demo`: `--twenty-sixth-continued-depth-json` steps the same Env after twenty-fifth-continued-tape live/mock fills so the next act() sees twenty-sixth-hop `q`; twenty-sixth-continued Buy/Sell drain and place through guarded adapters (WP-206–WP-208). Trainer guidance generated_at 2026-12-09T09:04:22Z recommended WP-206.
+ Trainer guidance (2026-12-09): cloud GPU cron aborted on host gate (no `/dev/kfd`/Docker/checkpoints); ship-branch `## Trainer guidance` points orchestrator at PR #30 metrics, pop-os slices, WP-206, WP-025 (no new weight fingerprint this run).
+ Trainer steering + metrics readback: `continue-training-locally.sh` re-execs after its rebase, fills unset knobs from committed `crates/trolly-gym/train.env` (microstructure only, 3600s slice instead of the 120s default that capped every weekday `--once`), rebuilds the release binary from the synced tree, and on exit `publish-train-metrics.sh` pushes a scrubbed bundle (`history.tsv`, `run.json`, `progress.json`, fingerprints, metric log lines) to the `trainer/metrics` branch; `scripts/read-train-metrics.sh` reads it.
+ `execute policy-demo`: `--twenty-fifth-continued-user-data-json` matches twenty-sixth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-fifth-continued-tape REST place (WP-203–WP-205). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-fifth-continued-depth-json` steps the same Env after twenty-fourth-continued-tape live/mock fills so the next act() sees twenty-fifth-hop `q`; twenty-fifth-continued Buy/Sell drain and place through guarded adapters (WP-200–WP-202). Trainer guidance missing (silent).
+ `continue-training-locally.sh`: wait up to `TROLLY_CLICKHOUSE_WAIT_SECS` (default 180) for ClickHouse `/ping`; compose healthcheck + `docker compose --wait`; emit `docker ps`/`logs` on failure (trolly-gpu-train timer fix).
+ `execute policy-demo`: `--twenty-fourth-continued-user-data-json` matches twenty-fifth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-fourth-continued-tape REST place (WP-197–WP-199). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-fourth-continued-depth-json` steps the same Env after twenty-third-continued-tape live/mock fills so the next act() sees twenty-fourth-hop `q`; twenty-fourth-continued Buy/Sell drain and place through guarded adapters (WP-194–WP-196). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-third-continued-user-data-json` matches twenty-fourth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-third-continued-tape REST place (WP-191–WP-193). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-third-continued-depth-json` steps the same Env after twenty-second-continued-tape live/mock fills so the next act() sees twenty-third-hop `q`; twenty-third-continued Buy/Sell drain and place through guarded adapters (WP-188–WP-190). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-second-continued-user-data-json` matches twenty-third-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-second-continued-tape REST place (WP-185–WP-187). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-second-continued-depth-json` steps the same Env after twenty-first-continued-tape live/mock fills so the next act() sees twenty-second-hop `q`; twenty-second-continued Buy/Sell drain and place through guarded adapters (WP-182–WP-184). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-first-continued-user-data-json` matches twenty-second-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twenty-first-continued-tape REST place (WP-179–WP-181). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twenty-first-continued-depth-json` steps the same Env after twentieth-continued-tape live/mock fills so the next act() sees twenty-first-hop `q`; twenty-first-continued Buy/Sell drain and place through guarded adapters (WP-176–WP-178). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twentieth-continued-user-data-json` matches twenty-first-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twentieth-continued-tape REST place (WP-173–WP-175). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twentieth-continued-depth-json` steps the same Env after nineteenth-continued-tape live/mock fills so the next act() sees twentieth-hop `q`; twentieth-continued Buy/Sell drain and place through guarded adapters (WP-170–WP-172). Trainer guidance missing (silent).
+ `execute policy-demo`: `--nineteenth-continued-user-data-json` matches twentieth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after nineteenth-continued-tape REST place (WP-167–WP-169). Trainer guidance missing (silent).
+ `execute policy-demo`: `--nineteenth-continued-depth-json` steps the same Env after eighteenth-continued-tape live/mock fills so the next act() sees nineteenth-hop `q`; nineteenth-continued Buy/Sell drain and place through guarded adapters (WP-164–WP-166). Trainer guidance missing (silent).
+ `execute policy-demo`: `--eighteenth-continued-user-data-json` matches nineteenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after eighteenth-continued-tape REST place (WP-161–WP-163). Trainer guidance missing (silent).
+ `execute policy-demo`: `--eighteenth-continued-depth-json` steps the same Env after seventeenth-continued-tape live/mock fills so the next act() sees eighteenth-hop `q`; eighteenth-continued Buy/Sell drain and place through guarded adapters (WP-158–WP-160). Trainer guidance missing (silent).
+ `execute policy-demo`: `--seventeenth-continued-user-data-json` matches eighteenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after seventeenth-continued-tape REST place (WP-155–WP-157). Trainer guidance missing (silent).
+ `execute policy-demo`: `--seventeenth-continued-depth-json` steps the same Env after sixteenth-continued-tape live/mock fills so the next act() sees seventeenth-hop `q`; seventeenth-continued Buy/Sell drain and place through guarded adapters (WP-152–WP-154). Trainer guidance missing (silent).
+ `execute policy-demo`: `--sixteenth-continued-user-data-json` matches seventeenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after sixteenth-continued-tape REST place (WP-149–WP-151). Trainer guidance missing (silent).
+ `execute policy-demo`: `--sixteenth-continued-depth-json` steps the same Env after fifteenth-continued-tape live/mock fills so the next act() sees sixteenth-hop `q`; sixteenth-continued Buy/Sell drain and place through guarded adapters (WP-146–WP-148). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fifteenth-continued-user-data-json` matches sixteenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after fifteenth-continued-tape REST place (WP-143–WP-145). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fifteenth-continued-depth-json` steps the same Env after fourteenth-continued-tape live/mock fills so the next act() sees fifteenth-hop `q`; fifteenth-continued Buy/Sell drain and place through guarded adapters (WP-140–WP-142). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fourteenth-continued-user-data-json` matches fifteenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after fourteenth-continued-tape REST place (WP-137–WP-139). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fourteenth-continued-depth-json` steps the same Env after thirteenth-continued-tape live/mock fills so the next act() sees fourteenth-hop `q`; fourteenth-continued Buy/Sell drain and place through guarded adapters (WP-134–WP-136). Trainer guidance missing (silent).
+ `execute policy-demo`: `--thirteenth-continued-user-data-json` matches fourteenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after thirteenth-continued-tape REST place (WP-131–WP-133). Trainer guidance missing (silent).
+ `execute policy-demo`: `--thirteenth-continued-depth-json` steps the same Env after twelfth-continued-tape live/mock fills so the next act() sees thirteenth-hop `q`; thirteenth-continued Buy/Sell drain and place through guarded adapters (WP-128–WP-130). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twelfth-continued-user-data-json` matches thirteenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after twelfth-continued-tape REST place (WP-125–WP-127). Trainer guidance missing (silent).
+ `execute policy-demo`: `--twelfth-continued-depth-json` steps the same Env after eleventh-continued-tape live/mock fills so the next act() sees twelfth-hop `q`; twelfth-continued Buy/Sell drain and place through guarded adapters (WP-122–WP-124). Trainer guidance missing (silent).
+ `execute policy-demo`: `--eleventh-continued-user-data-json` matches twelfth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after eleventh-continued-tape REST place (WP-119–WP-121). Trainer guidance missing (silent).
+ `execute policy-demo`: `--eleventh-continued-depth-json` steps the same Env after tenth-continued-tape live/mock fills so the next act() sees eleventh-hop `q`; eleventh-continued Buy/Sell drain and place through guarded adapters (WP-116–WP-118). Trainer guidance missing (silent).
+ `execute policy-demo`: `--tenth-continued-user-data-json` matches eleventh-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after tenth-continued-tape REST place (WP-113–WP-115). Trainer guidance missing (silent).
+ `execute policy-demo`: `--tenth-continued-depth-json` steps the same Env after ninth-continued-tape live/mock fills so the next act() sees tenth-hop `q`; tenth-continued Buy/Sell drain and place through guarded adapters (WP-110–WP-112). Trainer guidance missing (silent).
+ `execute policy-demo`: `--ninth-continued-user-data-json` matches tenth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after ninth-continued-tape REST place (WP-107–WP-109). Trainer guidance missing (silent).
+ `execute policy-demo`: `--ninth-continued-depth-json` steps the same Env after eighth-continued-tape live/mock fills so the next act() sees ninth-hop `q`; ninth-continued Buy/Sell drain and place through guarded adapters (WP-104–WP-106). Trainer guidance missing (silent).
+ `execute policy-demo`: `--eighth-continued-user-data-json` matches ninth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after eighth-continued-tape REST place (WP-101–WP-103). Trainer guidance missing (silent).
+ `execute policy-demo`: `--eighth-continued-depth-json` steps the same Env after seventh-continued-tape live/mock fills so the next act() sees eighth-hop `q`; eighth-continued Buy/Sell drain and place through guarded adapters (WP-098–WP-100). Trainer guidance missing (silent).
+ `execute policy-demo`: `--seventh-continued-user-data-json` matches eighth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after seventh-continued-tape REST place (WP-095–WP-097). Trainer guidance missing (silent).
+ `execute policy-demo`: `--seventh-continued-depth-json` steps the same Env after sixth-continued-tape live/mock fills so the next act() sees seventh-hop `q`; seventh-continued Buy/Sell drain and place through guarded adapters (WP-092–WP-094). Trainer guidance missing (silent).
+ `execute policy-demo`: `--sixth-continued-user-data-json` matches seventh-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after sixth-continued-tape REST place (WP-089–WP-091). Trainer guidance missing (silent).
+ `execute policy-demo`: `--sixth-continued-depth-json` steps the same Env after fifth-continued-tape live/mock fills so the next act() sees sixth-hop `q`; sixth-continued Buy/Sell drain and place through guarded adapters (WP-086–WP-088). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fifth-continued-user-data-json` matches sixth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after fifth-continued-tape REST place (WP-083–WP-085). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fifth-continued-depth-json` steps the same Env after fourth-continued-tape live/mock fills so the next act() sees fifth-hop `q`; fifth-continued Buy/Sell drain and place through guarded adapters (WP-080–WP-082). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fourth-continued-user-data-json` matches fifth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after fourth-continued-tape REST place (WP-077–WP-079). Trainer guidance missing (silent).
+ `execute policy-demo`: `--fourth-continued-depth-json` steps the same Env after third-continued-tape live/mock fills so the next act() sees fourth-hop `q`; fourth-continued Buy/Sell drain and place through guarded adapters (WP-074–WP-076). Trainer guidance missing (silent).
+ `execute policy-demo`: `--third-continued-user-data-json` matches fourth-hop receipts / assigned ids; mock `--wait-for-user-data` and live spot/USDM sockets wait again after third-continued-tape REST place (WP-071–WP-073). Trainer guidance missing (silent).
+ `execute policy-demo`: `--third-continued-depth-json` steps the same Env after second-continued-tape live/mock fills so the next act() sees third-hop `q`; third-continued Buy/Sell drain and place through guarded adapters (WP-068–WP-070). Trainer guidance missing (silent).
+ `execute policy-demo`: live spot/USDM user-data sockets wait again after second-continued-tape REST place (WP-067). Trainer guidance missing (silent).
+ `execute policy-demo`: mock `--wait-for-user-data` matches second-continued-tape receipts (WP-066). Trainer guidance missing (silent).
+ `execute policy-demo`: `--second-continued-user-data-json` matches third-hop receipts / assigned ids (WP-065). Trainer guidance missing (silent).
+ `execute policy-demo`: second-continued-tape Buy/Sell place through guarded adapters (WP-064). Trainer guidance missing (silent).
+ `execute policy-demo`: second-continued-tape Buy/Sell drain onto `PolicyDemoReport.orders` with the next `newClientOrderId` (WP-063). Trainer guidance missing (silent).
+ `execute policy-demo`: `--second-continued-depth-json` steps the same Env after continued-tape live/mock fills so the next act() sees second-hop `q` (WP-062). Trainer guidance missing (silent).
+ `execute policy-demo`: live spot/USDM user-data sockets wait again after continued-tape REST place (WP-061). Trainer guidance missing (silent).
+ `execute policy-demo`: continued-tape Buy/Sell place through guarded adapters; `--continued-user-data-json` and a second mock `--wait-for-user-data` match those receipts (WP-058–WP-060). Trainer guidance missing (silent).
+ `execute policy-demo`: mock `--wait-for-user-data` extra-symbol fills land on the harness Env before `--continued-depth-json` steps (WP-057). Trainer guidance missing (silent).
+ `execute policy-demo`: continued-tape Buy/Sell drain onto `PolicyDemoReport.orders` with the next `newClientOrderId` (WP-056). Trainer guidance missing (silent).
+ `execute policy-demo`: `--continued-depth-json` steps the same Env after extra-symbol fill write-back so the next act() sees fill-backed `q` (WP-055). Trainer guidance missing (silent).
+ `execute policy-demo`: dry-run captured user-data matches assigned `newClientOrderId`s so extra-symbol fills write inventory without placement receipts (WP-054). Trainer guidance missing (silent).
+ `execute policy-demo`: `--reconcile-user-data-json` runs before the harness Env drops and writes extra-symbol FILLED rows into that Env (WP-053). Trainer guidance missing (silent).
+ `trolly-gym`: extra-symbol fill `q` appears on the next joined ladder observation; primary-only / `join_ladder_symbols=false` stay on primary inventory (WP-052). Trainer guidance missing (silent).
+ `trolly-gym` / policy-demo: extra-symbol FILLED rows write `Env::position_for` for that pair; primary inventory stays the policy-step path (WP-051). Trainer guidance missing (silent).
+ `trolly-gym`: extra-pair Buy/Sell scores that book's mid/spread; `Env::position()` stays primary (WP-050). Trainer guidance missing (silent).
+ `execute policy-demo`: user-data hubs register dispatched `OrderRequest` symbols so extra-pair fills reconcile offline (WP-049). Trainer guidance missing (silent).
+ `trolly-gym` / policy-demo: `PolicyProvider::decide` / `--dispatch-symbol` can `Action::dispatch` a tracked extra pair; qty stays `--qty`, side stays Buy/Sell/Hold, default remains primary (WP-048). Trainer guidance missing (silent).
+ `execute policy-demo`: `public_depth_snapshot_json` accepts a JSON array of REST-style snapshots (one local book per symbol) so two-symbol subscribe rebuilds stay offline-testable (WP-047). Trainer guidance missing (silent).
+ `trolly-gym` / policy-demo: Gaussian sources keep the primary-symbol `V×5` ladder when extra books are listed so weekday `mu.onnx` / `gaussian_mlp` dim still matches (WP-046). Trainer guidance missing (silent).
+ `trolly-gym` / policy-demo: Env joins per-symbol 7-D or `V×5` frames (`--symbol BTCUSDT,ETHUSDT`); Buy/Sell still dispatch the primary pair; synthetic tape stays single-symbol (WP-045). Trainer guidance missing (silent).
+ `execute policy-demo`: subscribed public depth seeds a local book from a demo REST-style snapshot and applies WS diffs (qty `0` removes; stale `u` skipped) so Env sees reconstructed top-of-book (WP-044). Trainer guidance missing (silent).
+ `execute policy-demo`: `--subscribe-public-depth` plus required `--public-depth-timeout-secs` collects demo public depth through the WP-042 hook; report prints `depth=subscribed`; `--depth-json` still wins (WP-043). Trainer guidance missing (silent).
+ `execute policy-demo`: injectable public-depth source (`run_policy_demo_with_public_depth`); report prints `depth=synthetic|captured-json|injected`; `--depth-json` still wins (WP-042). Trainer guidance missing (silent).
+ `execute policy-demo`: `--depth-json` feeds captured StreamEvent / Binance depth / REST snapshot frames into Env; unset keeps the synthetic tape (WP-041). Trainer guidance missing (silent).
+ `execute policy-demo`: auto-load `mu.onnx` from `GAUSSIAN_CHECKPOINT_DIR` or weekday `microstructure/gaussian_mlp` when `ONNX_GAUSSIAN_MODEL_PATH` is unset; recorded mean-actions still win (WP-040). Trainer guidance missing (silent).
+ `trolly-gym` / policy-demo: offline export of a static `[1, V×5] → [1,1]` Gaussian μ ONNX graph (recorded-mean stand-in or weekday `gaussian_mlp`) for `ONNX_GAUSSIAN_MODEL_PATH` (WP-039). Trainer guidance missing (silent).
+ `trolly-gym` / policy-demo: optional ONNX Gaussian μ head (`[1, V×5] → [1]` / `[1,1]`) quantizes via WP-035 onto `Action::dispatch`; `ONNX_GAUSSIAN_MODEL_PATH` selects it and the ladder frame; 3-logit `ONNX_MODEL_PATH` unchanged (WP-038). Trainer guidance missing (silent).
+ `trolly-gym` / policy-demo: Gaussian sources consume WP-032 `V×5` ladder frames from ingested depth (half-spread → δ) plus inventory; Hold/ONNX stay 7-D (WP-037). Trainer guidance missing (silent).
+ `execute policy-demo`: load recorded Gaussian mean-action vectors or `microstructure/gaussian_mlp` (torch), quantize via WP-035 onto `Action::dispatch` (WP-036). Trainer guidance missing (silent).
+ `trolly-gym`: tanh-Gaussian inventory policy on the WP-032 ladder (`action: f32`, `step_target`, `microstructure/gaussian_mlp` mean-action vs Hold); Liquid-on-rungs FA (`gaussian_liquid`); quantize `a` onto `Action::dispatch` (WP-033–WP-035). Trainer guidance missing (silent).
+ `trolly-gym`: microstructure depth ladder `α(v)=δ+λv`, integral walk cost, parallel rung observations, resampled episode seeds (WP-032). Trainer guidance missing (silent); scheduled only ready item WP-032.
+ Policy demo runner: explicit guarded `--wait-for-user-data` mode waits on spot/USDM demo user-data streams after placement and fills typed reconciliation rows through existing exec ingest paths (WP-031).
+ Policy demo runner: typed receipt-to-user-stream reconciliation rows from captured spot/USDM user-data frames, CLI `--reconcile-user-data-json`, and offline mock reconciliation tests (WP-030).
+ Policy demo runner: deterministic demo client order IDs, typed spot/USDM placement receipts, CLI receipt output, and offline mock placement tests for the guarded demo path (WP-029).
+ Root policy demo runner: `execute policy-demo` dry-runs checkpoint/ONNX/hold policy output through `OrderOnlyEgress` into spot/USDM exec adapters, with demo REST placement guarded by `RUN_BINANCE_DEMO_ORDERS=1` (WP-028).
+ `trolly-gym`: ONNX Runtime policy provider behind `--features ort`, `ONNX_MODEL_PATH` harness selection, dynamic runtime loading, and docs for exported microstructure actors (WP-027).
+ `trolly-strategy` / `trolly-gym`: order-only egress bridge lets checkpoint policy harness output reach spot/USDM execution queues while ignoring Hold/Subscribe side effects (WP-026).
+ `trolly-gym`: checkpoint-or-hold policy harness loads saved safetensors under `--features torch`, feeds injected stream observations into Env, and dispatches normalized strategy messages (WP-025).
+ `trolly-gym`: PolicyProvider / HoldPolicy / torch-gated CheckpointPolicy, configurable stream reward, episode horizon, and Env policy stepping through Action::dispatch (WP-023).
+ Binance demo execution: guarded ignored spot/USDM market-order reconcile tests route fills through existing user-stream bookkeeping; default workspace tests stay offline (WP-024).
+ `trolly-gym`: local continue/weekday GPU paths `git fetch` then rebase onto `@{u}` before training so this host picks up cloud-agent pushes (dirty tree: fetch + warn, no reset).
+ `trolly-gym`: ClickHouse tick ingest/train join, freshness-aware FIFO replay, checkpoint hash fingerprints, `--continue-local` daily train slice.
+ Orchestrator run (2026-08-14): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-08-13): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-08-11): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-08-09): ready set empty - all workplan items are done; no worker wave scheduled.
+ Orchestrator run (2026-08-08): ready set empty - all workplan items are done; no worker wave scheduled.
+ Orchestrator run (2026-08-07): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-08-04): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-08-03): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-08-02): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-08-01): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-31): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-30): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-28): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-27): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-26): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-25): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-24): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-23): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-22): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-21): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-20): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-19): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-18): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-17): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-16): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-14): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-13): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-12): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-11): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-10): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-09): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-08): ready set empty - WP-001-WP-022 all done; no worker wave scheduled.
+ `trolly-gym`: synthetic microstructure training benchmark — stream-shaped obs, mark-to-market reward, checkpoint driver (WP-022).
+ `trolly-gym`: Liquid Neural Network actor-critic backend for WoLF-PPO, LNN matrix-game/checkpoint/train-loop smoke coverage, and MLP-vs-LNN docs (WP-021).
+ Orchestrator run (2026-07-06): ready set empty — WP-001–WP-020 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-05): ready set empty — WP-001–WP-020 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-04): ready set empty — WP-001–WP-020 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-03): ready set empty — WP-001–WP-020 all done; no worker wave scheduled.
+ Orchestrator run (2026-07-02): ready set empty — WP-001–WP-020 all done; no worker wave scheduled.
+ Orchestrator run (2026-06-30): ready set empty — WP-001–WP-020 all done; `cargo test --workspace --locked` pass.
+ `trolly-gym`: WoLF-PPO training loop, rollout collection, checkpoint I/O (WP-020).
+ `trolly-gym`: matrix-game validation harness for WoLF-PPO paper reproduction (WP-019).
+ `trolly-gym`: PPO and WoLF-PPO actor-critic primitives behind `torch` feature (WP-018).
+ Binance demo integration tests: opt-in spot/USDM demo streams (`tests/binance_demo.rs`), demo URL helpers, `.env.example` flags.
+ `binance-spot-exec`: signed REST order placement, strategy egress adapter, `execute place-order` CLI entrypoint.
+ `trolly-gym`: RL training/inference toolchain ADR (`docs/rl-toolchain-analysis.md`); primary inference ONNX, training Python sidecar.
+ `trolly-gym`: stream-fed `Env`, observation windows, replay buffer stub, `torch` feature gate.
+ `binance-spot-exec`: spot user-data stream parsing, account book, trolly-stream ingress.
+ `binance-usdm-exec`: USDM user-data stream parsing, order/position tracking, trolly-stream ingress.
+ `trolly-strategy`: strategy runtime, normalized events, recording test double, synthetic integration tests.
+ Extract `trolly-stream`: multiplexor, `EventHandler`, ws adapter, injectable `ingest_message` ingress.
+ Binance USDM RPI overlay: end-to-end routing, TUI Δ tab (`@depth − @rpiDepth`), global merge isolation.
+ Cargo workspace scaffold: `trolly-stream`, `binance-spot-exec`, `binance-usdm-exec`, `trolly-strategy`, `trolly-gym` stub crates.
+ Document global-book integration test flow: offline fixtures by default, opt-in live REST via `.env` + `--ignored`.
+ Reduce full-book clones on global book merge hot path via `merge_aggregate_absorb`.
+ Refactor Binance spot to `depth::binance::spot`; add `stub` provider scaffold for `--sources`.
+ Fix Hook dead_code warnings; replace CLI `long_about` TODO with project goals.
+ Wire global book into depth monitor (`--output global --sources`).
+ Prometheus `/metrics` on book server; dynamic book registry for late-registered merged instruments.
+ Global book hub: multi-provider WebSocket feeds, `BookSource`, `merge_aggregate` via patched `lob`.
+ Wire `patches/lob` submodule at `patches/lob` for reproducible clones.
+ Update Binance API endpoints per 2026-04-19 changelog review:
  - Replace deprecated `wss://data-stream.binance.com` with primary `wss://stream.binance.com:9443`.
  - Add `limit=5000` to depth snapshot request per Binance best-practices for local order book management.
+ Add multi-symbol support.
+ add a DockerFile
+ Added a client example consumig the orderbook.
+ Add a client benchmark.
+ Serve the LOB through gRPC.
+ decouple web socket base url from the event subscription.
+ define a new subcommand depth for monitor
+ it should work as follows ./bin monitor <metric> [sources, symbol]
+ secure web socket streams
+ Graceful shutdown
+ pretty panics
+ basic logging
