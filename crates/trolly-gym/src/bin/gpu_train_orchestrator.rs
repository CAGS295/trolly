//! Local weekday working-hours GPU training orchestrator.
//!
//! Runs the existing trolly-gym WoLF-PPO sessions (matrix games + microstructure)
//! on this machine during `TROLLY_WORK_*` hours. Not a cloud job and not the
//! Daily workplan orchestrator — complementary: same [`BROAD_GOAL`], this
//! process only trains. Job choice prefers incomplete stream-shaped
//! checkpoints; each `--once` window writes `progress.json`.
//!
//! ```bash
//! export LIBTORCH_USE_PYTORCH=1
//! export LIBTORCH_BYPASS_VERSION_CHECK=1
//! cargo run -p trolly-gym --features torch --bin gpu_train_orchestrator -- --probe
//! cargo run -p trolly-gym --features torch --bin gpu_train_orchestrator -- --once
//! cargo run -p trolly-gym --features torch --bin gpu_train_orchestrator -- --continue-local
//! ```
//!
//! `--continue-local` (also `TROLLY_CONTINUE_LOCAL=1`, or the chat phrase
//! "continue training locally"): `git fetch` + rebase onto `@{u}` when the
//! tree is clean, start ClickHouse, ingest sim ticks, train a daily slice,
//! write checkpoint fingerprints into `progress.json`.
//!
//! Enable the user systemd timer:
//! ```bash
//! mkdir -p ~/.config/systemd/user
//! cp crates/trolly-gym/systemd/trolly-gpu-train.* ~/.config/systemd/user/
//! systemctl --user daemon-reload
//! systemctl --user enable --now trolly-gpu-train.timer
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use trolly_gym::device::{describe_device, gpu_available, require_rx_training_device};
use trolly_gym::fingerprint::load_sidecar;
use trolly_gym::games::{
    matching_pennies::{matching_pennies_weighted, WEIGHTED_NES},
    rock_paper_scissors::{rps_weighted, WEIGHTED_NES as RPS_WEIGHTED_NES},
    SelfPlayConfig, WolfPpoSelfPlaySession,
};
use trolly_gym::orchestrator::{
    checkpoint_interval_from_env, local_weekday_and_minutes, prepare_local_training,
    prepare_replay_training, select_train_jobs, sync_local_git_upstream, write_progress_log,
    BestCheckpointTracker, CheckpointClock, DeviceSpec, ReplayLoadConfig, TrainDataMode, TrainGap,
    WorkingHours, BROAD_GOAL, CONTINUE_TRAINING_LOCALLY,
};
use trolly_gym::ppo::{ActorCriticArchitecture, PpoConfig, WolfPpoConfig};
use trolly_gym::replay::{
    SliceBenchmarkResult, SliceSamplingPolicy, TaggedTickSlice, TickSliceReplayBuffer,
};
use trolly_gym::sim::MicrostructureConfig;
use trolly_gym::ticks::{
    clickhouse_unreachable_error, ensure_local_clickhouse, require_clickhouse_reachable,
    ClickHouseTicks, TAG_SIM,
};
use trolly_gym::train::checkpoint::{BEST_CHECKPOINT, LATEST_CHECKPOINT};
use trolly_gym::train::{
    gaussian_wolf_config_for, GaussianArchitecture, GaussianMicrostructureTrainConfig,
    GaussianMicrostructureTrainSession, GaussianTrainDriverConfig, DEFAULT_EPISODES_PER_UPDATE,
    DEFAULT_INVENTORY_RISK_AVERSION, DEFAULT_LIQUID_LR_DECAY_UPDATES, GAUSSIAN_LIQUID_ARCH,
    GAUSSIAN_MLP_ARCH, RETIRED_UNIT_LOT_MICROSTRUCTURE,
};
use trolly_gym::trainer_state::{load_trainer_state, persist_best_checkpoint};

fn main() {
    let (mode, data_mode) = parse_args();
    let hours = WorkingHours::from_env();
    let spec = DeviceSpec::from_env();

    match mode {
        Mode::Probe => {
            if let Err(err) = probe(&hours, spec, data_mode) {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        Mode::Once => {
            if let Err(err) = run_once(&hours, spec, data_mode) {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        Mode::Continue => {
            if let Err(err) = run_continue(spec, data_mode) {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        Mode::Daemon => {
            if let Err(err) = run_daemon(&hours, spec, data_mode) {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Once,
    Continue,
    Daemon,
    Probe,
}

fn parse_args() -> (Mode, TrainDataMode) {
    let mut mode = if std::env::var("TROLLY_CONTINUE_LOCAL")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        Mode::Continue
    } else {
        Mode::Once
    };
    let mut data_mode = TrainDataMode::from_env();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--once" => mode = Mode::Once,
            "--continue" | "--continue-local" => mode = Mode::Continue,
            "--daemon" => mode = Mode::Daemon,
            "--probe" => mode = Mode::Probe,
            "--from-clickhouse" | "--replay" => data_mode = TrainDataMode::Replay,
            "--legacy-sim" => data_mode = TrainDataMode::LegacySim,
            "--data-mode" => {
                i += 1;
                let Some(raw) = args.get(i) else {
                    eprintln!("--data-mode requires a value (replay|legacy-sim)");
                    std::process::exit(2);
                };
                match TrainDataMode::parse(raw) {
                    Some(parsed) => data_mode = parsed,
                    None => {
                        eprintln!("unknown --data-mode: {raw} (expected replay|legacy-sim)");
                        std::process::exit(2);
                    }
                }
            }
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => {
                eprintln!("unknown argument: {other}");
                print_help();
                std::process::exit(2);
            }
        }
        i += 1;
    }
    (mode, data_mode)
}

fn print_help() {
    eprintln!(
        "gpu_train_orchestrator [--once|--continue-local|--daemon|--probe] [--data-mode replay|legacy-sim]\n\
         \n\
         Local weekday GPU training. Defaults: Mon–Fri 09:00–17:00 local.\n\
         --data-mode replay (default): load tagged slices + recent ticks from\n\
         ClickHouse (populated by tick_feeder) into TickSliceReplayBuffer,\n\
         oversampling black-swan slices and evaluating held-out benchmarks.\n\
         --data-mode legacy-sim: generate + insert 64 sim ticks per run.\n\
         Goal: {BROAD_GOAL}\n\
         {CONTINUE_TRAINING_LOCALLY}\n\
         Training bails unless HIP sees a discrete RX card (not CPU, not iGPU)\n\
         and ClickHouse answers on TROLLY_CLICKHOUSE_URL (no in-memory tape).\n\
         Env: TROLLY_WORK_START TROLLY_WORK_END TROLLY_WORK_WEEKDAYS\n\
              TROLLY_TRAIN_DEVICE TROLLY_TRAIN_JOBS TROLLY_TRAIN_DURATION_SECS\n\
              TROLLY_TRAIN_GPU_MATCH TROLLY_CONTINUE_LOCAL TROLLY_CLICKHOUSE_URL\n\
              TROLLY_CHECKPOINT_INTERVAL_SECS CHECKPOINT_DIR\n\
              TROLLY_TRAIN_DATA_MODE TROLLY_REPLAY_SYMBOL TROLLY_REPLAY_TAGS\n\
              TROLLY_REPLAY_TAG_WEIGHTS TROLLY_REPLAY_RECENT_TICKS\n\
              TROLLY_BENCHMARK_TAGS TROLLY_TRAIN_ON_BENCHMARKS\n\
              TROLLY_ALLOW_SEED_IF_EMPTY TROLLY_MICROSTRUCTURE_ARCHS\n\
              TROLLY_EPISODES_PER_UPDATE TROLLY_INVENTORY_RISK_AVERSION\n\
              TROLLY_LR_DECAY_UPDATES TROLLY_PLATEAU_PATIENCE\n\
              TROLLY_PLATEAU_MIN_DELTA TROLLY_PLATEAU_WARMUP_SECS"
    );
}

fn probe(hours: &WorkingHours, spec: DeviceSpec, data_mode: TrainDataMode) -> Result<(), String> {
    let (weekday, minutes) = local_weekday_and_minutes().map_err(|e| e.to_string())?;
    let device = require_rx_training_device(spec)?;
    let ch = require_clickhouse_reachable()?;
    ch.ensure_schema()?;
    let tick_count = ch.count_ticks(None).unwrap_or(0);
    let slices = ch.list_slices(None, &[], false).unwrap_or_default();
    let mut by_tag: BTreeMap<String, usize> = BTreeMap::new();
    let mut benchmarks = 0usize;
    for s in &slices {
        if s.is_benchmark_slice() {
            benchmarks += 1;
        }
        for t in &s.tags {
            *by_tag.entry(t.clone()).or_insert(0) += 1;
        }
    }
    let replay_cfg = ReplayLoadConfig::from_env();
    let gap = planned_jobs();
    println!("goal: {BROAD_GOAL}");
    println!(
        "schedule: weekdays={:?} {:02}:{:02}-{:02}:{:02} local",
        (1..=7)
            .filter(|d| hours.weekdays[*d as usize])
            .collect::<Vec<_>>(),
        hours.start_minutes / 60,
        hours.start_minutes % 60,
        hours.end_minutes / 60,
        hours.end_minutes % 60,
    );
    println!(
        "now: weekday={weekday} {:02}:{:02} in_window={}",
        minutes / 60,
        minutes % 60,
        hours.contains(weekday, minutes)
    );
    println!(
        "device_spec={spec} resolved={} gpu_available={}",
        describe_device(device),
        gpu_available()
    );
    println!(
        "clickhouse: {} ok ticks={} slices={} benchmarks={} tags={:?}",
        ch.url,
        tick_count,
        slices.len(),
        benchmarks,
        by_tag
    );
    println!(
        "replay: data_mode={} symbol={:?} recent_ticks={} tag_weights={:?} required_tags={:?} benchmark_tags={:?} train_on_benchmarks={}",
        data_mode.as_str(),
        replay_cfg.symbol,
        replay_cfg.recent_ticks,
        replay_cfg.policy.tag_weights,
        replay_cfg.policy.required_tags,
        replay_cfg.policy.benchmark_tags,
        replay_cfg.policy.train_on_benchmarks
    );
    println!(
        "checkpoint_interval={}s (TROLLY_CHECKPOINT_INTERVAL_SECS; 0=every update)",
        checkpoint_interval_from_env().as_secs()
    );
    println!("jobs={:?} reason={}", gap.jobs, gap.reason);
    println!("continue: {CONTINUE_TRAINING_LOCALLY}");
    Ok(())
}

fn run_continue(spec: DeviceSpec, data_mode: TrainDataMode) -> Result<(), String> {
    let budget = std::env::var("TROLLY_TRAIN_DURATION_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120);
    println!(
        "continue training locally ({budget}s data_mode={})",
        data_mode.as_str()
    );
    train_window(spec, budget, data_mode)
}

fn run_once(
    hours: &WorkingHours,
    spec: DeviceSpec,
    data_mode: TrainDataMode,
) -> Result<(), String> {
    let (weekday, minutes) = local_weekday_and_minutes().map_err(|e| e.to_string())?;
    let Some(remaining) = hours.remaining_secs(weekday, minutes) else {
        println!(
            "outside working hours (weekday={weekday} {:02}:{:02}); skipping",
            minutes / 60,
            minutes % 60
        );
        return Ok(());
    };
    train_window(spec, remaining, data_mode)
}

fn run_daemon(
    hours: &WorkingHours,
    spec: DeviceSpec,
    data_mode: TrainDataMode,
) -> Result<(), String> {
    loop {
        let (weekday, minutes) = local_weekday_and_minutes().map_err(|e| e.to_string())?;
        if let Some(remaining) = hours.remaining_secs(weekday, minutes) {
            train_window(spec, remaining, data_mode)?;
        } else {
            let wait = hours.secs_until_next_window(weekday, minutes).max(1);
            println!("sleeping {wait}s until next working-hours window");
            thread::sleep(Duration::from_secs(wait.min(3600)));
        }
    }
}

struct PreparedTrainData {
    buffer: TickSliceReplayBuffer,
    data_window: String,
    ticks_loaded: usize,
    session_label: String,
    clickhouse_ok: bool,
    note: String,
    tags_json: String,
    symbols_json: String,
    slices_count: usize,
    benchmarks_count: usize,
}

fn prepare_data(data_mode: TrainDataMode) -> Result<PreparedTrainData, String> {
    match data_mode {
        TrainDataMode::Replay => {
            let cfg = ReplayLoadConfig::from_env();
            let prep = prepare_replay_training(&cfg)?;
            let tags_json =
                serde_json::to_string(&prep.summary.tag_counts).unwrap_or_else(|_| "{}".into());
            let symbols_json =
                serde_json::to_string(&prep.summary.symbol_counts).unwrap_or_else(|_| "{}".into());
            Ok(PreparedTrainData {
                ticks_loaded: prep.summary.total_ticks,
                slices_count: prep.summary.total_slices,
                benchmarks_count: prep.summary.benchmark_slices,
                session_label: format!(
                    "replay:{}slices/{}ticks",
                    prep.summary.total_slices, prep.summary.total_ticks
                ),
                data_window: prep.data_window,
                clickhouse_ok: prep.clickhouse_ok,
                note: prep.note,
                tags_json,
                symbols_json,
                buffer: prep.buffer,
            })
        }
        TrainDataMode::LegacySim => {
            let prep = prepare_local_training()?;
            let mut buffer = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
            if let Some(tape) = prep.tape {
                buffer.push(
                    TaggedTickSlice::new(prep.session_id.clone(), "SYNTHUSDT", tape)
                        .with_tags([TAG_SIM]),
                );
            }
            let summary = buffer.summary();
            let tags_json =
                serde_json::to_string(&summary.tag_counts).unwrap_or_else(|_| "{}".into());
            let symbols_json =
                serde_json::to_string(&summary.symbol_counts).unwrap_or_else(|_| "{}".into());
            Ok(PreparedTrainData {
                ticks_loaded: prep.ticks_written,
                slices_count: summary.total_slices,
                benchmarks_count: summary.benchmark_slices,
                session_label: prep.session_id,
                data_window: prep.data_window,
                clickhouse_ok: prep.clickhouse_ok,
                note: prep.note,
                tags_json,
                symbols_json,
                buffer,
            })
        }
    }
}

fn train_window(
    spec: DeviceSpec,
    remaining_secs: u64,
    data_mode: TrainDataMode,
) -> Result<(), String> {
    let device = require_rx_training_device(spec)?;
    ensure_local_clickhouse()
        .map_err(|err| clickhouse_unreachable_error(&ClickHouseTicks::default().url, err))?;
    let git_note = if std::env::var("TROLLY_SKIP_GIT_SYNC")
        .ok()
        .is_some_and(|v| v.trim() == "1" || v.eq_ignore_ascii_case("true"))
    {
        "skipped (TROLLY_SKIP_GIT_SYNC=1)".into()
    } else {
        sync_local_git_upstream()
    };
    println!("git: {git_note}");
    let cap = std::env::var("TROLLY_TRAIN_DURATION_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(remaining_secs);
    let budget = remaining_secs.min(cap).max(1);
    let gap = planned_jobs();
    let prep = prepare_data(data_mode)?;
    let slice = (budget / gap.jobs.len() as u64).max(1);
    println!("goal: {BROAD_GOAL}");
    println!(
        "gpu_train_orchestrator: device={} spec={spec} budget={budget}s data_mode={} jobs={:?} reason={} checkpoint_interval={}s",
        describe_device(device),
        data_mode.as_str(),
        gap.jobs,
        gap.reason,
        checkpoint_interval_from_env().as_secs()
    );
    println!(
        "ticks: {} ch_ok={} {}",
        prep.ticks_loaded, prep.clickhouse_ok, prep.note
    );
    println!(
        "replay: slices={} benchmarks={} total_ticks={} symbols={} tags={}",
        prep.slices_count,
        prep.benchmarks_count,
        prep.ticks_loaded,
        prep.symbols_json,
        prep.tags_json
    );

    let mut extras = vec![
        ("budget_secs", budget.to_string()),
        ("data_mode", data_mode.as_str().to_string()),
        ("ticks_written", prep.ticks_loaded.to_string()),
        ("replay_slices", prep.slices_count.to_string()),
        ("replay_benchmarks", prep.benchmarks_count.to_string()),
        ("replay_symbols", prep.symbols_json.clone()),
        ("replay_tags", prep.tags_json.clone()),
        ("clickhouse_ok", prep.clickhouse_ok.to_string()),
        ("data_window", prep.data_window.clone()),
        ("session_id", prep.session_label.clone()),
        ("git_sync", git_note),
    ];
    for job in &gap.jobs {
        match job.as_str() {
            "matrix" => {
                let last = train_matrix(device, Duration::from_secs(slice))?;
                extras.push(("matrix_last_nes_dist", last));
            }
            "microstructure" => {
                let out = train_microstructure(device, Duration::from_secs(slice), &prep)?;
                extras.push(("microstructure_mean_action_vs_hold", out.last_eval));
                if !out.bench_json.is_empty() {
                    extras.push(("benchmark_results", out.bench_json));
                }
                if !out.evolve_bench_json.is_empty() {
                    extras.push(("evolve_benchmark_results", out.evolve_bench_json));
                }
                if !out.holdout_bench_json.is_empty() {
                    extras.push(("holdout_benchmark_results", out.holdout_bench_json));
                }
                if !out.evolve_scores_json.is_empty() {
                    extras.push(("evolve_bench_score", out.evolve_scores_json));
                }
                if !out.holdout_scores_json.is_empty() {
                    extras.push(("holdout_bench_score", out.holdout_scores_json));
                }
            }
            other => return Err(format!("unknown TROLLY_TRAIN_JOBS entry: {other}")),
        }
    }
    let fingerprints = collect_fingerprint_json(&checkpoint_root());
    extras.push(("fingerprints", fingerprints));
    let extra_refs: Vec<(&str, &str)> = extras.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let path = write_progress_log(&checkpoint_root(), &today_iso(), &gap, &extra_refs)
        .map_err(|e| e.to_string())?;
    println!("progress: {}", path.display());
    Ok(())
}

fn collect_fingerprint_json(root: &PathBuf) -> String {
    let mut parts = Vec::new();
    let dirs = [
        root.join("microstructure").join(GAUSSIAN_MLP_ARCH),
        root.join("microstructure").join(GAUSSIAN_LIQUID_ARCH),
        root.join("microstructure/mlp"),
        root.join("microstructure/liquid"),
        root.join("matrix/mlp/matching_pennies_weighted"),
        root.join("matrix/liquid/matching_pennies_weighted"),
    ];
    for dir in dirs {
        if let Some(fp) = load_sidecar(&dir) {
            if let Ok(text) = serde_json::to_string(&fp) {
                parts.push(text);
            }
        }
    }
    format!("[{}]", parts.join(","))
}

fn planned_jobs() -> TrainGap {
    select_train_jobs(
        &checkpoint_root(),
        std::env::var("TROLLY_TRAIN_JOBS").ok().as_deref(),
    )
}

fn today_iso() -> String {
    std::process::Command::new("date")
        .args(["+%F"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn checkpoint_root() -> PathBuf {
    std::env::var("CHECKPOINT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("checkpoints/gpu_train_orchestrator"))
}

fn train_matrix(device: tch::Device, duration: Duration) -> Result<String, String> {
    let root = checkpoint_root().join("matrix");
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let mp = matching_pennies_weighted();
    let rps = rps_weighted();
    let games: [(&str, &trolly_gym::games::MatrixGame, &[f64]); 2] = [
        ("matching_pennies_weighted", &mp, &WEIGHTED_NES),
        ("rps_weighted", &rps, &RPS_WEIGHTED_NES),
    ];
    let per = duration / 4;
    let mut last_nes = 0.0_f64;
    for (architecture, arch_name) in [
        (ActorCriticArchitecture::Mlp, "mlp"),
        (ActorCriticArchitecture::Liquid, "liquid"),
    ] {
        for (name, game, nes) in games {
            let out_dir = root.join(arch_name).join(name);
            std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
            let config = SelfPlayConfig {
                num_updates: 10,
                batch_size: 64,
                ppo_config: PpoConfig {
                    architecture,
                    ppo_epochs: 2,
                    ..Default::default()
                },
            };
            let wolf = WolfPpoConfig {
                ppo: config.ppo_config.clone(),
                ..WolfPpoConfig::default().with_alpha_lose(0.1)
            };
            let resumed = out_dir.join(LATEST_CHECKPOINT).exists();
            let mut session = WolfPpoSelfPlaySession::resume_from_on_device(
                &out_dir, game, &config, wolf, device,
            );
            println!(
                "=== matrix {arch_name}/{name} {}s ({}) ===",
                per.as_secs(),
                if resumed { "resumed" } else { "fresh" }
            );
            let mut clock = CheckpointClock::from_env();
            let start = Instant::now();
            while start.elapsed() < per {
                let distances = session.run_updates(game, nes, 10, &out_dir, false, false);
                last_nes = distances.last().copied().unwrap_or(last_nes);
                if clock.due() {
                    session.persist_latest(&out_dir);
                    clock.mark();
                    println!(
                        "  checkpoint updates={} nes_dist={last_nes:.4} elapsed={:.1}s",
                        session.update_count,
                        start.elapsed().as_secs_f64()
                    );
                }
            }
            session.persist_latest(&out_dir);
            session.finalize_checkpoints(&out_dir);
            println!(
                "  done updates={} nes_dist={last_nes:.4} elapsed={:.1}s",
                session.update_count,
                start.elapsed().as_secs_f64()
            );
        }
    }
    Ok(format!("{last_nes:.4}"))
}

fn selected_microstructure_archs() -> Vec<(GaussianArchitecture, &'static str)> {
    let all = [
        (GaussianArchitecture::Mlp, GAUSSIAN_MLP_ARCH),
        (GaussianArchitecture::LiquidRungs, GAUSSIAN_LIQUID_ARCH),
    ];
    let Ok(raw) = std::env::var("TROLLY_MICROSTRUCTURE_ARCHS") else {
        return all.to_vec();
    };
    let wanted: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if wanted.is_empty() {
        return all.to_vec();
    }
    let filtered: Vec<_> = all
        .into_iter()
        .filter(|(_, name)| wanted.iter().any(|w| w == name))
        .collect();
    if filtered.is_empty() {
        vec![
            (GaussianArchitecture::Mlp, GAUSSIAN_MLP_ARCH),
            (GaussianArchitecture::LiquidRungs, GAUSSIAN_LIQUID_ARCH),
        ]
    } else {
        filtered
    }
}

struct PlateauConfig {
    patience: usize,
    min_delta: f64,
    warmup: Duration,
}

impl PlateauConfig {
    fn from_env() -> Self {
        let patience = std::env::var("TROLLY_PLATEAU_PATIENCE")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let min_delta = std::env::var("TROLLY_PLATEAU_MIN_DELTA")
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.002);
        let warmup_secs = std::env::var("TROLLY_PLATEAU_WARMUP_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(1800);
        Self {
            patience,
            min_delta,
            warmup: Duration::from_secs(warmup_secs),
        }
    }
}

fn episodes_per_update_from_env() -> usize {
    std::env::var("TROLLY_EPISODES_PER_UPDATE")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(DEFAULT_EPISODES_PER_UPDATE)
}

fn inventory_risk_aversion_from_env() -> f32 {
    std::env::var("TROLLY_INVENTORY_RISK_AVERSION")
        .ok()
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(DEFAULT_INVENTORY_RISK_AVERSION)
}

fn lr_decay_updates_from_env(architecture: GaussianArchitecture) -> usize {
    if let Ok(raw) = std::env::var("TROLLY_LR_DECAY_UPDATES") {
        if let Ok(parsed) = raw.trim().parse::<usize>() {
            return parsed;
        }
    }
    match architecture {
        GaussianArchitecture::LiquidRungs => DEFAULT_LIQUID_LR_DECAY_UPDATES,
        GaussianArchitecture::Mlp => 0,
    }
}

/// Composite held-out validation score across tagged benchmark slices:
/// `(score, mean_excess_bps, min_excess_bps)` where
/// `score = mean_excess + 0.5 * min(0, min_excess)`.
///
/// Rewards strong average excess PnL while penalizing one-sided bang-bang
/// policies that only profit on one tail by blowing up on the opposite tail.
fn benchmark_validation_score(benchmarks: &[SliceBenchmarkResult]) -> Option<(f64, f64, f64)> {
    if benchmarks.is_empty() {
        return None;
    }
    let mean_excess = benchmarks
        .iter()
        .map(|b| f64::from(b.excess_reward))
        .sum::<f64>()
        / benchmarks.len() as f64;
    let min_excess = benchmarks
        .iter()
        .map(|b| f64::from(b.excess_reward))
        .fold(f64::INFINITY, f64::min);
    let score = mean_excess + 0.5 * min_excess.min(0.0);
    Some((score, mean_excess, min_excess))
}

struct MicrostructureRunOutputs {
    last_eval: String,
    bench_json: String,
    evolve_bench_json: String,
    holdout_bench_json: String,
    evolve_scores_json: String,
    holdout_scores_json: String,
}

fn train_microstructure(
    device: tch::Device,
    duration: Duration,
    prep: &PreparedTrainData,
) -> Result<MicrostructureRunOutputs, String> {
    let retired = checkpoint_root().join(RETIRED_UNIT_LOT_MICROSTRUCTURE);
    if retired.exists() {
        println!(
            "skip resume of retired unit-lot fossils at {}",
            retired.display()
        );
    }
    let sim = MicrostructureConfig::default();
    let archs = selected_microstructure_archs();
    let per = duration / (archs.len().max(1) as u32);
    let plateau = PlateauConfig::from_env();
    let episodes_per_update = episodes_per_update_from_env();
    let risk_aversion = inventory_risk_aversion_from_env();
    let mut last_eval = String::from("n/a");
    let mut all_benchmarks: BTreeMap<String, Vec<SliceBenchmarkResult>> = BTreeMap::new();
    let mut all_evolve_benchmarks: BTreeMap<String, Vec<SliceBenchmarkResult>> = BTreeMap::new();
    let mut all_holdout_benchmarks: BTreeMap<String, Vec<SliceBenchmarkResult>> = BTreeMap::new();
    let mut evolve_scores: BTreeMap<String, f64> = BTreeMap::new();
    let mut holdout_scores: BTreeMap<String, f64> = BTreeMap::new();
    for (architecture, arch_name) in archs {
        let out_dir = checkpoint_root().join("microstructure").join(arch_name);
        std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
        let wolf = gaussian_wolf_config_for(architecture);
        let lr_decay_updates = lr_decay_updates_from_env(architecture);
        let config = GaussianMicrostructureTrainConfig {
            sim: sim.clone(),
            driver: GaussianTrainDriverConfig {
                obs_dim: sim.ladder_obs_dim(),
                horizon: sim.episode_steps,
                architecture,
                rung_count: sim.rung_count as i64,
                ..Default::default()
            },
            wolf: wolf.clone(),
            checkpoint_dir: Some(out_dir.clone()),
            device,
            data_window: prep.data_window.clone(),
            replay_buffer: Some(prep.buffer.clone()),
            episodes_per_update,
            risk_aversion,
            lr_decay_updates,
            ..Default::default()
        };
        let mut session = GaussianMicrostructureTrainSession::resume_from(&out_dir, &config);
        println!(
            "=== microstructure {arch_name} max={}s (ladder tanh-Gaussian; replay_slices={} benchmarks={} ep_per_update={} risk_aversion={:.3} lr={:.2e}/{:.2e} lr_decay={} plateau_patience={} min_delta={:.4} warmup={}s; do not resume {}) ===",
            per.as_secs(),
            prep.slices_count,
            prep.benchmarks_count,
            episodes_per_update,
            risk_aversion,
            wolf.alpha_lose,
            wolf.alpha_win,
            lr_decay_updates,
            plateau.patience,
            plateau.min_delta,
            plateau.warmup.as_secs(),
            RETIRED_UNIT_LOT_MICROSTRUCTURE
        );
        let mut clock = CheckpointClock::from_env();
        let start = Instant::now();
        let mut win_loss_sum = 0.0_f64;
        let mut win_vloss_sum = 0.0_f64;
        let mut win_updates = 0usize;
        let persisted = load_trainer_state(&out_dir);
        let mut tracker = if session.started_fresh {
            BestCheckpointTracker::fresh()
        } else {
            let best_exists = out_dir.join(BEST_CHECKPOINT).exists();
            let seeded = {
                let benches = session.evaluate_evolve_benchmarks();
                benchmark_validation_score(&benches)
                    .map(|(score, _, _)| score)
                    .or_else(|| persisted.as_ref().and_then(|s| s.best_bench_score))
            };
            let best_updates = persisted
                .as_ref()
                .map(|s| s.best_updates)
                .unwrap_or(session.update_count);
            let tracker = BestCheckpointTracker::resume(best_exists, seeded, best_updates);
            if let Some(score) = seeded {
                println!(
                    "  resumed best_bench={score:.1} updates={} best_updates={best_updates}",
                    session.update_count
                );
            }
            tracker
        };
        let mut stale_windows = 0usize;
        while start.elapsed() < per {
            let (metrics, _stats) = session.train_step();
            let last_lr = metrics.active_lr;
            if metrics.policy_loss.is_finite() {
                win_loss_sum += metrics.policy_loss;
            }
            if metrics.value_loss.is_finite() {
                win_vloss_sum += metrics.value_loss;
            }
            win_updates += 1;
            if clock.due() {
                session.save_checkpoint(&out_dir, false);
                clock.mark();
                let denom = win_updates.max(1) as f64;
                let mean_loss = win_loss_sum / denom;
                let mean_vloss = win_vloss_sum / denom;
                win_loss_sum = 0.0;
                win_vloss_sum = 0.0;
                win_updates = 0;

                let eval = session.evaluate_mean_action(&[1000, 1001, 1002]);
                // WP-238: select best.safetensors strictly on benchmark-evolve;
                // never touch frozen benchmark-holdout during training.
                let ckpt_benchmarks = session.evaluate_evolve_benchmarks();
                let bench_summary = benchmark_validation_score(&ckpt_benchmarks);

                let loss_improved = tracker.note_loss(mean_loss, plateau.min_delta);
                let mut bench_improved = false;
                let mut saved_best = false;
                if let Some((score, _mean_ex, _min_ex)) = bench_summary {
                    let had_best = tracker.has_best;
                    let prev_best = tracker.best_bench_score;
                    if tracker.consider_bench(score, session.update_count) {
                        bench_improved = !had_best || score > prev_best + 1.0;
                        session.save_best_checkpoint(&out_dir);
                        persist_best_checkpoint(
                            &out_dir,
                            session.update_count,
                            tracker.best_updates,
                            Some(tracker.best_bench_score),
                        );
                        saved_best = true;
                    }
                } else if tracker.consider_loss_fallback(loss_improved, session.update_count) {
                    session.save_best_checkpoint(&out_dir);
                    persist_best_checkpoint(
                        &out_dir,
                        session.update_count,
                        tracker.best_updates,
                        tracker
                            .best_bench_score
                            .is_finite()
                            .then_some(tracker.best_bench_score),
                    );
                    saved_best = true;
                }

                let bench_tag = match bench_summary {
                    Some((score, mean_ex, min_ex)) => format!(
                        " bench_score={score:.1} best_bench={:.1} bench_mean={mean_ex:.1} bench_min={min_ex:.1}{}",
                        tracker.best_bench_score,
                        if saved_best { " [BEST]" } else { "" }
                    ),
                    None => if saved_best { " [BEST]".into() } else { String::new() },
                };

                if plateau.patience > 0 {
                    if loss_improved || bench_improved {
                        stale_windows = 0;
                    } else if start.elapsed() >= plateau.warmup {
                        stale_windows += 1;
                    }
                    println!(
                        "  checkpoint updates={} lr={:.2e} kl={:.4} loss={:.4} vloss={:.4} best_loss={:.4} stale={}/{} mean_action={:.3} hold={:.3} mean_|q|={:.3} mean_q={:.3}{} elapsed={:.1}s",
                        session.update_count,
                        last_lr,
                        session.last_approx_kl(),
                        mean_loss,
                        mean_vloss,
                        tracker.best_loss,
                        stale_windows,
                        plateau.patience,
                        eval.mean_action_reward,
                        eval.hold_reward,
                        eval.mean_abs_inventory,
                        eval.mean_inventory,
                        bench_tag,
                        start.elapsed().as_secs_f64()
                    );
                    if stale_windows >= plateau.patience {
                        println!(
                            "  plateau reached arch={arch_name} updates={} best_loss={:.4} best_bench={:.1} window_loss={:.4} window_vloss={:.4} stale={}/{} elapsed={:.1}s",
                            session.update_count,
                            tracker.best_loss,
                            tracker.best_bench_score,
                            mean_loss,
                            mean_vloss,
                            stale_windows,
                            plateau.patience,
                            start.elapsed().as_secs_f64()
                        );
                        break;
                    }
                } else {
                    println!(
                        "  checkpoint updates={} lr={:.2e} kl={:.4} loss={:.4} vloss={:.4} mean_action={:.3} hold={:.3} mean_|q|={:.3} mean_q={:.3}{} elapsed={:.1}s",
                        session.update_count,
                        last_lr,
                        session.last_approx_kl(),
                        mean_loss,
                        mean_vloss,
                        eval.mean_action_reward,
                        eval.hold_reward,
                        eval.mean_abs_inventory,
                        eval.mean_inventory,
                        bench_tag,
                        start.elapsed().as_secs_f64()
                    );
                }
            }
        }
        // Check if the final weights beat our saved best checkpoint on evolve; otherwise restore best.safetensors.
        let end_benchmarks = session.evaluate_evolve_benchmarks();
        let end_score = benchmark_validation_score(&end_benchmarks);
        let final_is_new_best = tracker.final_beats_best(end_score.map(|(score, _, _)| score));
        if final_is_new_best {
            if let Some((score, _, _)) = end_score {
                tracker.best_bench_score = score;
            }
            tracker.best_updates = session.update_count;
            tracker.has_best = true;
            session.save_best_checkpoint(&out_dir);
            persist_best_checkpoint(
                &out_dir,
                session.update_count,
                tracker.best_updates,
                tracker
                    .best_bench_score
                    .is_finite()
                    .then_some(tracker.best_bench_score),
            );
        } else if tracker.has_best {
            match session.load_best_checkpoint(&out_dir) {
                Ok(true) => {
                    println!(
                        "  restored best.safetensors arch={arch_name} from updates={} best_bench={:.1} best_loss={:.4}",
                        tracker.best_updates, tracker.best_bench_score, tracker.best_loss
                    );
                }
                Ok(false) => {}
                Err(err) => {
                    eprintln!("warn: failed to restore best.safetensors for {arch_name}: {err}");
                }
            }
        }
        session.save_checkpoint(&out_dir, false);
        persist_best_checkpoint(
            &out_dir,
            session.update_count,
            tracker.best_updates,
            tracker
                .best_bench_score
                .is_finite()
                .then_some(tracker.best_bench_score),
        );
        session.finalize_checkpoints(&out_dir);
        let remaining = trolly_gym::consume_gaussian_reset_slice(&out_dir);
        println!("gaussian reset remaining after slice={remaining}");
        let eval = session.evaluate_mean_action(&[1000, 1001, 1002]);
        last_eval = format!("{:.3}/{:.3}", eval.mean_action_reward, eval.hold_reward);
        let best_bench_note = if tracker.best_bench_score.is_finite() {
            format!(" best_bench={:.1}", tracker.best_bench_score)
        } else {
            String::new()
        };
        println!(
            "  done {arch_name} updates={} best_updates={}{} mean_action={:.3} vs hold={:.3} mean_|q|={:.3} mean_q={:.3} elapsed={:.1}s",
            session.update_count,
            tracker.best_updates,
            best_bench_note,
            eval.mean_action_reward,
            eval.hold_reward,
            eval.mean_abs_inventory,
            eval.mean_inventory,
            start.elapsed().as_secs_f64()
        );
        println!(
            "  replay_samples arch={arch_name} updates={} tags={:?} symbols={:?}",
            session.update_count,
            session.tag_sample_counts(),
            session.symbol_sample_counts()
        );
        let evolve_benchmarks = session.evaluate_evolve_benchmarks();
        let holdout_benchmarks = session.evaluate_holdout_benchmarks();
        if let Some((sc, _, _)) = benchmark_validation_score(&evolve_benchmarks) {
            evolve_scores.insert(arch_name.to_string(), sc);
        }
        if let Some((sc, _, _)) = benchmark_validation_score(&holdout_benchmarks) {
            holdout_scores.insert(arch_name.to_string(), sc);
        }
        let mut combined = Vec::with_capacity(evolve_benchmarks.len() + holdout_benchmarks.len());
        for (part, rows) in [
            ("evolve", &evolve_benchmarks),
            ("holdout", &holdout_benchmarks),
        ] {
            for b in rows {
                println!(
                    "  benchmark arch={arch_name} partition={part} slice={} tags=[{}] ticks={} mean_action={:.3} hold={:.3} excess={:.3} mean_|q|={:.3} mean_q={:.3} turnover={:.3} trades={} max_dd={:.3} bench_score={:.3}",
                    b.slice_id,
                    b.tags.join(","),
                    b.ticks,
                    b.mean_action_reward,
                    b.hold_reward,
                    b.excess_reward,
                    b.mean_abs_inventory,
                    b.mean_inventory,
                    b.turnover,
                    b.trades,
                    b.max_drawdown,
                    b.bench_score
                );
            }
            combined.extend(rows.iter().cloned());
        }
        if !evolve_benchmarks.is_empty() {
            all_evolve_benchmarks.insert(arch_name.to_string(), evolve_benchmarks);
        }
        if !holdout_benchmarks.is_empty() {
            all_holdout_benchmarks.insert(arch_name.to_string(), holdout_benchmarks);
        }
        if !combined.is_empty() {
            all_benchmarks.insert(arch_name.to_string(), combined);
        }
        if let Some(fp) = load_sidecar(&out_dir) {
            println!(
                "  fingerprint weights={} data={}",
                &fp.weights_sha256[..12.min(fp.weights_sha256.len())],
                &fp.data_window_sha256[..12.min(fp.data_window_sha256.len())]
            );
        }
    }
    let to_json = |m: &BTreeMap<String, Vec<SliceBenchmarkResult>>| {
        if m.is_empty() {
            String::new()
        } else {
            serde_json::to_string(m).unwrap_or_default()
        }
    };
    let scores_json = |m: &BTreeMap<String, f64>| {
        if m.is_empty() {
            String::new()
        } else {
            serde_json::to_string(m).unwrap_or_default()
        }
    };
    Ok(MicrostructureRunOutputs {
        last_eval,
        bench_json: to_json(&all_benchmarks),
        evolve_bench_json: to_json(&all_evolve_benchmarks),
        holdout_bench_json: to_json(&all_holdout_benchmarks),
        evolve_scores_json: scores_json(&evolve_scores),
        holdout_scores_json: scores_json(&holdout_scores),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_bench(excess: f32) -> SliceBenchmarkResult {
        SliceBenchmarkResult {
            slice_id: "s".into(),
            symbol: "SYNTHUSDT".into(),
            tags: vec!["benchmark".into()],
            ticks: 129,
            mean_action_reward: excess,
            hold_reward: 0.0,
            excess_reward: excess,
            mean_abs_inventory: 0.5,
            mean_inventory: 0.0,
            turnover: 0.0,
            trades: 10,
            max_drawdown: 10.0,
            bench_score: trolly_gym::replay::slice_bench_score(excess),
        }
    }

    #[test]
    fn benchmark_validation_score_prefers_all_weather_over_one_sided_bang_bang() {
        assert!(benchmark_validation_score(&[]).is_none());
        let hold = benchmark_validation_score(&[
            mk_bench(0.0),
            mk_bench(0.0),
            mk_bench(0.0),
            mk_bench(0.0),
        ])
        .unwrap()
        .0;
        let one_sided_long = benchmark_validation_score(&[
            mk_bench(6.0),
            mk_bench(195.0),
            mk_bench(958.0),
            mk_bench(-675.0),
        ])
        .unwrap()
        .0;
        let all_weather = benchmark_validation_score(&[
            mk_bench(5.0),
            mk_bench(0.0),
            mk_bench(400.0),
            mk_bench(350.0),
        ])
        .unwrap()
        .0;
        assert!((hold - 0.0).abs() < 1e-6);
        assert!(
            one_sided_long < hold,
            "one-sided tail blowup must score below hold: {one_sided_long}"
        );
        assert!(
            all_weather > hold,
            "all-weather policy must beat hold: {all_weather}"
        );
    }
}
