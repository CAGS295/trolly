//! Long-running paper trader: gym-free CfC → sizer → risk → execute → ledger.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
use trolly_gym::{fingerprint, Env, EnvConfig, ModelFingerprint, SafetensorsGaussianPolicy};
use trolly_strategy::{
    DepthUpdate, InventoryDeltaSizer, RecordingEgress, RiskDecision, RiskGuard, RiskLimits,
    RiskTripReason, SizedOrder, StreamEvent,
};

use crate::paper_ledger::PaperLedger;

pub mod backend;
pub mod book;
pub mod feed;
pub mod probe;

pub use backend::{
    require_demo_execution, select_execution_kind, select_execution_kind_with_env, AnyBackend,
    DemoWsBackend, ExecuteOutcome, ExecutionIntent, ExecutionKind, LocalPaperBackend,
    PaperExecutionBackend, PaperFill, UnsupportedTransport,
};
pub use book::LocalBook;
pub use probe::{probe_checkpoint, ProbeReport};

/// Env var that must be `1` before the live Binance demo backend is constructed.
pub const DEMO_ORDER_GUARD_VAR: &str = "RUN_BINANCE_DEMO_ORDERS";

/// Weekday Temporal CfC GPU job dir (same default as `policy_demo`).
pub const DEFAULT_CHECKPOINT_DIR: &str =
    "checkpoints/gpu_train_orchestrator/microstructure/gaussian_liquid";

/// Events injected into the `tokio::select!` loop. Tests queue these in order
/// with a pending reload tick so processing is FIFO and sleep-free.
#[derive(Debug, Clone)]
pub enum PaperEvent {
    Depth(DepthUpdate),
    Fill(PaperFill),
    Disconnect,
    Reconnect,
    Reload,
    MarkEquity(f64),
    Shutdown,
}

/// Clock and IO injected so tests never sleep.
pub struct PaperTraderIo {
    pub events: mpsc::UnboundedReceiver<PaperEvent>,
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
}

/// CLI / session configuration.
#[derive(Debug, Clone)]
pub struct PaperTraderConfig {
    pub symbol: String,
    pub checkpoint_dir: PathBuf,
    pub ledger_path: PathBuf,
    pub max_position_qty: f64,
    pub step_size: f64,
    pub min_qty: f64,
    pub min_notional: f64,
    pub fee_bps: f64,
    pub latency_ticks: u32,
    pub execute_demo_orders: bool,
    pub rest_fallback: bool,
    pub risk: RiskLimits,
    pub hold_deadzone: f32,
}

impl PaperTraderConfig {
    pub fn new(symbol: impl Into<String>) -> Self {
        let symbol = symbol.into();
        let max_position_qty = 0.02;
        Self {
            ledger_path: PathBuf::from("checkpoints/paper_trader/ledger.jsonl"),
            checkpoint_dir: PathBuf::from(DEFAULT_CHECKPOINT_DIR),
            max_position_qty,
            step_size: 0.001,
            min_qty: 0.001,
            min_notional: 0.0,
            fee_bps: 4.0,
            latency_ticks: 0,
            execute_demo_orders: false,
            rest_fallback: false,
            risk: RiskLimits {
                max_position_qty,
                max_drawdown: 0.0,
                max_daily_loss: 0.0,
                max_feed_age_ms: 0,
                rate_limit_window_ms: 0,
                max_orders_per_window: 0,
                max_inflight: 0,
            },
            hold_deadzone: trolly_gym::DEFAULT_INVENTORY_DEADZONE,
            symbol,
        }
    }
}

/// Continuous `a_t` provider. Gym-free CfC implements this via
/// [`SafetensorsGaussianPolicy::target_inventory`].
pub trait TargetInventory: Send {
    fn target_inventory(&self, obs: &[f32]) -> f32;
    fn reset_state(&self);
    /// Reload weights when the checkpoint fingerprint changes. Default no-op.
    fn reload_if_changed(&self) -> Result<bool, PaperTraderError> {
        Ok(false)
    }
}

impl TargetInventory for SafetensorsGaussianPolicy {
    fn target_inventory(&self, obs: &[f32]) -> f32 {
        SafetensorsGaussianPolicy::target_inventory(self, obs)
    }

    fn reset_state(&self) {
        SafetensorsGaussianPolicy::reset_state(self);
    }
}

/// Constant-`a_t` stub used by offline tests (reset counter, no network).
#[derive(Debug)]
pub struct StubPolicy {
    pub a_t: Mutex<f32>,
    pub resets: AtomicUsize,
    pub acts: AtomicUsize,
    pub log: Mutex<Vec<&'static str>>,
}

impl StubPolicy {
    pub fn new(a_t: f32) -> Self {
        Self {
            a_t: Mutex::new(a_t),
            resets: AtomicUsize::new(0),
            acts: AtomicUsize::new(0),
            log: Mutex::new(Vec::new()),
        }
    }

    pub fn set_a_t(&self, a_t: f32) {
        if let Ok(mut guard) = self.a_t.lock() {
            *guard = a_t;
        }
    }

    pub fn reset_count(&self) -> usize {
        self.resets.load(Ordering::SeqCst)
    }

    pub fn act_count(&self) -> usize {
        self.acts.load(Ordering::SeqCst)
    }

    pub fn event_log(&self) -> Vec<&'static str> {
        self.log.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl TargetInventory for StubPolicy {
    fn target_inventory(&self, _obs: &[f32]) -> f32 {
        self.acts.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut log) = self.log.lock() {
            log.push("act");
        }
        self.a_t.lock().map(|g| *g).unwrap_or(0.0)
    }

    fn reset_state(&self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut log) = self.log.lock() {
            log.push("reset");
        }
    }
}

/// Gym-free CfC that hot-reloads `best.safetensors` when its fingerprint changes.
pub struct HotReloadPolicy {
    dir: PathBuf,
    hold_deadzone: f32,
    inner: Mutex<SafetensorsGaussianPolicy>,
    fingerprint: Mutex<String>,
}

impl HotReloadPolicy {
    pub fn from_dir(dir: impl AsRef<Path>, hold_deadzone: f32) -> Result<Self, PaperTraderError> {
        let dir = dir.as_ref().to_path_buf();
        let path = trolly_gym::resolve_inference_safetensors(&dir).ok_or_else(|| {
            PaperTraderError::Checkpoint(format!("no inference safetensors in {}", dir.display()))
        })?;
        let policy = SafetensorsGaussianPolicy::from_path(&path, hold_deadzone)
            .map_err(PaperTraderError::Checkpoint)?;
        let fingerprint = checkpoint_fingerprint(&path)?;
        Ok(Self {
            dir,
            hold_deadzone,
            inner: Mutex::new(policy),
            fingerprint: Mutex::new(fingerprint),
        })
    }
}

impl TargetInventory for HotReloadPolicy {
    fn target_inventory(&self, obs: &[f32]) -> f32 {
        match self.inner.lock() {
            Ok(guard) => guard.target_inventory(obs),
            Err(_) => 0.0,
        }
    }

    fn reset_state(&self) {
        if let Ok(guard) = self.inner.lock() {
            guard.reset_state();
        }
    }

    fn reload_if_changed(&self) -> Result<bool, PaperTraderError> {
        let path = trolly_gym::resolve_inference_safetensors(&self.dir).ok_or_else(|| {
            PaperTraderError::Checkpoint(format!(
                "no inference safetensors in {}",
                self.dir.display()
            ))
        })?;
        let next = checkpoint_fingerprint(&path)?;
        let mut fp = self
            .fingerprint
            .lock()
            .map_err(|_| PaperTraderError::Checkpoint("fingerprint lock poisoned".into()))?;
        if *fp == next {
            return Ok(false);
        }
        let policy = SafetensorsGaussianPolicy::from_path(&path, self.hold_deadzone)
            .map_err(PaperTraderError::Checkpoint)?;
        policy.reset_state();
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| PaperTraderError::Checkpoint("policy lock poisoned".into()))?;
        *inner = policy;
        *fp = next;
        Ok(true)
    }
}

/// Sha256 of checkpoint bytes, or `weights_sha256` from a gym sidecar if present.
pub fn checkpoint_fingerprint(path: impl AsRef<Path>) -> Result<String, PaperTraderError> {
    let path = path.as_ref();
    let sidecar = fingerprint::sidecar_for_checkpoint(path);
    if let Ok(text) = std::fs::read_to_string(&sidecar) {
        if let Ok(fp) = serde_json::from_str::<ModelFingerprint>(&text) {
            if !fp.weights_sha256.is_empty() {
                return Ok(fp.weights_sha256);
            }
        }
    }
    fingerprint::hash_file(path).map_err(|err| PaperTraderError::Checkpoint(err.to_string()))
}

#[derive(Debug)]
pub enum PaperTraderError {
    DemoOrdersGuard { var: String },
    Checkpoint(String),
    Ledger(std::io::Error),
    NoTopOfBook { symbol: String },
    Backend { reason: String },
}

impl fmt::Display for PaperTraderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DemoOrdersGuard { var } => {
                write!(
                    f,
                    "refusing Binance demo backend: set {var}=1 and pass --execute-demo-orders"
                )
            }
            Self::Checkpoint(msg) => write!(f, "checkpoint: {msg}"),
            Self::Ledger(err) => write!(f, "paper ledger: {err}"),
            Self::NoTopOfBook { symbol } => write!(f, "no top of book for {symbol}"),
            Self::Backend { reason } => write!(f, "execution backend: {reason}"),
        }
    }
}

impl std::error::Error for PaperTraderError {}

impl From<std::io::Error> for PaperTraderError {
    fn from(err: std::io::Error) -> Self {
        Self::Ledger(err)
    }
}

/// Counters for tests and the live binary log.
#[derive(Debug, Clone, Default)]
pub struct PaperTraderStats {
    pub ticks: u64,
    pub acts: u64,
    pub orders_sent: u64,
    pub risk_increasing_blocked: u64,
    pub flatten_orders: u64,
    pub fills: u64,
    pub disconnect_resets: u64,
    pub reloads: u64,
}

struct InFlight {
    signed_qty: f64,
}

/// Streaming session: book, gym Env, policy, sizer, risk, backend, ledger.
pub struct PaperTraderSession<P, B> {
    pub config: PaperTraderConfig,
    pub env: Env<RecordingEgress>,
    pub policy: P,
    pub sizer: InventoryDeltaSizer,
    pub risk: RiskGuard,
    pub backend: B,
    pub ledger: PaperLedger,
    pub book: LocalBook,
    pub stats: PaperTraderStats,
    inflight: HashMap<String, InFlight>,
    next_client_id: AtomicU64,
    last_feed_ms: u64,
}

impl<P: TargetInventory, B: PaperExecutionBackend> PaperTraderSession<P, B> {
    pub fn new(config: PaperTraderConfig, policy: P, backend: B, ledger: PaperLedger) -> Self {
        let mut env_config = EnvConfig::new(config.symbol.clone());
        env_config.use_ladder_observation();
        env_config.window_frames = 1;
        env_config.episode_steps = u64::MAX;
        let mut sizer = InventoryDeltaSizer::new(
            config.max_position_qty,
            config.step_size,
            config.min_qty,
            config.min_notional,
        );
        let mut risk = RiskGuard::new(config.risk);
        sizer.sync_live_position(ledger.position());
        risk.observe_pnl(ledger.equity());
        let book = LocalBook::new(config.symbol.clone());
        let mut session = Self {
            env: Env::new(env_config, RecordingEgress::default()),
            policy,
            sizer,
            risk,
            backend,
            ledger,
            book,
            stats: PaperTraderStats::default(),
            inflight: HashMap::new(),
            next_client_id: AtomicU64::new(1),
            last_feed_ms: 0,
            config,
        };
        session.sync_observed_inventory();
        session
    }

    /// Re-apply continuous `q = position / max_position_qty` onto the Env ladder.
    ///
    /// `ingest_event` rebuilds `last_observation` from discrete Env inventory
    /// (usually 0) unless this override is set again.
    fn sync_observed_inventory(&mut self) {
        let max_q = self.config.max_position_qty;
        let q = if max_q.is_finite() && max_q.abs() > 0.0 {
            (self.ledger.position() / max_q) as f32
        } else {
            0.0
        };
        self.env.set_observed_inventory(q);
    }

    /// Primary-symbol ladder inventory feature (rung index 0, feature 4 of V×5).
    pub fn ladder_inventory_slot(&self) -> Option<f32> {
        self.env.last_observation().get(4).copied()
    }

    pub fn mark_equity(&mut self, equity: f64) {
        self.risk.observe_pnl(equity);
    }

    pub fn on_disconnect(&mut self) {
        self.policy.reset_state();
        self.stats.disconnect_resets += 1;
    }

    pub fn on_reconnect(&mut self) {
        self.policy.reset_state();
        self.stats.disconnect_resets += 1;
    }

    pub fn on_reload(&mut self) -> Result<(), PaperTraderError> {
        match self.policy.reload_if_changed() {
            Ok(true) => {
                self.policy.reset_state();
                self.stats.reloads += 1;
                tracing::info!("reloaded paper_trader policy after fingerprint change");
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(err) => {
                tracing::warn!("paper_trader reload skipped: {err}");
                Ok(())
            }
        }
    }

    pub fn on_fill(&mut self, paper_fill: PaperFill) -> Result<(), PaperTraderError> {
        let signed = paper_fill.fill.qty;
        if let Some(reserved) = self.inflight.remove(&paper_fill.order_id) {
            self.sizer.release_inflight(reserved.signed_qty);
            self.risk.release_inflight_order();
        } else {
            self.sizer.release_inflight(signed);
            self.risk.release_inflight_order();
        }
        self.ledger.record_fill(paper_fill.fill)?;
        self.sizer.sync_live_position(self.ledger.position());
        self.risk.observe_pnl(self.ledger.equity());
        self.sync_observed_inventory();
        self.stats.fills += 1;
        Ok(())
    }

    pub async fn on_depth(
        &mut self,
        depth: DepthUpdate,
        now_ms: u64,
    ) -> Result<(), PaperTraderError> {
        self.stats.ticks += 1;
        self.last_feed_ms = now_ms;
        self.risk.observe_feed(now_ms);
        self.book.update_from_depth(&depth);
        let event = StreamEvent::Depth(depth);
        let _ = self.env.ingest_event(&event);
        self.sync_observed_inventory();
        if let Some(mid) = self.book.mid() {
            let _ = self.ledger.mark_to_market(mid);
            self.risk.observe_pnl(self.ledger.equity());
        }

        let delayed = self.backend.poll_ready_fills();
        for fill in delayed {
            self.on_fill(fill)?;
        }

        let Some(mid) = self.book.mid() else {
            return Ok(());
        };
        let obs = self.env.last_observation();
        if obs.is_empty() {
            return Ok(());
        }
        let a_t = self.policy.target_inventory(obs);
        self.stats.acts += 1;

        let Some(order) = self.sizer.size(a_t as f64, mid) else {
            return Ok(());
        };
        self.dispatch_sized(order, mid, now_ms, false).await
    }

    async fn dispatch_sized(
        &mut self,
        order: SizedOrder,
        mid: f64,
        now_ms: u64,
        flatten_pass: bool,
    ) -> Result<(), PaperTraderError> {
        let proposed = order.signed_qty();
        let decision = self.risk.decide(
            self.sizer.live_position(),
            self.sizer.inflight_qty(),
            proposed,
            now_ms,
            self.last_feed_ms,
        );
        match decision {
            RiskDecision::Allow => self.send_order(order, mid).await,
            RiskDecision::Clamp(delta) => match sized_from_signed(delta) {
                Some(clamped) => self.send_order(clamped, mid).await,
                None => Ok(()),
            },
            RiskDecision::Block(reason) => {
                self.stats.risk_increasing_blocked += 1;
                self.record_trip(reason)?;
                Ok(())
            }
            RiskDecision::Flatten(reason) => {
                self.stats.risk_increasing_blocked += 1;
                self.record_trip(reason)?;
                if flatten_pass {
                    return Ok(());
                }
                if let Some(flatten) = self.sizer.size(0.0, mid) {
                    self.stats.flatten_orders += 1;
                    Box::pin(self.dispatch_sized(flatten, mid, now_ms, true)).await
                } else {
                    Ok(())
                }
            }
        }
    }

    async fn send_order(&mut self, order: SizedOrder, mid: f64) -> Result<(), PaperTraderError> {
        let client_order_id = format!("pt-{}", self.next_client_id.fetch_add(1, Ordering::Relaxed));
        let intent = ExecutionIntent {
            symbol: self.config.symbol.clone(),
            order,
            decision_mid: mid,
            client_order_id: client_order_id.clone(),
        };
        let outcome = self.backend.execute(&intent, &self.book).await?;
        match outcome {
            ExecuteOutcome::Rejected { reason } => {
                tracing::warn!(reason, "paper_trader order rejected");
                Ok(())
            }
            ExecuteOutcome::Accepted { order_id } => {
                self.sizer.reserve_inflight(order.signed_qty());
                self.risk.reserve_inflight_order();
                self.inflight.insert(
                    order_id,
                    InFlight {
                        signed_qty: order.signed_qty(),
                    },
                );
                self.stats.orders_sent += 1;
                Ok(())
            }
            ExecuteOutcome::ImmediateFill(fill) => {
                self.sizer.reserve_inflight(order.signed_qty());
                self.risk.reserve_inflight_order();
                self.inflight.insert(
                    fill.order_id.clone(),
                    InFlight {
                        signed_qty: order.signed_qty(),
                    },
                );
                self.stats.orders_sent += 1;
                self.on_fill(fill)
            }
        }
    }

    fn record_trip(&mut self, reason: RiskTripReason) -> Result<(), PaperTraderError> {
        let label = format!("{reason:?}");
        self.ledger.record_risk_trip(label)?;
        Ok(())
    }
}

fn sized_from_signed(delta: f64) -> Option<SizedOrder> {
    if !delta.is_finite() || delta == 0.0 {
        return None;
    }
    if delta > 0.0 {
        Some(SizedOrder::Buy { qty: delta })
    } else {
        Some(SizedOrder::Sell { qty: -delta })
    }
}

/// `tokio::select!` loop: event stream vs optional reload interval.
///
/// Tests pass `reload = None` and queue [`PaperEvent`]s (including
/// [`PaperEvent::Shutdown`]) in FIFO order so the reload branch stays pending.
pub async fn run_paper_trader_loop<P, B>(
    session: &mut PaperTraderSession<P, B>,
    io: &mut PaperTraderIo,
    mut reload: Option<tokio::time::Interval>,
) -> Result<PaperTraderStats, PaperTraderError>
where
    P: TargetInventory,
    B: PaperExecutionBackend,
{
    loop {
        tokio::select! {
            event = io.events.recv() => {
                match event {
                    Some(PaperEvent::Depth(depth)) => {
                        let now = (io.now_ms)();
                        session.on_depth(depth, now).await?;
                    }
                    Some(PaperEvent::Fill(fill)) => session.on_fill(fill)?,
                    Some(PaperEvent::Disconnect) => session.on_disconnect(),
                    Some(PaperEvent::Reconnect) => session.on_reconnect(),
                    Some(PaperEvent::Reload) => session.on_reload()?,
                    Some(PaperEvent::MarkEquity(eq)) => session.mark_equity(eq),
                    Some(PaperEvent::Shutdown) | None => break,
                }
            }
            _ = tick_reload(&mut reload) => {
                session.on_reload()?;
            }
        }
    }
    let _ = session.ledger.snapshot();
    Ok(session.stats.clone())
}

async fn tick_reload(reload: &mut Option<tokio::time::Interval>) {
    match reload.as_mut() {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Depth fixture for tests: L1 bid/ask around `mid`.
pub fn depth_tick(symbol: &str, bid: f64, ask: f64, update_id: u64) -> DepthUpdate {
    DepthUpdate {
        symbol: symbol.into(),
        bids: vec![trolly_strategy::PriceLevel {
            price: format!("{bid}"),
            qty: "1".into(),
        }],
        asks: vec![trolly_strategy::PriceLevel {
            price: format!("{ask}"),
            qty: "1".into(),
        }],
        update_id: Some(update_id),
    }
}

/// Drive the select loop with a FIFO event list. Reload tick never fires.
pub async fn run_events<P, B>(
    session: &mut PaperTraderSession<P, B>,
    events: impl IntoIterator<Item = PaperEvent>,
    now_ms: u64,
) -> Result<PaperTraderStats, PaperTraderError>
where
    P: TargetInventory,
    B: PaperExecutionBackend,
{
    let (tx, rx) = mpsc::unbounded_channel();
    for event in events {
        tx.send(event).map_err(|_| PaperTraderError::Backend {
            reason: "event channel closed".into(),
        })?;
    }
    tx.send(PaperEvent::Shutdown)
        .map_err(|_| PaperTraderError::Backend {
            reason: "event channel closed".into(),
        })?;
    drop(tx);
    let mut io = PaperTraderIo {
        events: rx,
        now_ms: Arc::new(move || now_ms),
    };
    run_paper_trader_loop(session, &mut io, None).await
}
