//! Offline paper_trader loop tests (WP-256). No network.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use trolly::paper_ledger::LedgerRecord;
use trolly::paper_trader::backend::{
    select_execution_kind_with_env, DemoWsBackend, ExecutionKind, LocalPaperBackend,
    UnsupportedTransport,
};
use trolly::paper_trader::{
    depth_tick, probe_checkpoint, require_demo_execution, run_events, HotReloadPolicy, PaperEvent,
    PaperTraderConfig, PaperTraderSession, StubPolicy, DEMO_ORDER_GUARD_VAR,
};
use trolly_gym::{write_zero_weight_gaussian_safetensors, BEST_SAFETENSORS};

static SEQ: AtomicU64 = AtomicU64::new(0);
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn unique_path(prefix: &str, ext: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "trolly-wp256-{prefix}-{}-{}-{n}.{ext}",
        std::process::id(),
        nanos
    ));
    path
}

struct TempJsonl(PathBuf);
impl TempJsonl {
    fn new() -> Self {
        Self(unique_path("ledger", "jsonl"))
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}
impl Drop for TempJsonl {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = unique_path(tag, "d");
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_config(symbol: &str, ledger: &PathBuf) -> PaperTraderConfig {
    let mut config = PaperTraderConfig::new(symbol);
    config.ledger_path = ledger.clone();
    config.risk.max_drawdown = 0.0;
    config.risk.max_daily_loss = 0.0;
    config.risk.max_feed_age_ms = 0;
    config.risk.max_orders_per_window = 0;
    config.risk.max_inflight = 0;
    config
}

fn creds() -> binance_spot_exec::ApiCredentials {
    binance_spot_exec::ApiCredentials {
        api_key: "test-key".into(),
        secret_key: "test-secret".into(),
    }
}

fn jsonl_types(path: &PathBuf) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let rec: LedgerRecord = serde_json::from_str(line).expect("jsonl");
            match rec {
                LedgerRecord::Fill { .. } => "fill".into(),
                LedgerRecord::Snapshot { .. } => "snapshot".into(),
                LedgerRecord::RiskTrip { .. } => "risk_trip".into(),
            }
        })
        .collect()
}

#[tokio::test]
async fn streaming_loop_steps_cfc_sizes_local_fills_and_writes_jsonl() {
    let tmp = TempJsonl::new();
    let ckpt = TempDir::new("cfc");
    let liquid = ckpt.0.join("gaussian_liquid");
    fs::create_dir_all(&liquid).unwrap();
    write_zero_weight_gaussian_safetensors(liquid.join(BEST_SAFETENSORS), true, 4, 40, 2.0)
        .unwrap();

    let mut config = test_config("BTCUSDT", tmp.path());
    config.checkpoint_dir = liquid.clone();
    let policy = HotReloadPolicy::from_dir(&liquid, config.hold_deadzone).unwrap();
    let backend = LocalPaperBackend::new(config.fee_bps, 0);
    let ledger = trolly::paper_ledger::PaperLedger::create(tmp.path()).unwrap();
    let mut session = PaperTraderSession::new(config, policy, backend, ledger);

    let events = vec![
        PaperEvent::Depth(depth_tick("BTCUSDT", 100_000.0, 100_002.0, 1)),
        PaperEvent::Depth(depth_tick("BTCUSDT", 100_001.0, 100_003.0, 2)),
        PaperEvent::Depth(depth_tick("BTCUSDT", 100_002.0, 100_004.0, 3)),
    ];
    let stats = run_events(&mut session, events, 1_000).await.unwrap();

    assert!(stats.ticks >= 3, "ticks={}", stats.ticks);
    assert!(stats.acts >= 3, "acts={}", stats.acts);
    assert!(
        stats.fills >= 1,
        "expected local fills, got {} (pos={})",
        stats.fills,
        session.ledger.position()
    );
    assert!(session.ledger.position().abs() > 0.0);
    let types = jsonl_types(tmp.path());
    assert!(types.iter().any(|t| t == "fill"), "ledger types={types:?}");
}

#[tokio::test]
async fn disconnect_resets_policy_before_next_act() {
    let tmp = TempJsonl::new();
    let config = test_config("BTCUSDT", tmp.path());
    let policy = StubPolicy::new(0.5);
    let backend = LocalPaperBackend::new(config.fee_bps, 0);
    let ledger = trolly::paper_ledger::PaperLedger::create(tmp.path()).unwrap();
    let mut session = PaperTraderSession::new(config, policy, backend, ledger);

    let events = vec![
        PaperEvent::Depth(depth_tick("BTCUSDT", 50_000.0, 50_002.0, 1)),
        PaperEvent::Disconnect,
        PaperEvent::Depth(depth_tick("BTCUSDT", 50_001.0, 50_003.0, 2)),
    ];
    run_events(&mut session, events, 2_000).await.unwrap();

    let log = session.policy.event_log();
    let reset_at = log.iter().position(|e| *e == "reset");
    let acts: Vec<usize> = log
        .iter()
        .enumerate()
        .filter(|(_, e)| **e == "act")
        .map(|(i, _)| i)
        .collect();
    assert!(
        reset_at.is_some(),
        "expected reset_state on disconnect, log={log:?}"
    );
    assert!(acts.len() >= 2, "expected act after resume, log={log:?}");
    assert!(
        reset_at.unwrap() < *acts.last().unwrap(),
        "reset must run before the post-disconnect act, log={log:?}"
    );
    assert_eq!(session.stats.disconnect_resets, 1);
    assert_eq!(session.policy.reset_count(), 1);
}

#[tokio::test]
async fn kill_switch_halts_risk_increasing_but_allows_flatten() {
    let tmp = TempJsonl::new();
    let mut config = test_config("BTCUSDT", tmp.path());
    config.risk.max_drawdown = 10.0;
    let policy = StubPolicy::new(0.5);
    let backend = LocalPaperBackend::new(config.fee_bps, 0);
    let ledger = trolly::paper_ledger::PaperLedger::create(tmp.path()).unwrap();
    let mut session = PaperTraderSession::new(config, policy, backend, ledger);

    run_events(
        &mut session,
        [PaperEvent::Depth(depth_tick(
            "BTCUSDT", 50_000.0, 50_002.0, 1,
        ))],
        3_000,
    )
    .await
    .unwrap();
    let long_pos = session.ledger.position();
    assert!(long_pos > 0.0, "setup long pos={long_pos}");
    let fills_after_setup = session.stats.fills;

    session.policy.set_a_t(1.0);
    let stats = run_events(
        &mut session,
        [
            PaperEvent::MarkEquity(100.0),
            PaperEvent::MarkEquity(80.0),
            PaperEvent::Depth(depth_tick("BTCUSDT", 50_000.0, 50_002.0, 2)),
        ],
        3_100,
    )
    .await
    .unwrap();

    assert!(
        stats.risk_increasing_blocked >= 1,
        "kill switch should block the risk-increasing buy"
    );
    let types = jsonl_types(tmp.path());
    assert!(
        types.iter().any(|t| t == "risk_trip"),
        "expected risk_trip JSONL, types={types:?}"
    );
    assert!(
        session.ledger.position().abs() <= long_pos + 1e-9,
        "must not increase long inventory after trip (was {long_pos}, now {})",
        session.ledger.position()
    );
    if session.stats.fills > fills_after_setup {
        assert!(
            session.ledger.position() < long_pos,
            "post-trip fill must flatten toward 0"
        );
        assert!(stats.flatten_orders >= 1);
    }
}

#[test]
fn demo_backend_guard_refuses_when_env_unset() {
    let err = select_execution_kind_with_env(true, None).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains(DEMO_ORDER_GUARD_VAR), "err={msg}");
    assert!(matches!(
        select_execution_kind_with_env(false, None).unwrap(),
        ExecutionKind::Local
    ));
    assert!(matches!(
        select_execution_kind_with_env(false, Some("1")).unwrap(),
        ExecutionKind::Local
    ));
    assert!(matches!(
        select_execution_kind_with_env(true, Some("1")).unwrap(),
        ExecutionKind::Demo
    ));

    let err =
        match DemoWsBackend::try_new_with_env(creds(), UnsupportedTransport, true, false, None) {
            Ok(_) => panic!("demo backend must refuse when env is unset"),
            Err(err) => err,
        };
    assert!(err.to_string().contains(DEMO_ORDER_GUARD_VAR));

    let _guard = ENV_LOCK.lock().unwrap();
    let prev = std::env::var_os(DEMO_ORDER_GUARD_VAR);
    std::env::remove_var(DEMO_ORDER_GUARD_VAR);
    let live_err = require_demo_execution(true).unwrap_err();
    assert!(live_err.to_string().contains(DEMO_ORDER_GUARD_VAR));
    match prev {
        Some(value) => std::env::set_var(DEMO_ORDER_GUARD_VAR, value),
        None => std::env::remove_var(DEMO_ORDER_GUARD_VAR),
    }
}

fn write_liquid_best(dir: &Path) {
    let liquid = dir.join("gaussian_liquid");
    fs::create_dir_all(&liquid).unwrap();
    write_zero_weight_gaussian_safetensors(liquid.join(BEST_SAFETENSORS), true, 4, 40, 2.0)
        .unwrap();
}

#[test]
fn probe_checkpoint_loads_best_safetensors_and_returns_finite_a_t() {
    let ckpt = TempDir::new("probe-best");
    write_liquid_best(&ckpt.0);
    let liquid = ckpt.0.join("gaussian_liquid");

    let report = probe_checkpoint(&liquid).expect("probe should load best.safetensors");
    assert!(report.a_t.is_finite(), "a_t={}", report.a_t);
    assert!(
        report.checkpoint_path.ends_with(BEST_SAFETENSORS),
        "expected path ending in {BEST_SAFETENSORS}, got {}",
        report.checkpoint_path.display()
    );
}

#[test]
fn probe_checkpoint_errors_on_missing_or_empty_dir() {
    let missing = unique_path("probe-missing", "d");
    assert!(
        probe_checkpoint(&missing).is_err(),
        "missing dir must fail the probe"
    );

    let empty = TempDir::new("probe-empty");
    assert!(
        probe_checkpoint(&empty.0).is_err(),
        "empty dir must fail the probe"
    );
}

#[test]
fn probe_checkpoint_does_not_require_demo_order_guard() {
    let _guard = ENV_LOCK.lock().unwrap();
    let prev = std::env::var_os(DEMO_ORDER_GUARD_VAR);
    std::env::remove_var(DEMO_ORDER_GUARD_VAR);

    let ckpt = TempDir::new("probe-no-guard");
    write_liquid_best(&ckpt.0);
    let liquid = ckpt.0.join("gaussian_liquid");
    let unset_report = probe_checkpoint(&liquid);

    std::env::set_var(DEMO_ORDER_GUARD_VAR, "0");
    let zero_report = probe_checkpoint(&liquid);

    match prev {
        Some(value) => std::env::set_var(DEMO_ORDER_GUARD_VAR, value),
        None => std::env::remove_var(DEMO_ORDER_GUARD_VAR),
    }

    let unset_report = unset_report.expect("probe must not require RUN_BINANCE_DEMO_ORDERS");
    assert!(unset_report.a_t.is_finite(), "a_t={}", unset_report.a_t);
    let zero_report = zero_report.expect("probe must succeed when RUN_BINANCE_DEMO_ORDERS=0");
    assert!(zero_report.a_t.is_finite(), "a_t={}", zero_report.a_t);
}

#[test]
fn restart_seeds_sizer_from_replayed_ledger_and_does_not_duplicate() {
    let tmp = TempJsonl::new();
    let mut seed = trolly::paper_ledger::PaperLedger::create(tmp.path()).unwrap();
    seed.record_fill(trolly::paper_ledger::Fill {
        qty: 0.01,
        fill_px: 50_000.0,
        decision_mid: 50_000.0,
        fee: 0.0,
    })
    .unwrap();
    drop(seed);

    let config = test_config("BTCUSDT", tmp.path());
    let max_q = config.max_position_qty;
    let ledger = trolly::paper_ledger::PaperLedger::open(tmp.path()).unwrap();
    let position = ledger.position();
    assert!(
        (position - 0.01).abs() < 1e-12,
        "replayed position={position}"
    );

    let policy = StubPolicy::new(0.0);
    let backend = LocalPaperBackend::new(config.fee_bps, 0);
    let mut session = PaperTraderSession::new(config, policy, backend, ledger);

    let a_t = position / max_q;
    assert_eq!(
        session.sizer.size(a_t, 50_000.0),
        None,
        "matching a_t must not re-enter after restart (pos={position}, max_q={max_q})"
    );
}

#[tokio::test]
async fn ladder_obs_inventory_tracks_ledger_position_after_fill() {
    let tmp = TempJsonl::new();
    let config = test_config("BTCUSDT", tmp.path());
    let max_q = config.max_position_qty;
    let policy = StubPolicy::new(0.5);
    let backend = LocalPaperBackend::new(config.fee_bps, 0);
    let ledger = trolly::paper_ledger::PaperLedger::create(tmp.path()).unwrap();
    let mut session = PaperTraderSession::new(config, policy, backend, ledger);

    run_events(
        &mut session,
        [
            PaperEvent::Depth(depth_tick("BTCUSDT", 50_000.0, 50_002.0, 1)),
            PaperEvent::Depth(depth_tick("BTCUSDT", 50_001.0, 50_003.0, 2)),
        ],
        4_000,
    )
    .await
    .unwrap();

    assert!(
        session.stats.fills >= 1,
        "expected a local fill so obs q can track inventory"
    );
    let expected = (session.ledger.position() / max_q) as f32;
    let slot = session
        .ladder_inventory_slot()
        .expect("ladder observation must expose inventory at index 4");
    assert!(
        (slot - expected).abs() < 1e-5,
        "ladder q slot={slot}, expected position/max_q={expected} (pos={}, max_q={max_q})",
        session.ledger.position()
    );
}
