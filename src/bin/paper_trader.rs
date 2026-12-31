//! Long-running paper trader daemon (WP-256).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Parser;
use tokio::sync::mpsc;
use trolly::paper_ledger::PaperLedger;
use trolly::paper_trader::backend::AnyBackend;
use trolly::paper_trader::feed::{
    connect_demo_order_ws, spawn_public_depth_feed, spawn_reload_ticks,
};
use trolly::paper_trader::{
    require_demo_execution, select_execution_kind, DemoWsBackend, ExecutionKind, HotReloadPolicy,
    LocalPaperBackend, PaperEvent, PaperTraderConfig, PaperTraderIo, PaperTraderSession,
    TargetInventory, UnsupportedTransport, DEFAULT_CHECKPOINT_DIR, DEMO_ORDER_GUARD_VAR,
};

#[derive(Parser, Debug)]
#[command(
    name = "paper_trader",
    about = "Streaming paper trader: gym-free CfC -> sizer -> risk -> local fill or gated Binance demo WS"
)]
struct Args {
    /// Trading pair.
    #[clap(long, default_value = "BTCUSDT")]
    symbol: String,
    /// Directory containing `best.safetensors` (weekday Temporal CfC default).
    #[clap(long, default_value = DEFAULT_CHECKPOINT_DIR)]
    checkpoint_dir: PathBuf,
    /// JSONL paper ledger path.
    #[clap(long, default_value = "checkpoints/paper_trader/ledger.jsonl")]
    ledger_path: PathBuf,
    /// Absolute inventory cap used by the sizer and risk guard.
    #[clap(long, default_value_t = 0.02)]
    max_position_qty: f64,
    /// Lot step size.
    #[clap(long, default_value_t = 0.001)]
    step_size: f64,
    /// Simulated taker fee in basis points (local backend).
    #[clap(long, default_value_t = 4.0)]
    fee_bps: f64,
    /// Place orders on Binance Demo WS. Requires RUN_BINANCE_DEMO_ORDERS=1.
    #[clap(long)]
    execute_demo_orders: bool,
    /// Fall back to demo REST if WS `order.place` fails.
    #[clap(long)]
    rest_fallback: bool,
    /// Load the checkpoint, print one finite a_t, and exit (no network / ledger / loop).
    #[clap(long, default_value_t = false)]
    probe: bool,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    if let Err(err) = run(args).await {
        eprintln!("paper_trader failed: {err}");
        std::process::exit(1);
    }
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    if args.probe {
        // Health check only: never open a ledger, WS backend, or event loop,
        // even when `--execute-demo-orders` is also set.
        let report = trolly::paper_trader::probe_checkpoint(&args.checkpoint_dir)?;
        println!(
            "probe ok checkpoint={} a_t={}",
            report.checkpoint_path.display(),
            report.a_t
        );
        return Ok(());
    }

    let kind = select_execution_kind(args.execute_demo_orders)?;
    let mut config = PaperTraderConfig::new(args.symbol.clone());
    config.checkpoint_dir = args.checkpoint_dir;
    config.ledger_path = args.ledger_path;
    config.max_position_qty = args.max_position_qty;
    config.risk.max_position_qty = args.max_position_qty;
    config.step_size = args.step_size;
    config.fee_bps = args.fee_bps;
    config.execute_demo_orders = args.execute_demo_orders;
    config.rest_fallback = args.rest_fallback;

    let policy = HotReloadPolicy::from_dir(&config.checkpoint_dir, config.hold_deadzone)?;
    policy.reset_state();
    let ledger = PaperLedger::open(&config.ledger_path)?;

    let (tx, rx) = mpsc::unbounded_channel();
    let _depth = spawn_public_depth_feed(
        args.symbol.clone(),
        matches!(kind, ExecutionKind::Demo),
        tx.clone(),
    );
    let _reload = spawn_reload_ticks(tx.clone(), Duration::from_secs(5));

    let shutdown_tx = tx.clone();
    let _ = ctrlc::set_handler(move || {
        let _ = shutdown_tx.send(PaperEvent::Shutdown);
    });

    let now_ms: Arc<dyn Fn() -> u64 + Send + Sync> = Arc::new(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    });
    let mut io = PaperTraderIo { events: rx, now_ms };

    match kind {
        ExecutionKind::Local => {
            let backend = AnyBackend::<UnsupportedTransport>::Local(LocalPaperBackend::new(
                config.fee_bps,
                config.latency_ticks,
            ));
            let mut session = PaperTraderSession::new(config, policy, backend, ledger);
            tracing::info!("paper_trader local fill backend");
            trolly::paper_trader::run_paper_trader_loop(&mut session, &mut io, None).await?;
        }
        ExecutionKind::Demo => {
            require_demo_execution(true)?;
            let api_key = std::env::var("DEMO_BINANCE_KEY").map_err(|_| {
                format!("missing DEMO_BINANCE_KEY for {DEMO_ORDER_GUARD_VAR}=1 demo backend")
            })?;
            let secret_key = std::env::var("DEMO_BINANCE_SECRET").map_err(|_| {
                format!("missing DEMO_BINANCE_SECRET for {DEMO_ORDER_GUARD_VAR}=1 demo backend")
            })?;
            let transport = connect_demo_order_ws().await?;
            let backend = AnyBackend::Demo(DemoWsBackend::try_new(
                binance_spot_exec::ApiCredentials {
                    api_key,
                    secret_key,
                },
                transport,
                true,
                args.rest_fallback,
            )?);
            let mut session = PaperTraderSession::new(config, policy, backend, ledger);
            tracing::info!("paper_trader Binance demo WS backend");
            trolly::paper_trader::run_paper_trader_loop(&mut session, &mut io, None).await?;
        }
    }
    Ok(())
}
