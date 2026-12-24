//! Ticker feeder and ClickHouse tagged-slice management (Job 1 of the split cron).
//!
//! Independent of libtorch so the feeder timer runs cleanly without GPU/ROCm
//! dependencies. Writes market or synthetic stress ticks into `trolly.ticks` and
//! registers tagged slices in `trolly.replay_slices` so the separate GPU trainer
//! job can oversample black-swan regimes and evaluate repeatable benchmarks.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use trolly_strategy::{DepthUpdate, PriceLevel, StreamEvent};
use trolly_stream::{EventHandler, Message, MonitorMultiplexor, VenueEndpoints};

use crate::replay::{
    promote_live_held_out_benchmarks, replay_slice_from_tagged, SliceSamplingPolicy,
    TaggedTickSlice, TickSliceReplayBuffer, DEFAULT_LIVE_BENCH_CALM, DEFAULT_LIVE_BENCH_VOLATILE,
};
use crate::sim::{
    detect_black_swan_anomaly, generate_black_swan_ticks, ingest_sim_ticks, BlackSwanScenario,
    MicrostructureConfig,
};
use crate::ticks::{
    normalize_tags, now_ts_ms, parse_tag_list, ClickHouseTicks, ReplaySlice, TickRow, TickTape,
    TAG_BENCHMARK, TAG_BENCHMARK_HOLDOUT, TAG_BLACK_SWAN, TAG_LIVE, TAG_SIM,
};

/// Default Binance public spot market-data mirror (no auth, broad geo reach).
pub const DEFAULT_BINANCE_SPOT_REST: &str = "https://data-api.binance.vision/api/v3";
/// Default Binance public spot WebSocket endpoint for multiplexed `@bookTicker` streaming.
pub const DEFAULT_BINANCE_SPOT_WS: &str = "wss://data-stream.binance.vision/ws";
/// Default Binance USD-M futures public REST base.
pub const DEFAULT_BINANCE_USDM_REST: &str = "https://fapi.binance.com/fapi/v1";

/// Diversified 16-pair crypto market basket spanning stable/stable pegs, blue-chip
/// L1s, zero-fee/promo quotes (USDC/FDUSD), non-USD cross ratios, large & sub-cent
/// memes, oracle/AI/L2 infra, DeFi, and tokenized-gold RWA.
pub const DEFAULT_MARKET_BASKET_SYMBOLS: &[&str] = &[
    "USDCUSDT",
    "FDUSDUSDT",
    "BTCUSDT",
    "ETHUSDT",
    "SOLUSDT",
    "BNBUSDT",
    "BTCUSDC",
    "BTCFDUSD",
    "ETHBTC",
    "DOGEUSDT",
    "PEPEUSDT",
    "LINKUSDT",
    "NEARUSDT",
    "ARBUSDT",
    "AAVEUSDT",
    "PAXGUSDT",
];

/// Source for one `tick_feeder feed` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedSource {
    BinanceSpot,
    /// Multiplexed single-socket Binance Spot `@bookTicker` stream via [`MonitorMultiplexor`].
    BinanceSpotWs,
    BinanceUsdm,
    Sim,
    BlackSwan,
}

impl FeedSource {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "binance" | "binance-spot" | "binance_spot" | "spot" => Some(Self::BinanceSpot),
            "binance-spot-ws" | "binance_spot_ws" | "binance-ws" | "ws" | "spot-ws" => {
                Some(Self::BinanceSpotWs)
            }
            "binance-usdm" | "binance_usdm" | "usdm" | "futures" => Some(Self::BinanceUsdm),
            "sim" | "synthetic" => Some(Self::Sim),
            "black-swan" | "black_swan" | "blackswan" | "stress" => Some(Self::BlackSwan),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::BinanceSpot => "binance-spot",
            Self::BinanceSpotWs => "binance-spot-ws",
            Self::BinanceUsdm => "binance-usdm",
            Self::Sim => "sim",
            Self::BlackSwan => "black-swan",
        }
    }

    pub fn venue(self) -> &'static str {
        match self {
            Self::BinanceSpot | Self::BinanceSpotWs => "binance-spot",
            Self::BinanceUsdm => "binance-usdm",
            Self::Sim | Self::BlackSwan => "sim",
        }
    }

    pub fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::BinanceSpot => Some(DEFAULT_BINANCE_SPOT_REST),
            Self::BinanceSpotWs => Some(DEFAULT_BINANCE_SPOT_WS),
            Self::BinanceUsdm => Some(DEFAULT_BINANCE_USDM_REST),
            Self::Sim | Self::BlackSwan => None,
        }
    }
}

/// Configuration for one feeder batch run.
#[derive(Debug, Clone)]
pub struct FeedConfig {
    pub source: FeedSource,
    pub symbols: Vec<String>,
    pub duration_secs: u64,
    pub interval_ms: u64,
    pub sim_steps: usize,
    pub tags: Vec<String>,
    pub weight: f64,
    pub is_benchmark: bool,
    pub auto_tag_black_swan: bool,
    pub black_swan_return_bps: f64,
    pub black_swan_spread_bps: f64,
    pub binance_base_url: Option<String>,
    pub notes: String,
    /// After a live feed, register windows and promote calm/volatile held-out benches.
    pub auto_live_benchmarks: bool,
    pub live_bench_max_calm: usize,
    pub live_bench_max_volatile: usize,
}

impl Default for FeedConfig {
    fn default() -> Self {
        Self {
            source: FeedSource::BinanceSpot,
            symbols: vec!["BTCUSDT".into()],
            duration_secs: 60,
            interval_ms: 1000,
            sim_steps: 128,
            tags: Vec::new(),
            weight: 1.0,
            is_benchmark: false,
            auto_tag_black_swan: true,
            black_swan_return_bps: 300.0,
            black_swan_spread_bps: 50.0,
            binance_base_url: None,
            notes: String::new(),
            auto_live_benchmarks: false,
            live_bench_max_calm: DEFAULT_LIVE_BENCH_CALM,
            live_bench_max_volatile: DEFAULT_LIVE_BENCH_VOLATILE,
        }
    }
}

impl FeedConfig {
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Ok(raw) = std::env::var("TROLLY_FEED_SOURCE") {
            if let Some(src) = FeedSource::parse(&raw) {
                cfg.source = src;
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_FEED_SYMBOLS") {
            let syms: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .collect();
            if !syms.is_empty() {
                cfg.symbols = syms;
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_FEED_DURATION_SECS") {
            if let Ok(v) = raw.trim().parse() {
                cfg.duration_secs = v;
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_FEED_INTERVAL_MS") {
            if let Ok(v) = raw.trim().parse::<u64>() {
                cfg.interval_ms = v.max(100);
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_FEED_SIM_STEPS") {
            if let Ok(v) = raw.trim().parse::<usize>() {
                cfg.sim_steps = v.max(16);
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_FEED_TAGS") {
            cfg.tags = parse_tag_list(&raw);
        }
        if let Ok(raw) = std::env::var("TROLLY_FEED_AUTO_TAG_BLACK_SWAN") {
            cfg.auto_tag_black_swan = !(raw.trim() == "0" || raw.eq_ignore_ascii_case("false"));
        }
        if let Ok(raw) = std::env::var("TROLLY_BLACK_SWAN_RETURN_BPS") {
            if let Ok(v) = raw.trim().parse::<f64>() {
                cfg.black_swan_return_bps = v;
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_BLACK_SWAN_SPREAD_BPS") {
            if let Ok(v) = raw.trim().parse::<f64>() {
                cfg.black_swan_spread_bps = v;
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_BINANCE_REST_URL") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                cfg.binance_base_url = Some(trimmed.to_string());
            }
        }
        if cfg.source == FeedSource::BinanceSpotWs {
            if let Ok(raw) = std::env::var("TROLLY_BINANCE_WS_URL") {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    cfg.binance_base_url = Some(trimmed.to_string());
                }
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_AUTO_LIVE_BENCHMARKS") {
            cfg.auto_live_benchmarks = raw.trim() == "1" || raw.eq_ignore_ascii_case("true");
        }
        if let Ok(raw) = std::env::var("TROLLY_LIVE_BENCH_CALM") {
            if let Ok(v) = raw.trim().parse::<usize>() {
                cfg.live_bench_max_calm = v;
            }
        }
        if let Ok(raw) = std::env::var("TROLLY_LIVE_BENCH_VOLATILE") {
            if let Ok(v) = raw.trim().parse::<usize>() {
                cfg.live_bench_max_volatile = v;
            }
        }
        cfg
    }
}

/// Summary returned by [`run_feed_once`].
#[derive(Debug, Clone, Default)]
pub struct FeedReport {
    pub source: String,
    pub ticks_inserted: usize,
    pub per_symbol_counts: BTreeMap<String, usize>,
    pub slices_registered: Vec<String>,
    pub auto_tagged_black_swan: Vec<String>,
    pub live_benchmarks_promoted: Vec<String>,
    pub poll_errors: usize,
}

/// Summary returned by [`seed_default_black_swan_slices`].
#[derive(Debug, Clone, Default)]
pub struct SeedReport {
    pub ticks_inserted: usize,
    pub slices_created: Vec<String>,
    pub slices_existing: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct BinanceDepthResponse {
    #[serde(rename = "lastUpdateId", default)]
    last_update_id: u64,
    #[serde(default)]
    bids: Vec<[String; 2]>,
    #[serde(default)]
    asks: Vec<[String; 2]>,
}

#[derive(Debug, Deserialize)]
struct BinanceBookTickerPayload {
    #[serde(rename = "u", default)]
    update_id: u64,
    #[serde(rename = "s")]
    symbol: String,
    #[serde(rename = "b")]
    bid_price: String,
    #[serde(rename = "B")]
    bid_qty: String,
    #[serde(rename = "a")]
    ask_price: String,
    #[serde(rename = "A")]
    ask_qty: String,
}

#[derive(Debug, Deserialize)]
struct BinanceCombinedBookTicker {
    data: BinanceBookTickerPayload,
}

/// Parse a Binance Spot `@bookTicker` WebSocket payload (raw or combined-stream
/// envelope) into a [`TickRow`]. Returns `Ok(None)` for non-ticker messages
/// such as `SUBSCRIBE` acknowledgements.
pub fn parse_binance_book_ticker_json(
    body: &str,
    venue: &str,
    source: &str,
    session_id: &str,
    ts_ms: i64,
) -> Result<Option<TickRow>, String> {
    let payload = if let Ok(direct) = serde_json::from_str::<BinanceBookTickerPayload>(body) {
        direct
    } else if let Ok(wrapped) = serde_json::from_str::<BinanceCombinedBookTicker>(body) {
        wrapped.data
    } else {
        // Ignore SUBSCRIBE ack (`{"result":null,"id":1}`) or control frames cleanly.
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
            if val.get("result").is_some() || val.get("id").is_some() {
                return Ok(None);
            }
        }
        return Err(format!("unrecognized bookTicker payload: {body}"));
    };
    let sym = payload.symbol.trim().to_ascii_uppercase();
    if sym.is_empty() {
        return Ok(None);
    }
    let event = StreamEvent::Depth(DepthUpdate {
        symbol: sym.clone(),
        bids: vec![PriceLevel {
            price: payload.bid_price,
            qty: payload.bid_qty,
        }],
        asks: vec![PriceLevel {
            price: payload.ask_price,
            qty: payload.ask_qty,
        }],
        update_id: Some(payload.update_id),
    });
    Ok(TickRow::from_depth_event(
        &event, venue, source, session_id, ts_ms,
    ))
}

/// [`VenueEndpoints`] for multiplexed Binance Spot `@bookTicker` streaming over
/// a single WebSocket connection via [`MonitorMultiplexor`].
#[derive(Debug, Clone)]
pub struct BinanceSpotBookTickerEndpoints {
    pub ws_url: String,
}

impl BinanceSpotBookTickerEndpoints {
    pub fn new(ws_url: impl Into<String>) -> Self {
        Self {
            ws_url: ws_url.into(),
        }
    }
}

impl VenueEndpoints for BinanceSpotBookTickerEndpoints {
    fn websocket_url(&self) -> String {
        self.ws_url.clone()
    }

    fn ws_subscriptions(&self, symbols: impl Iterator<Item = impl AsRef<str>>) -> Vec<String> {
        let params: Vec<String> = symbols
            .map(|s| format!("{}@bookTicker", s.as_ref().trim().to_ascii_lowercase()))
            .collect();
        if params.is_empty() {
            return Vec::new();
        }
        vec![serde_json::json!({
            "method": "SUBSCRIBE",
            "params": params,
            "id": 1,
        })
        .to_string()]
    }

    fn rest_api_url(&self, symbol: impl AsRef<str>) -> String {
        format!(
            "{}/depth?symbol={}&limit=5",
            DEFAULT_BINANCE_SPOT_REST,
            symbol.as_ref().trim().to_ascii_uppercase()
        )
    }
}

#[derive(Debug, Clone)]
struct ParsedBookTicker {
    symbol: String,
    bid: String,
    bid_qty: String,
    ask: String,
    ask_qty: String,
    update_id: u64,
}

struct WsFeederSink {
    client: ClickHouseTicks,
    venue: String,
    source: String,
    stamp: i64,
    min_interval: Duration,
    flush_batch_size: usize,
    pending: Vec<TickRow>,
    per_symbol_rows: BTreeMap<String, Vec<TickRow>>,
    ticks_inserted: usize,
    flush_errors: usize,
}

impl WsFeederSink {
    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.pending);
        match self.client.insert(&batch) {
            Ok(n) => self.ticks_inserted += n,
            Err(err) => {
                self.flush_errors += 1;
                eprintln!("warn: ws feeder batch insert failed: {err}");
            }
        }
    }
}

/// [`EventHandler`] plugging into [`MonitorMultiplexor`] to ingest multi-pair
/// `@bookTicker` streams into ClickHouse with per-symbol rate throttling.
struct BookTickerFeederHandler {
    sink: Arc<Mutex<WsFeederSink>>,
    last_emit: Option<Instant>,
    min_interval: Duration,
}

impl EventHandler<()> for BookTickerFeederHandler {
    type Error = String;
    type Context = Arc<Mutex<WsFeederSink>>;
    type Update = ParsedBookTicker;

    fn parse_update(value: Message) -> Result<Option<Self::Update>, Self::Error> {
        let Message::Text(text) = value else {
            return Ok(None);
        };
        let payload = if let Ok(direct) = serde_json::from_str::<BinanceBookTickerPayload>(&text) {
            direct
        } else if let Ok(wrapped) = serde_json::from_str::<BinanceCombinedBookTicker>(&text) {
            wrapped.data
        } else {
            return Ok(None);
        };
        let symbol = payload.symbol.trim().to_ascii_uppercase();
        if symbol.is_empty() {
            return Ok(None);
        }
        Ok(Some(ParsedBookTicker {
            symbol,
            bid: payload.bid_price,
            bid_qty: payload.bid_qty,
            ask: payload.ask_price,
            ask_qty: payload.ask_qty,
            update_id: payload.update_id,
        }))
    }

    fn to_id(event: &Self::Update) -> &str {
        &event.symbol
    }

    fn handle_update(&mut self, event: Self::Update) -> Result<(), Self::Error> {
        let now = Instant::now();
        if let Some(prev) = self.last_emit {
            if now.duration_since(prev) < self.min_interval {
                return Ok(());
            }
        }
        self.last_emit = Some(now);
        let mut sink = self.sink.lock().map_err(|e| format!("sink lock: {e}"))?;
        let session_id = format!("feed-{}-{}-{}", sink.source, event.symbol, sink.stamp);
        let stream_event = StreamEvent::Depth(DepthUpdate {
            symbol: event.symbol.clone(),
            bids: vec![PriceLevel {
                price: event.bid,
                qty: event.bid_qty,
            }],
            asks: vec![PriceLevel {
                price: event.ask,
                qty: event.ask_qty,
            }],
            update_id: Some(event.update_id),
        });
        if let Some(row) = TickRow::from_depth_event(
            &stream_event,
            &sink.venue,
            &sink.source,
            &session_id,
            now_ts_ms(),
        ) {
            sink.per_symbol_rows
                .entry(event.symbol)
                .or_default()
                .push(row.clone());
            sink.pending.push(row);
            if sink.pending.len() >= sink.flush_batch_size {
                sink.flush();
            }
        }
        Ok(())
    }

    async fn build<En>(
        _provider: En,
        symbols: &[impl AsRef<str>],
        sink: Self::Context,
    ) -> Result<(String, Self), Self::Error> {
        let symbol = symbols
            .first()
            .map(|s| s.as_ref().trim().to_ascii_uppercase())
            .ok_or_else(|| "empty symbol list in BookTickerFeederHandler::build".to_string())?;
        let min_interval = sink
            .lock()
            .map(|s| s.min_interval)
            .unwrap_or(Duration::from_millis(1000));
        Ok((
            symbol,
            Self {
                sink,
                last_emit: None,
                min_interval,
            },
        ))
    }
}

fn run_binance_spot_ws_feed(
    client: &ClickHouseTicks,
    config: &FeedConfig,
    symbols: &[String],
    report: &mut FeedReport,
) -> Result<(), String> {
    let ws_url = config
        .binance_base_url
        .as_deref()
        .unwrap_or(DEFAULT_BINANCE_SPOT_WS)
        .to_string();
    let duration_secs = config.duration_secs.max(1);
    let min_interval = Duration::from_millis(config.interval_ms.max(100));
    let stamp = now_ts_ms();

    let sink = Arc::new(Mutex::new(WsFeederSink {
        client: client.clone(),
        venue: config.source.venue().into(),
        source: config.source.as_str().into(),
        stamp,
        min_interval,
        flush_batch_size: 64,
        pending: Vec::with_capacity(64),
        per_symbol_rows: BTreeMap::new(),
        ticks_inserted: 0,
        flush_errors: 0,
    }));

    let endpoints = BinanceSpotBookTickerEndpoints::new(ws_url.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;
    let local = tokio::task::LocalSet::new();
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_timer = shutdown.clone();
    let sym_refs: Vec<&str> = symbols.iter().map(String::as_str).collect();
    let sink_for_stream = sink.clone();

    rt.block_on(local.run_until(async move {
        let timer = tokio::task::spawn_local(async move {
            tokio::time::sleep(Duration::from_secs(duration_secs)).await;
            shutdown_timer.store(true, Ordering::Relaxed);
        });
        let _ = tokio::time::timeout(
            Duration::from_secs(duration_secs + 5),
            MonitorMultiplexor::<BookTickerFeederHandler, ()>::stream(
                endpoints,
                sink_for_stream,
                &sym_refs,
                shutdown.as_ref(),
            ),
        )
        .await;
        timer.abort();
    }));

    let (ticks_inserted, flush_errors, per_symbol_rows) = {
        let mut guard = sink.lock().map_err(|e| format!("sink lock: {e}"))?;
        guard.flush();
        (
            guard.ticks_inserted,
            guard.flush_errors,
            std::mem::take(&mut guard.per_symbol_rows),
        )
    };
    report.ticks_inserted += ticks_inserted;
    report.poll_errors += flush_errors;
    for (sym, rows) in &per_symbol_rows {
        report.per_symbol_counts.insert(sym.clone(), rows.len());
    }
    if report.ticks_inserted == 0 {
        return Err(format!(
            "ws feeder collected 0 ticks from {ws_url} (flush_errors={flush_errors})"
        ));
    }
    for (sym, rows) in &per_symbol_rows {
        register_post_feed_slices(client, config, sym, rows, TAG_LIVE, report)?;
    }
    Ok(())
}

/// Parse a Binance `/depth` REST payload into the shared [`TickRow`].
pub fn parse_binance_depth_json(
    body: &str,
    symbol: &str,
    venue: &str,
    source: &str,
    session_id: &str,
    ts_ms: i64,
) -> Result<TickRow, String> {
    let parsed: BinanceDepthResponse =
        serde_json::from_str(body).map_err(|e| format!("binance depth json: {e}"))?;
    let bids: Vec<PriceLevel> = parsed
        .bids
        .into_iter()
        .map(|[price, qty]| PriceLevel { price, qty })
        .collect();
    let asks: Vec<PriceLevel> = parsed
        .asks
        .into_iter()
        .map(|[price, qty]| PriceLevel { price, qty })
        .collect();
    if bids.is_empty() || asks.is_empty() {
        return Err(format!("empty bids/asks for {symbol}"));
    }
    let event = StreamEvent::Depth(DepthUpdate {
        symbol: symbol.trim().to_ascii_uppercase(),
        bids,
        asks,
        update_id: Some(parsed.last_update_id),
    });
    TickRow::from_depth_event(&event, venue, source, session_id, ts_ms)
        .ok_or_else(|| format!("failed to extract features for {symbol}"))
}

/// Fetch one top-of-book depth tick from a Binance REST endpoint.
pub fn fetch_binance_depth_tick(
    base_url: &str,
    symbol: &str,
    venue: &str,
    source: &str,
    session_id: &str,
) -> Result<TickRow, String> {
    let sym = symbol.trim().to_ascii_uppercase();
    let url = format!(
        "{}/depth?symbol={}&limit=5",
        base_url.trim_end_matches('/'),
        sym
    );
    let resp = ureq::get(&url)
        .timeout(Duration::from_secs(5))
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?;
    let mut body = String::new();
    resp.into_reader()
        .read_to_string(&mut body)
        .map_err(|e| format!("read {url}: {e}"))?;
    parse_binance_depth_json(&body, &sym, venue, source, session_id, now_ts_ms())
}

/// Execute one feeder batch: collect ticks from `config.source`, write to
/// `trolly.ticks`, and register any requested or auto-detected tagged slices.
pub fn run_feed_once(client: &ClickHouseTicks, config: &FeedConfig) -> Result<FeedReport, String> {
    client.ensure_schema()?;
    let mut report = FeedReport {
        source: config.source.as_str().into(),
        ..Default::default()
    };

    let symbols: Vec<String> = if config.symbols.is_empty() {
        vec!["BTCUSDT".into()]
    } else {
        config
            .symbols
            .iter()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .collect()
    };

    match config.source {
        FeedSource::BinanceSpotWs => {
            run_binance_spot_ws_feed(client, config, &symbols, &mut report)?;
        }
        FeedSource::BinanceSpot | FeedSource::BinanceUsdm => {
            let base = config
                .binance_base_url
                .as_deref()
                .or_else(|| config.source.default_base_url())
                .ok_or_else(|| "missing Binance REST URL".to_string())?;
            let stamp = now_ts_ms();
            let mut per_symbol_rows: std::collections::BTreeMap<String, Vec<TickRow>> =
                std::collections::BTreeMap::new();
            let deadline = Instant::now() + Duration::from_secs(config.duration_secs.max(1));
            let interval = Duration::from_millis(config.interval_ms.max(100));

            loop {
                let tick_start = Instant::now();
                for sym in &symbols {
                    let session_id = format!("feed-{}-{sym}-{stamp}", config.source.as_str());
                    match fetch_binance_depth_tick(
                        base,
                        sym,
                        config.source.venue(),
                        config.source.as_str(),
                        &session_id,
                    ) {
                        Ok(row) => {
                            client.insert(std::slice::from_ref(&row))?;
                            report.ticks_inserted += 1;
                            per_symbol_rows.entry(sym.clone()).or_default().push(row);
                        }
                        Err(err) => {
                            report.poll_errors += 1;
                            eprintln!("warn: feeder poll failed for {sym}: {err}");
                        }
                    }
                }
                if Instant::now() >= deadline {
                    break;
                }
                let elapsed = tick_start.elapsed();
                if elapsed < interval {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    thread::sleep((interval - elapsed).min(remaining));
                }
            }

            if report.ticks_inserted == 0 {
                return Err(format!(
                    "feeder collected 0 ticks from {} (poll_errors={})",
                    base, report.poll_errors
                ));
            }

            for (sym, rows) in &per_symbol_rows {
                report.per_symbol_counts.insert(sym.clone(), rows.len());
                register_post_feed_slices(client, config, sym, rows, TAG_LIVE, &mut report)?;
            }
        }
        FeedSource::Sim => {
            let stamp = now_ts_ms();
            for sym in &symbols {
                let session_id = format!("feed-sim-{sym}-{stamp}");
                let mut sim_cfg = MicrostructureConfig::default();
                sim_cfg.symbol = sym.clone();
                sim_cfg.seed = (stamp as u64).wrapping_add(sym.len() as u64);
                let rows = ingest_sim_ticks(&sim_cfg, &session_id, config.sim_steps);
                let inserted = client.insert(&rows)?;
                report.ticks_inserted += inserted;
                *report.per_symbol_counts.entry(sym.clone()).or_insert(0) += inserted;
                register_post_feed_slices(client, config, sym, &rows, TAG_SIM, &mut report)?;
            }
        }
        FeedSource::BlackSwan => {
            let stamp = now_ts_ms();
            for sym in &symbols {
                for (idx, scenario) in BlackSwanScenario::all().into_iter().enumerate() {
                    let session_id = format!("feed-black-swan-{}-{sym}-{stamp}", scenario.as_tag());
                    let rows = generate_black_swan_ticks(
                        scenario,
                        sym,
                        &session_id,
                        config.sim_steps,
                        100.0,
                        0.5,
                        (stamp as u64).wrapping_add(idx as u64 * 17 + 1),
                    );
                    report.ticks_inserted += client.insert(&rows)?;
                    let start_ts = rows.first().map(|r| r.ts_ms).unwrap_or(0);
                    let end_ts = rows.last().map(|r| r.ts_ms).unwrap_or(0);
                    let mut tags = config.tags.clone();
                    tags.push(TAG_BLACK_SWAN.into());
                    tags.push(TAG_SIM.into());
                    tags.push(scenario.as_tag().into());
                    let slice_id = format!("black-swan-{}-{sym}-{stamp}", scenario.as_tag());
                    let slice = ReplaySlice::new(slice_id.clone(), sym)
                        .with_session(session_id)
                        .with_window(start_ts, end_ts)
                        .with_tags(tags)
                        .with_weight(config.weight.max(3.0))
                        .with_benchmark(config.is_benchmark)
                        .with_notes(if config.notes.is_empty() {
                            format!("synthetic {} stress slice", scenario.as_tag())
                        } else {
                            config.notes.clone()
                        });
                    client.insert_slice(&slice)?;
                    report.slices_registered.push(slice_id);
                }
            }
        }
    }

    if config.auto_live_benchmarks {
        report.live_benchmarks_promoted = tag_live_held_out_benchmarks(
            client,
            config.live_bench_max_calm,
            config.live_bench_max_volatile,
        )?;
    }

    Ok(report)
}

fn register_post_feed_slices(
    client: &ClickHouseTicks,
    config: &FeedConfig,
    symbol: &str,
    rows: &[TickRow],
    source_tag: &str,
    report: &mut FeedReport,
) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let session_id = rows[0].session_id.clone();
    let start_ts = rows.first().map(|r| r.ts_ms).unwrap_or(0);
    let end_ts = rows.last().map(|r| r.ts_ms).unwrap_or(0);

    let anomaly = if config.auto_tag_black_swan {
        detect_black_swan_anomaly(
            rows,
            config.black_swan_return_bps,
            config.black_swan_spread_bps,
        )
    } else {
        None
    };

    let should_register = !config.tags.is_empty()
        || config.is_benchmark
        || anomaly.is_some()
        || config.auto_live_benchmarks;
    if !should_register {
        return Ok(());
    }

    let mut tags = config.tags.clone();
    tags.push(source_tag.into());
    let mut weight = config.weight;
    let mut notes = config.notes.clone();
    if let Some(det) = &anomaly {
        tags.push(TAG_BLACK_SWAN.into());
        weight = weight.max(3.0);
        if notes.is_empty() {
            notes = format!("auto-tagged black-swan ({})", det.reason);
        }
    }
    tags = normalize_tags(tags);
    let slice_id = if anomaly.is_some() {
        format!("auto-bs-{symbol}-{start_ts}")
    } else {
        format!("slice-{symbol}-{start_ts}")
    };
    let slice = ReplaySlice::new(slice_id.clone(), symbol)
        .with_session(session_id)
        .with_window(start_ts, end_ts)
        .with_tags(tags)
        .with_weight(weight)
        .with_benchmark(config.is_benchmark)
        .with_notes(notes);
    client.insert_slice(&slice)?;
    report.slices_registered.push(slice_id.clone());
    if anomaly.is_some() {
        report.auto_tagged_black_swan.push(slice_id);
    }
    Ok(())
}

/// Idempotently seed baseline black-swan training slices, evolve benchmarks, and
/// a disjoint frozen holdout set (different RNG seeds, pre-tagged
/// `benchmark-holdout`) in ClickHouse so the GPU replay buffer has stress
/// coverage out of the box. Frozen holdout tapes are never used for
/// `best.safetensors` selection or SIM edits.
pub fn seed_default_black_swan_slices(
    client: &ClickHouseTicks,
    symbol: &str,
) -> Result<SeedReport, String> {
    client.ensure_schema()?;
    let sym = symbol.trim().to_ascii_uppercase();
    let sym = if sym.is_empty() {
        "SYNTHUSDT".to_string()
    } else {
        sym
    };
    let mut report = SeedReport::default();

    struct SeedSpec {
        slice_id: String,
        scenario: Option<BlackSwanScenario>,
        seed: u64,
        steps: usize,
        tags: Vec<String>,
        weight: f64,
        is_benchmark: bool,
        notes: String,
    }

    let specs = vec![
        SeedSpec {
            slice_id: format!("black-swan-flash-crash-train-{sym}"),
            scenario: Some(BlackSwanScenario::FlashCrash),
            seed: 9001,
            steps: 128,
            tags: vec![TAG_BLACK_SWAN.into(), "flash-crash".into(), TAG_SIM.into()],
            weight: 3.0,
            is_benchmark: false,
            notes: "seeded flash-crash black-swan training slice".into(),
        },
        SeedSpec {
            slice_id: format!("black-swan-liquidity-freeze-train-{sym}"),
            scenario: Some(BlackSwanScenario::LiquidityFreeze),
            seed: 9002,
            steps: 128,
            tags: vec![
                TAG_BLACK_SWAN.into(),
                "liquidity-freeze".into(),
                TAG_SIM.into(),
            ],
            weight: 3.0,
            is_benchmark: false,
            notes: "seeded liquidity-freeze black-swan training slice".into(),
        },
        SeedSpec {
            slice_id: format!("black-swan-melt-up-squeeze-train-{sym}"),
            scenario: Some(BlackSwanScenario::MeltUpSqueeze),
            seed: 9003,
            steps: 128,
            tags: vec![
                TAG_BLACK_SWAN.into(),
                "melt-up-squeeze".into(),
                TAG_SIM.into(),
            ],
            weight: 3.0,
            is_benchmark: false,
            notes: "seeded melt-up short-squeeze black-swan training slice".into(),
        },
        SeedSpec {
            slice_id: format!("bench-normal-baseline-{sym}"),
            scenario: None,
            seed: 7001,
            steps: 128,
            tags: vec![TAG_BENCHMARK.into(), "normal".into(), TAG_SIM.into()],
            weight: 1.0,
            is_benchmark: true,
            notes: "held-out normal microstructure benchmark slice".into(),
        },
        SeedSpec {
            slice_id: format!("bench-black-swan-flash-crash-{sym}"),
            scenario: Some(BlackSwanScenario::FlashCrash),
            seed: 7002,
            steps: 128,
            tags: vec![
                TAG_BENCHMARK.into(),
                TAG_BLACK_SWAN.into(),
                "flash-crash".into(),
                TAG_SIM.into(),
            ],
            weight: 1.0,
            is_benchmark: true,
            notes: "held-out flash-crash black-swan benchmark slice".into(),
        },
        SeedSpec {
            slice_id: format!("bench-black-swan-liquidity-freeze-{sym}"),
            scenario: Some(BlackSwanScenario::LiquidityFreeze),
            seed: 7003,
            steps: 128,
            tags: vec![
                TAG_BENCHMARK.into(),
                TAG_BLACK_SWAN.into(),
                "liquidity-freeze".into(),
                TAG_SIM.into(),
            ],
            weight: 1.0,
            is_benchmark: true,
            notes: "held-out liquidity-freeze black-swan benchmark slice".into(),
        },
        SeedSpec {
            slice_id: format!("bench-black-swan-melt-up-squeeze-{sym}"),
            scenario: Some(BlackSwanScenario::MeltUpSqueeze),
            seed: 7004,
            steps: 128,
            tags: vec![
                TAG_BENCHMARK.into(),
                TAG_BLACK_SWAN.into(),
                "melt-up-squeeze".into(),
                TAG_SIM.into(),
            ],
            weight: 1.0,
            is_benchmark: true,
            notes: "held-out melt-up short-squeeze black-swan benchmark slice".into(),
        },
        SeedSpec {
            slice_id: format!("bench-normal-baseline-holdout-{sym}"),
            scenario: None,
            seed: 8001,
            steps: 128,
            tags: vec![
                TAG_BENCHMARK.into(),
                TAG_BENCHMARK_HOLDOUT.into(),
                "normal".into(),
                TAG_SIM.into(),
            ],
            weight: 1.0,
            is_benchmark: true,
            notes: "frozen holdout normal microstructure benchmark slice (never used for best.safetensors / SIM edits)".into(),
        },
        SeedSpec {
            slice_id: format!("bench-black-swan-flash-crash-holdout-{sym}"),
            scenario: Some(BlackSwanScenario::FlashCrash),
            seed: 8002,
            steps: 128,
            tags: vec![
                TAG_BENCHMARK.into(),
                TAG_BENCHMARK_HOLDOUT.into(),
                TAG_BLACK_SWAN.into(),
                "flash-crash".into(),
                TAG_SIM.into(),
            ],
            weight: 1.0,
            is_benchmark: true,
            notes: "frozen holdout flash-crash black-swan benchmark slice (never used for best.safetensors / SIM edits)".into(),
        },
        SeedSpec {
            slice_id: format!("bench-black-swan-liquidity-freeze-holdout-{sym}"),
            scenario: Some(BlackSwanScenario::LiquidityFreeze),
            seed: 8003,
            steps: 128,
            tags: vec![
                TAG_BENCHMARK.into(),
                TAG_BENCHMARK_HOLDOUT.into(),
                TAG_BLACK_SWAN.into(),
                "liquidity-freeze".into(),
                TAG_SIM.into(),
            ],
            weight: 1.0,
            is_benchmark: true,
            notes: "frozen holdout liquidity-freeze black-swan benchmark slice (never used for best.safetensors / SIM edits)".into(),
        },
        SeedSpec {
            slice_id: format!("bench-black-swan-melt-up-squeeze-holdout-{sym}"),
            scenario: Some(BlackSwanScenario::MeltUpSqueeze),
            seed: 8004,
            steps: 128,
            tags: vec![
                TAG_BENCHMARK.into(),
                TAG_BENCHMARK_HOLDOUT.into(),
                TAG_BLACK_SWAN.into(),
                "melt-up-squeeze".into(),
                TAG_SIM.into(),
            ],
            weight: 1.0,
            is_benchmark: true,
            notes: "frozen holdout melt-up short-squeeze black-swan benchmark slice (never used for best.safetensors / SIM edits)".into(),
        },
    ];

    for spec in specs {
        if client.get_slice(&spec.slice_id)?.is_some() {
            report.slices_existing.push(spec.slice_id);
            continue;
        }
        let session_id = format!("seed-{}", spec.slice_id);
        let rows = match spec.scenario {
            Some(scenario) => generate_black_swan_ticks(
                scenario,
                &sym,
                &session_id,
                spec.steps,
                100.0,
                0.5,
                spec.seed,
            ),
            None => {
                let mut cfg = MicrostructureConfig::default();
                cfg.symbol = sym.clone();
                cfg.seed = spec.seed;
                cfg.resample_episode_seeds = false;
                ingest_sim_ticks(&cfg, &session_id, spec.steps)
            }
        };
        report.ticks_inserted += client.insert(&rows)?;
        let start_ts = rows.first().map(|r| r.ts_ms).unwrap_or(0);
        let end_ts = rows.last().map(|r| r.ts_ms).unwrap_or(0);
        let slice = ReplaySlice::new(spec.slice_id.clone(), &sym)
            .with_session(session_id)
            .with_window(start_ts, end_ts)
            .with_tags(spec.tags)
            .with_weight(spec.weight)
            .with_benchmark(spec.is_benchmark)
            .with_notes(spec.notes);
        client.insert_slice(&slice)?;
        report.slices_created.push(spec.slice_id);
    }

    Ok(report)
}

/// Load live ClickHouse slices into an in-memory buffer, promote representative
/// calm/volatile held-out benches, and upsert matching [`ReplaySlice`] rows.
///
/// Unit tests should call [`promote_live_held_out_benchmarks`] on an in-memory
/// buffer instead of this helper (no live ClickHouse required).
pub fn tag_live_held_out_benchmarks(
    client: &ClickHouseTicks,
    max_calm: usize,
    max_volatile: usize,
) -> Result<Vec<String>, String> {
    tag_live_held_out_benchmarks_with_extra(client, Vec::new(), max_calm, max_volatile)
}

/// Same as [`tag_live_held_out_benchmarks`], merging additional in-memory tapes
/// (e.g. a just-fed live window) into the candidate pool before promoting.
pub fn tag_live_held_out_benchmarks_with_extra(
    client: &ClickHouseTicks,
    extra: Vec<TaggedTickSlice>,
    max_calm: usize,
    max_volatile: usize,
) -> Result<Vec<String>, String> {
    client.ensure_schema()?;
    let mut buf = TickSliceReplayBuffer::new(SliceSamplingPolicy::default());
    for def in client.list_slices(None, &[], false)? {
        let rows = match client.query_slice_ticks(&def, 8192) {
            Ok(rows) => rows,
            Err(_) => continue,
        };
        if rows.len() < 2 {
            continue;
        }
        buf.push(
            TaggedTickSlice::new(
                def.slice_id.clone(),
                def.symbol.clone(),
                TickTape::new(rows),
            )
            .with_tags(def.tags.clone())
            .with_weight(def.weight)
            .with_benchmark(def.is_benchmark_slice())
            .with_notes(def.notes.clone()),
        );
    }
    for slice in extra {
        buf.push(slice);
    }
    let promoted = promote_live_held_out_benchmarks(&mut buf, max_calm, max_volatile);
    for id in &promoted {
        let Some(slice) = buf.slices().iter().find(|s| s.slice_id == *id) else {
            continue;
        };
        client.insert_slice(&replay_slice_from_tagged(slice))?;
    }
    Ok(promoted)
}

/// Tag a slice in ClickHouse, verifying that matching ticks exist unless `allow_empty`.
pub fn tag_slice(
    client: &ClickHouseTicks,
    slice: &ReplaySlice,
    allow_empty: bool,
) -> Result<usize, String> {
    client.ensure_schema()?;
    slice.validate()?;
    let rows = client.query_slice_ticks(slice, 0)?;
    if rows.is_empty() && !allow_empty {
        return Err(format!(
            "slice '{}' matched 0 ticks in {}.{} (pass --allow-empty to tag anyway)",
            slice.slice_id, client.database, client.table
        ));
    }
    client.insert_slice(slice)?;
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[test]
    fn parse_binance_depth_json_builds_tick_row() {
        let body = r#"{
            "lastUpdateId": 4242,
            "bids": [["65000.50", "1.25"], ["65000.00", "2.00"]],
            "asks": [["65001.50", "0.75"], ["65002.00", "1.50"]]
        }"#;
        let row = parse_binance_depth_json(
            body,
            "btcusdt",
            "binance-spot",
            "binance-spot",
            "sess-live",
            1_700_000_000_000,
        )
        .unwrap();
        assert_eq!(row.symbol, "BTCUSDT");
        assert_eq!(row.update_id, 4242);
        assert!((row.bid - 65000.5).abs() < 1e-4);
        assert!((row.ask - 65001.5).abs() < 1e-4);
        assert!((row.mid - 65001.0).abs() < 1e-4);
        assert!((row.spread - 1.0).abs() < 1e-4);
    }

    #[test]
    fn feed_source_parses_aliases() {
        assert_eq!(
            FeedSource::parse("binance-spot"),
            Some(FeedSource::BinanceSpot)
        );
        assert_eq!(
            FeedSource::parse("binance-spot-ws"),
            Some(FeedSource::BinanceSpotWs)
        );
        assert_eq!(FeedSource::parse("ws"), Some(FeedSource::BinanceSpotWs));
        assert_eq!(FeedSource::parse("usdm"), Some(FeedSource::BinanceUsdm));
        assert_eq!(FeedSource::parse("sim"), Some(FeedSource::Sim));
        assert_eq!(FeedSource::parse("black-swan"), Some(FeedSource::BlackSwan));
        assert_eq!(FeedSource::parse("unknown"), None);
    }

    #[test]
    fn parse_binance_book_ticker_and_multiplexor_route_multiple_pairs() {
        let btc_msg =
            r#"{"u":101,"s":"BTCUSDT","b":"47850.10","B":"1.2","a":"47850.20","A":"0.8"}"#;
        let pepe_msg = r#"{"stream":"pepeusdt@bookTicker","data":{"u":202,"s":"PEPEUSDT","b":"0.00000354","B":"5000000","a":"0.00000355","A":"4000000"}}"#;
        let ack_msg = r#"{"result":null,"id":1}"#;

        let btc =
            parse_binance_book_ticker_json(btc_msg, "binance-spot", "binance-spot-ws", "s1", 1)
                .unwrap()
                .expect("btc row");
        assert_eq!(btc.symbol, "BTCUSDT");
        assert!((btc.bid - 47850.10).abs() < 1e-9);
        assert!((btc.spread - 0.10).abs() < 1e-9);

        let pepe =
            parse_binance_book_ticker_json(pepe_msg, "binance-spot", "binance-spot-ws", "s2", 2)
                .unwrap()
                .expect("pepe row");
        assert_eq!(pepe.symbol, "PEPEUSDT");
        assert!((pepe.bid - 0.00000354).abs() < 1e-12);
        assert!((pepe.spread - 0.00000001).abs() < 1e-12);

        assert!(parse_binance_book_ticker_json(
            ack_msg,
            "binance-spot",
            "binance-spot-ws",
            "s3",
            3
        )
        .unwrap()
        .is_none());

        // Verify MonitorMultiplexor fans bookTicker frames to per-symbol handlers.
        let sink = Arc::new(Mutex::new(WsFeederSink {
            client: ClickHouseTicks {
                url: "http://127.0.0.1:1".into(),
                database: "trolly".into(),
                table: "ticks".into(),
            },
            venue: "binance-spot".into(),
            source: "binance-spot-ws".into(),
            stamp: 123,
            min_interval: Duration::from_millis(0),
            flush_batch_size: 100,
            pending: Vec::new(),
            per_symbol_rows: BTreeMap::new(),
            ticks_inserted: 0,
            flush_errors: 0,
        }));
        let mut writers = std::collections::HashMap::new();
        for sym in ["BTCUSDT", "PEPEUSDT"] {
            writers.insert(
                sym.to_string(),
                BookTickerFeederHandler {
                    sink: sink.clone(),
                    last_emit: None,
                    min_interval: Duration::from_millis(0),
                },
            );
        }
        let mut mux = MonitorMultiplexor::<BookTickerFeederHandler, ()>::from_writers(writers);
        mux.ingest_message(Message::Text(ack_msg.into()));
        mux.ingest_message(Message::Text(btc_msg.into()));
        mux.ingest_message(Message::Text(pepe_msg.into()));

        let guard = sink.lock().unwrap();
        assert_eq!(guard.pending.len(), 2);
        assert_eq!(guard.per_symbol_rows.get("BTCUSDT").map(Vec::len), Some(1));
        assert_eq!(guard.per_symbol_rows.get("PEPEUSDT").map(Vec::len), Some(1));

        let endpoints = BinanceSpotBookTickerEndpoints::new(DEFAULT_BINANCE_SPOT_WS);
        let subs = endpoints.ws_subscriptions(DEFAULT_MARKET_BASKET_SYMBOLS.iter());
        assert_eq!(subs.len(), 1);
        assert!(subs[0].contains("usdcusdt@bookTicker"));
        assert!(subs[0].contains("pepeusdt@bookTicker"));
        assert!(subs[0].contains("paxgusdt@bookTicker"));
    }

    #[test]
    fn mock_binance_feed_inserts_ticks_and_auto_tags_black_swan() {
        let binance_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let binance_addr = binance_listener.local_addr().unwrap();
        let binance_thread = thread::spawn(move || {
            let responses = [
                r#"{"lastUpdateId":1,"bids":[["100.0","1.0"]],"asks":[["100.2","1.0"]]}"#,
                r#"{"lastUpdateId":2,"bids":[["88.0","0.2"]],"asks":[["92.0","0.2"]]}"#,
            ];
            for body in responses {
                if let Ok((mut stream, _)) = binance_listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let ch_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ch_addr = ch_listener.local_addr().unwrap();
        let recorded_sqls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = recorded_sqls.clone();

        let ch_thread = thread::spawn(move || {
            // Expect schema DDL (3) + tick inserts (>=1) + slice insert (1).
            ch_listener.set_nonblocking(false).unwrap();
            for _ in 0..8 {
                let (mut stream, _) = match ch_listener.accept() {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let is_slice_insert = req.contains("replay_slices");
                recorded_clone.lock().unwrap().push(req);
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
                if is_slice_insert && recorded_clone.lock().unwrap().len() >= 5 {
                    break;
                }
            }
        });

        let ch = ClickHouseTicks {
            url: format!("http://{ch_addr}"),
            database: "trolly".into(),
            table: "ticks".into(),
        };
        let cfg = FeedConfig {
            source: FeedSource::BinanceSpot,
            symbols: vec!["BTCUSDT".into()],
            duration_secs: 1,
            interval_ms: 200,
            auto_tag_black_swan: true,
            black_swan_return_bps: 300.0,
            black_swan_spread_bps: 50.0,
            binance_base_url: Some(format!("http://{binance_addr}/api/v3")),
            ..Default::default()
        };
        let report = run_feed_once(&ch, &cfg).unwrap();
        assert!(report.ticks_inserted >= 2);
        assert_eq!(report.auto_tagged_black_swan.len(), 1);
        assert!(report.auto_tagged_black_swan[0].starts_with("auto-bs-BTCUSDT-"));

        let _ = binance_thread.join();
        let _ = ch_thread.join();
        let reqs = recorded_sqls.lock().unwrap();
        assert!(reqs.iter().any(|r| r.contains("replay_slices")));
    }
}
