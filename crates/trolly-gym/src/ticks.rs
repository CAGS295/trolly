//! Shared tick schema for ClickHouse ingest and training-tape construction.
//!
//! Advertise and fulfill use the same [`TickRow`]: insert, query, and
//! [`TickRow::to_stream_event`] / [`features_from_event`] must stay aligned
//! with [`crate::observation::depth_features`].

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use trolly_strategy::{DepthUpdate, PriceLevel, StreamEvent};

use crate::observation::{features_from_event, FeatureVector};

/// Default local HTTP endpoint (docker-compose in `clickhouse/`).
pub const DEFAULT_CLICKHOUSE_URL: &str = "http://127.0.0.1:8123";
pub const DEFAULT_DATABASE: &str = "trolly";
pub const DEFAULT_TABLE: &str = "ticks";
pub const DEFAULT_SLICES_TABLE: &str = "replay_slices";

/// Well-known slice tags for replay weighting and benchmark evaluation.
pub const TAG_BLACK_SWAN: &str = "black-swan";
pub const TAG_BENCHMARK: &str = "benchmark";
/// Benchmark partition used for checkpoint selection (`best.safetensors`) and iterative SIM edits.
pub const TAG_BENCHMARK_EVOLVE: &str = "benchmark-evolve";
/// Frozen benchmark partition evaluated at run end ONLY (never used to select checkpoints).
pub const TAG_BENCHMARK_HOLDOUT: &str = "benchmark-holdout";
pub const TAG_LIVE: &str = "live";
pub const TAG_SIM: &str = "sim";
pub const TAG_RECENT: &str = "recent";
pub const TAG_CALM: &str = "calm";
pub const TAG_VOLATILE: &str = "volatile";

/// Normalize slice tags: trim, lowercase, drop empties, sort, deduplicate.
pub fn normalize_tags<I, S>(tags: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out: Vec<String> = tags
        .into_iter()
        .map(|s| s.as_ref().trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Parse a comma-separated tag list into normalized tags.
pub fn parse_tag_list(raw: &str) -> Vec<String> {
    normalize_tags(raw.split(','))
}

fn default_slice_weight() -> f64 {
    1.0
}

/// Metadata tagging a slice of `trolly.ticks` for replay sampling or benchmarking.
///
/// Columns match `clickhouse/init.sql` (`trolly.replay_slices`). A slice can
/// reference ticks by `session_id`, by `[start_ts_ms, end_ts_ms]` for `symbol`,
/// or both. Tagging slices (e.g. `black-swan`, `flash-crash`, `benchmark`) lets
/// the replay buffer oversample tail events during training and run repeatable
/// benchmark evaluations without rewriting historical tick rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySlice {
    pub slice_id: String,
    pub symbol: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default, deserialize_with = "de_i64_flex")]
    pub start_ts_ms: i64,
    #[serde(default, deserialize_with = "de_i64_flex")]
    pub end_ts_ms: i64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_slice_weight")]
    pub weight: f64,
    #[serde(default, deserialize_with = "de_u8_flex")]
    pub is_benchmark: u8,
    #[serde(default)]
    pub notes: String,
    #[serde(default, deserialize_with = "de_i64_flex")]
    pub created_at_ms: i64,
}

impl ReplaySlice {
    pub fn new(slice_id: impl Into<String>, symbol: impl Into<String>) -> Self {
        Self {
            slice_id: slice_id.into(),
            symbol: symbol.into().trim().to_ascii_uppercase(),
            session_id: String::new(),
            start_ts_ms: 0,
            end_ts_ms: 0,
            tags: Vec::new(),
            weight: 1.0,
            is_benchmark: 0,
            notes: String::new(),
            created_at_ms: now_ts_ms(),
        }
    }

    pub fn with_session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = session_id.into();
        self
    }

    pub fn with_window(mut self, start_ts_ms: i64, end_ts_ms: i64) -> Self {
        self.start_ts_ms = start_ts_ms;
        self.end_ts_ms = end_ts_ms;
        self
    }

    pub fn with_tags<I, S>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.tags = normalize_tags(tags);
        if self.has_tag(TAG_BENCHMARK) {
            self.is_benchmark = 1;
        }
        self
    }

    pub fn with_weight(mut self, weight: f64) -> Self {
        self.weight = if weight.is_finite() && weight > 0.0 {
            weight
        } else {
            1.0
        };
        self
    }

    pub fn with_benchmark(mut self, is_benchmark: bool) -> Self {
        self.is_benchmark = u8::from(is_benchmark);
        if is_benchmark && !self.has_tag(TAG_BENCHMARK) {
            self.tags.push(TAG_BENCHMARK.into());
            self.tags = normalize_tags(&self.tags);
        }
        self
    }

    pub fn with_notes(mut self, notes: impl Into<String>) -> Self {
        self.notes = notes.into();
        self
    }

    pub fn has_tag(&self, tag: &str) -> bool {
        let needle = tag.trim().to_ascii_lowercase();
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(&needle))
    }

    pub fn has_any_tag(&self, tags: &[String]) -> bool {
        tags.iter().any(|t| self.has_tag(t))
    }

    pub fn is_benchmark_slice(&self) -> bool {
        self.is_benchmark != 0 || self.has_tag(TAG_BENCHMARK)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.slice_id.trim().is_empty() {
            return Err("slice_id must not be empty".into());
        }
        if self.symbol.trim().is_empty() {
            return Err("symbol must not be empty".into());
        }
        let has_session = !self.session_id.trim().is_empty();
        let has_window = self.start_ts_ms > 0 || self.end_ts_ms > 0;
        if !has_session && !has_window {
            return Err(
                "slice must specify session_id or a [start_ts_ms, end_ts_ms] time window".into(),
            );
        }
        if has_window && self.end_ts_ms > 0 && self.end_ts_ms < self.start_ts_ms {
            return Err(format!(
                "end_ts_ms ({}) must be >= start_ts_ms ({})",
                self.end_ts_ms, self.start_ts_ms
            ));
        }
        if !self.weight.is_finite() || self.weight <= 0.0 {
            return Err(format!(
                "weight must be positive and finite, got {}",
                self.weight
            ));
        }
        Ok(())
    }
}

fn de_u8_flex<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    use serde::de::{self, Visitor};
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = u8;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("u8, bool, or numeric string")
        }
        fn visit_bool<E: de::Error>(self, v: bool) -> Result<u8, E> {
            Ok(u8::from(v))
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u8, E> {
            Ok(v.min(u8::MAX as u64) as u8)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<u8, E> {
            Ok(v.clamp(0, u8::MAX as i64) as u8)
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<u8, E> {
            match v.trim().to_ascii_lowercase().as_str() {
                "true" => Ok(1),
                "false" => Ok(0),
                other => other.parse().map_err(E::custom),
            }
        }
    }
    d.deserialize_any(V)
}

/// One book/trade tick. Columns match `clickhouse/init.sql`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TickRow {
    #[serde(deserialize_with = "de_i64_flex")]
    pub ts_ms: i64,
    pub venue: String,
    pub symbol: String,
    pub event_kind: String,
    pub side: String,
    pub price: f64,
    pub size: f64,
    pub bid: f64,
    pub ask: f64,
    pub bid_qty: f64,
    pub ask_qty: f64,
    pub mid: f64,
    pub spread: f64,
    #[serde(deserialize_with = "de_u64_flex")]
    pub update_id: u64,
    pub source: String,
    pub session_id: String,
}

fn de_i64_flex<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    use serde::de::{self, Visitor};
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = i64;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("i64 or numeric string")
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<i64, E> {
            Ok(v)
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<i64, E> {
            Ok(v as i64)
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<i64, E> {
            v.parse().map_err(E::custom)
        }
    }
    d.deserialize_any(V)
}

fn de_u64_flex<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    use serde::de::{self, Visitor};
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = u64;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("u64 or numeric string")
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<u64, E> {
            Ok(v as u64)
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<u64, E> {
            v.parse().map_err(E::custom)
        }
    }
    d.deserialize_any(V)
}

impl TickRow {
    /// Build from a depth event using full `f64` precision for top-of-book
    /// prices and quantities so sub-cent ($0.0001) and high-price ($100,000+)
    /// pairs retain exact bid/ask/spread values.
    pub fn from_depth_event(
        event: &StreamEvent,
        venue: &str,
        source: &str,
        session_id: &str,
        ts_ms: i64,
    ) -> Option<Self> {
        let StreamEvent::Depth(depth) = event else {
            return None;
        };
        let (bid, bid_qty) = depth
            .bids
            .first()
            .map(|l| {
                (
                    l.price.parse::<f64>().unwrap_or(0.0),
                    l.qty.parse::<f64>().unwrap_or(0.0),
                )
            })
            .unwrap_or((0.0, 0.0));
        let (ask, ask_qty) = depth
            .asks
            .first()
            .map(|l| {
                (
                    l.price.parse::<f64>().unwrap_or(0.0),
                    l.qty.parse::<f64>().unwrap_or(0.0),
                )
            })
            .unwrap_or((0.0, 0.0));
        let spread = if bid > 0.0 && ask > 0.0 {
            ask - bid
        } else {
            0.0
        };
        let mid = if bid > 0.0 && ask > 0.0 {
            (bid + ask) / 2.0
        } else {
            0.0
        };
        let update_id = depth.update_id.unwrap_or(0);
        Some(Self {
            ts_ms,
            venue: venue.into(),
            symbol: depth.symbol.clone(),
            event_kind: "depth".into(),
            side: "book".into(),
            price: mid,
            size: bid_qty + ask_qty,
            bid,
            ask,
            bid_qty,
            ask_qty,
            mid,
            spread,
            update_id,
            source: source.into(),
            session_id: session_id.into(),
        })
    }

    /// Rebuild the stream event the gym feature extractor already understands.
    ///
    /// Uses full float formatting so sub-cent pairs (e.g. $0.00012345) are not
    /// truncated to four decimal places.
    pub fn to_stream_event(&self) -> StreamEvent {
        StreamEvent::Depth(DepthUpdate {
            symbol: self.symbol.clone(),
            bids: vec![PriceLevel {
                price: format!("{}", self.bid),
                qty: format!("{}", self.bid_qty),
            }],
            asks: vec![PriceLevel {
                price: format!("{}", self.ask),
                qty: format!("{}", self.ask_qty),
            }],
            update_id: Some(self.update_id),
        })
    }

    /// Features via [`features_from_event`] — same path as live `Env` ingest.
    pub fn to_features(&self) -> Option<FeatureVector> {
        features_from_event(&self.to_stream_event())
    }
}

/// Ordered mid/book path reconstructed from stored ticks (training tape).
#[derive(Debug, Clone, Default)]
pub struct TickTape {
    pub rows: Vec<TickRow>,
    idx: usize,
}

impl TickTape {
    pub fn new(rows: Vec<TickRow>) -> Self {
        Self { rows, idx: 0 }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn reset(&mut self) {
        self.idx = 0;
    }

    pub fn next(&mut self) -> Option<TickRow> {
        let row = self.rows.get(self.idx).cloned()?;
        self.idx += 1;
        Some(row)
    }

    pub fn remaining(&self) -> usize {
        self.rows.len().saturating_sub(self.idx)
    }

    /// SHA-256 of the session window (fingerprint data-window join).
    pub fn window_hash(&self) -> String {
        crate::fingerprint::hash_bytes(&tick_window_bytes(&self.rows))
    }
}

fn tick_window_bytes(rows: &[TickRow]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in rows {
        out.extend_from_slice(row.session_id.as_bytes());
        out.extend_from_slice(&row.ts_ms.to_le_bytes());
        out.extend_from_slice(row.symbol.as_bytes());
        out.extend_from_slice(&row.mid.to_le_bytes());
        out.extend_from_slice(&row.bid.to_le_bytes());
        out.extend_from_slice(&row.ask.to_le_bytes());
        out.extend_from_slice(&row.update_id.to_le_bytes());
    }
    out
}

pub fn now_ts_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// HTTP ClickHouse client (JSONEachRow). Same schema for insert and select.
#[derive(Debug, Clone)]
pub struct ClickHouseTicks {
    pub url: String,
    pub database: String,
    pub table: String,
}

impl Default for ClickHouseTicks {
    fn default() -> Self {
        Self {
            url: std::env::var("TROLLY_CLICKHOUSE_URL")
                .unwrap_or_else(|_| DEFAULT_CLICKHOUSE_URL.into()),
            database: DEFAULT_DATABASE.into(),
            table: DEFAULT_TABLE.into(),
        }
    }
}

impl ClickHouseTicks {
    pub fn ping(&self) -> Result<(), String> {
        let body = http_get(&format!("{}/ping", self.url.trim_end_matches('/')))?;
        if body.trim() == "Ok." || body.contains("Ok") {
            Ok(())
        } else {
            Err(format!("unexpected ping body: {body}"))
        }
    }

    pub fn ensure_schema(&self) -> Result<(), String> {
        self.query(&format!("CREATE DATABASE IF NOT EXISTS {}", self.database))?;
        self.query(&format!(
            "CREATE TABLE IF NOT EXISTS {}.{} (
                ts_ms Int64,
                venue LowCardinality(String),
                symbol LowCardinality(String),
                event_kind LowCardinality(String),
                side LowCardinality(String),
                price Float64,
                size Float64,
                bid Float64,
                ask Float64,
                bid_qty Float64,
                ask_qty Float64,
                mid Float64,
                spread Float64,
                update_id UInt64,
                source LowCardinality(String),
                session_id String
            ) ENGINE = MergeTree
            ORDER BY (symbol, ts_ms, session_id)",
            self.database, self.table
        ))?;
        self.query(&format!(
            "CREATE TABLE IF NOT EXISTS {}.{} (
                slice_id String,
                symbol LowCardinality(String),
                session_id String,
                start_ts_ms Int64,
                end_ts_ms Int64,
                tags Array(LowCardinality(String)),
                weight Float64,
                is_benchmark UInt8,
                notes String,
                created_at_ms Int64
            ) ENGINE = ReplacingMergeTree(created_at_ms)
            ORDER BY (slice_id)",
            self.database, DEFAULT_SLICES_TABLE
        ))?;
        Ok(())
    }

    pub fn insert(&self, rows: &[TickRow]) -> Result<usize, String> {
        if rows.is_empty() {
            return Ok(0);
        }
        let mut body = String::new();
        for row in rows {
            body.push_str(&serde_json::to_string(row).map_err(|e| e.to_string())?);
            body.push('\n');
        }
        let q = format!(
            "INSERT INTO {}.{} FORMAT JSONEachRow",
            self.database, self.table
        );
        http_post_query(&self.url, &q, &body)?;
        Ok(rows.len())
    }

    pub fn query_session(&self, session_id: &str) -> Result<Vec<TickRow>, String> {
        let q = format!(
            "SELECT ts_ms, venue, symbol, event_kind, side, price, size, bid, ask, \
             bid_qty, ask_qty, mid, spread, update_id, source, session_id \
             FROM {}.{} WHERE session_id = '{}' ORDER BY ts_ms ASC FORMAT JSONEachRow",
            self.database,
            self.table,
            sql_escape(session_id)
        );
        parse_json_each_row(&self.query(&q)?)
    }

    pub fn query_recent(&self, symbol: &str, limit: usize) -> Result<Vec<TickRow>, String> {
        self.query_recent_ticks(Some(symbol), limit)
    }

    /// Query the most recent ticks, optionally filtered by `symbol`, returned oldest-first.
    pub fn query_recent_ticks(
        &self,
        symbol: Option<&str>,
        limit: usize,
    ) -> Result<Vec<TickRow>, String> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let where_clause = match symbol.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sym) => format!("WHERE symbol = '{}'", sql_escape(&sym.to_ascii_uppercase())),
            None => String::new(),
        };
        let q = format!(
            "SELECT ts_ms, venue, symbol, event_kind, side, price, size, bid, ask, \
             bid_qty, ask_qty, mid, spread, update_id, source, session_id \
             FROM {}.{} {where_clause} ORDER BY ts_ms DESC LIMIT {} FORMAT JSONEachRow",
            self.database, self.table, limit
        );
        let mut rows = parse_json_each_row(&self.query(&q)?)?;
        rows.reverse();
        Ok(rows)
    }

    /// Query ticks in an inclusive `[start_ts_ms, end_ts_ms]` window for `symbol`.
    pub fn query_window(
        &self,
        symbol: &str,
        start_ts_ms: i64,
        end_ts_ms: i64,
        limit: usize,
    ) -> Result<Vec<TickRow>, String> {
        let mut clauses = vec![format!(
            "symbol = '{}'",
            sql_escape(&symbol.trim().to_ascii_uppercase())
        )];
        if start_ts_ms > 0 {
            clauses.push(format!("ts_ms >= {start_ts_ms}"));
        }
        if end_ts_ms > 0 {
            clauses.push(format!("ts_ms <= {end_ts_ms}"));
        }
        let limit_clause = if limit > 0 {
            format!(" LIMIT {limit}")
        } else {
            String::new()
        };
        let q = format!(
            "SELECT ts_ms, venue, symbol, event_kind, side, price, size, bid, ask, \
             bid_qty, ask_qty, mid, spread, update_id, source, session_id \
             FROM {}.{} WHERE {} ORDER BY ts_ms ASC{} FORMAT JSONEachRow",
            self.database,
            self.table,
            clauses.join(" AND "),
            limit_clause
        );
        parse_json_each_row(&self.query(&q)?)
    }

    /// Query all ticks belonging to a tagged [`ReplaySlice`].
    pub fn query_slice_ticks(
        &self,
        slice: &ReplaySlice,
        limit: usize,
    ) -> Result<Vec<TickRow>, String> {
        slice.validate()?;
        let mut clauses = Vec::new();
        if !slice.symbol.trim().is_empty() {
            clauses.push(format!(
                "symbol = '{}'",
                sql_escape(&slice.symbol.trim().to_ascii_uppercase())
            ));
        }
        if !slice.session_id.trim().is_empty() {
            clauses.push(format!(
                "session_id = '{}'",
                sql_escape(slice.session_id.trim())
            ));
        }
        if slice.start_ts_ms > 0 {
            clauses.push(format!("ts_ms >= {}", slice.start_ts_ms));
        }
        if slice.end_ts_ms > 0 {
            clauses.push(format!("ts_ms <= {}", slice.end_ts_ms));
        }
        let limit_clause = if limit > 0 {
            format!(" LIMIT {limit}")
        } else {
            String::new()
        };
        let q = format!(
            "SELECT ts_ms, venue, symbol, event_kind, side, price, size, bid, ask, \
             bid_qty, ask_qty, mid, spread, update_id, source, session_id \
             FROM {}.{} WHERE {} ORDER BY ts_ms ASC{} FORMAT JSONEachRow",
            self.database,
            self.table,
            clauses.join(" AND "),
            limit_clause
        );
        parse_json_each_row(&self.query(&q)?)
    }

    /// Count rows in `trolly.ticks` (optionally filtered by `symbol`).
    pub fn count_ticks(&self, symbol: Option<&str>) -> Result<u64, String> {
        let where_clause = match symbol.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sym) => format!("WHERE symbol = '{}'", sql_escape(&sym.to_ascii_uppercase())),
            None => String::new(),
        };
        let q = format!(
            "SELECT count() FROM {}.{} {where_clause}",
            self.database, self.table
        );
        let body = self.query(&q)?;
        body.trim()
            .parse::<u64>()
            .map_err(|e| format!("count parse ({e}): {body}"))
    }

    /// List distinct symbols currently stored in `trolly.ticks` (sorted).
    pub fn list_symbols(&self) -> Result<Vec<String>, String> {
        let q = format!(
            "SELECT DISTINCT symbol FROM {}.{} ORDER BY symbol ASC FORMAT TabSeparated",
            self.database, self.table
        );
        let body = self.query(&q)?;
        Ok(body
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase())
            .collect())
    }

    /// Count rows per symbol in `trolly.ticks`.
    pub fn count_ticks_by_symbol(&self) -> Result<std::collections::BTreeMap<String, u64>, String> {
        let q = format!(
            "SELECT symbol, count() FROM {}.{} GROUP BY symbol ORDER BY symbol ASC FORMAT TabSeparated",
            self.database, self.table
        );
        let body = self.query(&q)?;
        let mut counts = std::collections::BTreeMap::new();
        for line in body.lines() {
            let mut parts = line.trim().split('\t');
            if let (Some(sym), Some(raw_cnt)) = (parts.next(), parts.next()) {
                if let Ok(cnt) = raw_cnt.trim().parse::<u64>() {
                    counts.insert(sym.trim().to_ascii_uppercase(), cnt);
                }
            }
        }
        Ok(counts)
    }

    /// Insert or update a tagged slice definition in `trolly.replay_slices`.
    pub fn insert_slice(&self, slice: &ReplaySlice) -> Result<(), String> {
        slice.validate()?;
        let mut normalized = slice.clone();
        normalized.symbol = normalized.symbol.trim().to_ascii_uppercase();
        normalized.tags = normalize_tags(&normalized.tags);
        if normalized.is_benchmark != 0 && !normalized.has_tag(TAG_BENCHMARK) {
            normalized.tags.push(TAG_BENCHMARK.into());
            normalized.tags = normalize_tags(&normalized.tags);
        } else if normalized.has_tag(TAG_BENCHMARK) {
            normalized.is_benchmark = 1;
        }
        if normalized.created_at_ms <= 0 {
            normalized.created_at_ms = now_ts_ms();
        }
        let body = format!(
            "{}\n",
            serde_json::to_string(&normalized).map_err(|e| e.to_string())?
        );
        let q = format!(
            "INSERT INTO {}.{} FORMAT JSONEachRow",
            self.database, DEFAULT_SLICES_TABLE
        );
        http_post_query(&self.url, &q, &body)?;
        Ok(())
    }

    /// List tagged slices from `trolly.replay_slices` (deduplicated via `FINAL`).
    pub fn list_slices(
        &self,
        symbol: Option<&str>,
        tags: &[String],
        benchmark_only: bool,
    ) -> Result<Vec<ReplaySlice>, String> {
        let mut clauses = Vec::new();
        if let Some(sym) = symbol.map(str::trim).filter(|s| !s.is_empty()) {
            clauses.push(format!(
                "symbol = '{}'",
                sql_escape(&sym.to_ascii_uppercase())
            ));
        }
        let norm_tags = normalize_tags(tags);
        if !norm_tags.is_empty() {
            let quoted = norm_tags
                .iter()
                .map(|t| format!("'{}'", sql_escape(t)))
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!("hasAny(tags, [{quoted}])"));
        }
        if benchmark_only {
            clauses.push(format!(
                "(is_benchmark = 1 OR has(tags, '{}'))",
                TAG_BENCHMARK
            ));
        }
        let where_clause = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let q = format!(
            "SELECT slice_id, symbol, session_id, start_ts_ms, end_ts_ms, tags, weight, \
             is_benchmark, notes, created_at_ms \
             FROM {}.{} FINAL {where_clause} ORDER BY created_at_ms DESC, slice_id ASC FORMAT JSONEachRow",
            self.database, DEFAULT_SLICES_TABLE
        );
        parse_slice_json_each_row(&self.query(&q)?)
    }

    /// Fetch a single tagged slice by `slice_id`.
    pub fn get_slice(&self, slice_id: &str) -> Result<Option<ReplaySlice>, String> {
        let q = format!(
            "SELECT slice_id, symbol, session_id, start_ts_ms, end_ts_ms, tags, weight, \
             is_benchmark, notes, created_at_ms \
             FROM {}.{} FINAL WHERE slice_id = '{}' LIMIT 1 FORMAT JSONEachRow",
            self.database,
            DEFAULT_SLICES_TABLE,
            sql_escape(slice_id)
        );
        Ok(parse_slice_json_each_row(&self.query(&q)?)?
            .into_iter()
            .next())
    }

    pub fn query(&self, sql: &str) -> Result<String, String> {
        http_post_query(&self.url, sql, "")
    }
}

fn sql_escape(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('\'', "\\'")
}

fn parse_json_each_row(body: &str) -> Result<Vec<TickRow>, String> {
    let mut rows = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        rows.push(serde_json::from_str(line).map_err(|e| format!("tick json: {e}: {line}"))?);
    }
    Ok(rows)
}

fn parse_slice_json_each_row(body: &str) -> Result<Vec<ReplaySlice>, String> {
    let mut slices = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        slices.push(serde_json::from_str(line).map_err(|e| format!("slice json: {e}: {line}"))?);
    }
    Ok(slices)
}

fn http_get(url: &str) -> Result<String, String> {
    let resp = ureq::get(url)
        .timeout(Duration::from_secs(5))
        .call()
        .map_err(|e| e.to_string())?;
    read_body(resp)
}

fn http_post_query(base: &str, sql: &str, body: &str) -> Result<String, String> {
    let url = format!(
        "{}/?query={}",
        base.trim_end_matches('/'),
        urlencoding_lite(sql)
    );
    let resp = ureq::post(&url)
        .timeout(Duration::from_secs(15))
        .set("Content-Type", "application/json")
        .send_string(body)
        .map_err(|e| e.to_string())?;
    read_body(resp)
}

fn read_body(resp: ureq::Response) -> Result<String, String> {
    let mut buf = String::new();
    resp.into_reader()
        .read_to_string(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

fn urlencoding_lite(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Generate sim ticks, insert, then reload the same session (ingest ↔ train join).
pub fn ingest_and_reload_sim(
    client: &ClickHouseTicks,
    config: &crate::sim::MicrostructureConfig,
    steps: usize,
) -> Result<TickTape, String> {
    client.ensure_schema()?;
    let session_id = format!("sim-{}", now_ts_ms());
    let rows = crate::sim::ingest_sim_ticks(config, &session_id, steps);
    client.insert(&rows)?;
    let loaded = client.query_session(&session_id)?;
    if loaded.is_empty() {
        return Err("ClickHouse query returned no ticks after insert".into());
    }
    Ok(TickTape::new(loaded))
}

/// Best-effort stream ingest. Enabled when `TROLLY_INGEST_TICKS=1` or
/// `TROLLY_CLICKHOUSE_URL` is set. Never blocks the gym if ClickHouse is down.
pub fn try_ingest_event(event: &StreamEvent, venue: &str, source: &str) {
    if !ingest_enabled() {
        return;
    }
    let client = ClickHouseTicks::default();
    if client.ping().is_err() {
        return;
    }
    let _ = client.ensure_schema();
    if let Some(row) = TickRow::from_depth_event(event, venue, source, "stream", now_ts_ms()) {
        let _ = client.insert(&[row]);
    }
}

fn ingest_enabled() -> bool {
    std::env::var("TROLLY_INGEST_TICKS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
        || std::env::var("TROLLY_CLICKHOUSE_URL").is_ok()
}

/// Error when the weekday trainer cannot talk to ClickHouse.
pub fn clickhouse_unreachable_error(url: &str, err: impl std::fmt::Display) -> String {
    format!("training bails: ClickHouse is not reachable at {url} ({err})")
}

/// Ping the configured ClickHouse URL. Does not start Docker.
///
/// The weekday trainer must call this (or [`ensure_local_clickhouse`]) and
/// refuse to train on an in-memory tape when the database is down.
pub fn require_clickhouse_reachable() -> Result<ClickHouseTicks, String> {
    let client = ClickHouseTicks::default();
    client
        .ping()
        .map_err(|err| clickhouse_unreachable_error(&client.url, err))?;
    Ok(client)
}

/// Ping, or start `clickhouse/docker-compose.yml` and wait.
pub fn ensure_local_clickhouse() -> Result<ClickHouseTicks, String> {
    let client = ClickHouseTicks::default();
    if client.ping().is_ok() {
        client.ensure_schema()?;
        return Ok(client);
    }
    let compose = locate_compose_file().ok_or_else(|| {
        "ClickHouse is down and docker-compose.yml was not found \
         (expected crates/trolly-gym/clickhouse/docker-compose.yml)"
            .to_string()
    })?;
    let status = Command::new("docker")
        .args(["compose", "-f", &compose.display().to_string(), "up", "-d"])
        .status()
        .map_err(|e| format!("docker compose: {e}"))?;
    if !status.success() {
        return Err("docker compose up failed (is Docker running?)".into());
    }
    for _ in 0..40 {
        thread::sleep(Duration::from_millis(500));
        if client.ping().is_ok() {
            client.ensure_schema()?;
            return Ok(client);
        }
    }
    Err("ClickHouse did not become ready on http://127.0.0.1:8123".into())
}

fn locate_compose_file() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("crates/trolly-gym/clickhouse/docker-compose.yml"),
        PathBuf::from("clickhouse/docker-compose.yml"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("clickhouse/docker-compose.yml"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_event() -> StreamEvent {
        StreamEvent::Depth(DepthUpdate {
            symbol: "SYNTHUSDT".into(),
            bids: vec![PriceLevel {
                price: "99.5000".into(),
                qty: "1.0000".into(),
            }],
            asks: vec![PriceLevel {
                price: "100.5000".into(),
                qty: "1.0000".into(),
            }],
            update_id: Some(7),
        })
    }

    #[test]
    fn tick_row_roundtrips_through_feature_extractor() {
        let event = sample_event();
        let row = TickRow::from_depth_event(&event, "sim", "sim", "sess-1", 1).unwrap();
        let again = row.to_features().unwrap();
        let original = features_from_event(&event).unwrap();
        assert_eq!(again.as_slice()[5], original.as_slice()[5]); // mid
        assert_eq!(again.as_slice()[4], original.as_slice()[4]); // spread
        assert_eq!(row.symbol, "SYNTHUSDT");
        assert_eq!(row.update_id, 7);
    }

    #[test]
    fn tick_row_preserves_sub_cent_and_high_price_precision() {
        let low_ev = StreamEvent::Depth(DepthUpdate {
            symbol: "PEPEUSDT".into(),
            bids: vec![PriceLevel {
                price: "0.00001234".into(),
                qty: "1000000".into(),
            }],
            asks: vec![PriceLevel {
                price: "0.00001236".into(),
                qty: "2000000".into(),
            }],
            update_id: Some(1),
        });
        let low_row = TickRow::from_depth_event(&low_ev, "binance-spot", "live", "s", 1).unwrap();
        assert!((low_row.bid - 0.00001234).abs() < 1e-12);
        assert!((low_row.spread - 0.00000002).abs() < 1e-12);
        let low_rt =
            TickRow::from_depth_event(&low_row.to_stream_event(), "binance-spot", "live", "s", 1)
                .unwrap();
        assert!((low_rt.bid - 0.00001234).abs() < 1e-12);

        let hi_ev = StreamEvent::Depth(DepthUpdate {
            symbol: "BTCUSDT".into(),
            bids: vec![PriceLevel {
                price: "98765.43".into(),
                qty: "0.25".into(),
            }],
            asks: vec![PriceLevel {
                price: "98765.45".into(),
                qty: "0.50".into(),
            }],
            update_id: Some(2),
        });
        let hi_row = TickRow::from_depth_event(&hi_ev, "binance-spot", "live", "s", 2).unwrap();
        assert!((hi_row.bid - 98765.43).abs() < 1e-9);
        assert!((hi_row.spread - 0.02).abs() < 1e-9);
    }

    #[test]
    fn clickhouse_insert_and_query_when_running() {
        let ch = ClickHouseTicks::default();
        if ch.ping().is_err() {
            return;
        }
        ch.ensure_schema().expect("schema");
        let event = sample_event();
        let mut row = TickRow::from_depth_event(&event, "sim", "sim", "test-roundtrip", 1).unwrap();
        row.session_id = format!("test-roundtrip-{}", now_ts_ms());
        let n = ch.insert(&[row.clone()]).expect("insert");
        assert_eq!(n, 1);
        let got = ch.query_session(&row.session_id).expect("query");
        assert_eq!(got.len(), 1);
        assert!((got[0].mid - row.mid).abs() < 1e-6);
    }

    #[test]
    fn require_clickhouse_bails_on_dead_url() {
        let client = ClickHouseTicks {
            url: "http://127.0.0.1:1".into(),
            database: DEFAULT_DATABASE.into(),
            table: DEFAULT_TABLE.into(),
        };
        let err = clickhouse_unreachable_error(
            &client.url,
            client.ping().expect_err("port 1 must refuse"),
        );
        assert!(err.contains("training bails: ClickHouse is not reachable"));
        assert!(err.contains("http://127.0.0.1:1"));
    }

    #[test]
    fn tape_window_hash_is_stable() {
        let event = sample_event();
        let row = TickRow::from_depth_event(&event, "sim", "sim", "sess-1", 1).unwrap();
        let a = TickTape::new(vec![row.clone()]).window_hash();
        let b = TickTape::new(vec![row]).window_hash();
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn replay_slice_normalizes_tags_and_validates() {
        let slice = ReplaySlice::new("bs-2026", "btcusdt")
            .with_window(1000, 2000)
            .with_tags([" Black-Swan ", "BENCHMARK", "black-swan", ""])
            .with_weight(3.5)
            .with_notes("flash crash");
        assert_eq!(slice.symbol, "BTCUSDT");
        assert_eq!(slice.tags, vec!["benchmark", "black-swan"]);
        assert!(slice.is_benchmark_slice());
        assert!(slice.has_tag("BLACK-SWAN"));
        assert!(slice.validate().is_ok());

        let invalid = ReplaySlice::new("empty-range", "BTCUSDT");
        assert!(invalid.validate().is_err());

        let inverted = ReplaySlice::new("bad-window", "BTCUSDT").with_window(2000, 1000);
        assert!(inverted.validate().is_err());
    }

    #[test]
    fn replay_slice_json_roundtrips_with_string_ints() {
        let raw = r#"{"slice_id":"bs-1","symbol":"BTCUSDT","session_id":"s1","start_ts_ms":"100","end_ts_ms":"200","tags":["black-swan"],"weight":3.0,"is_benchmark":"1","notes":"crash","created_at_ms":"999"}"#;
        let parsed: ReplaySlice = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.slice_id, "bs-1");
        assert_eq!(parsed.start_ts_ms, 100);
        assert_eq!(parsed.end_ts_ms, 200);
        assert!(parsed.is_benchmark_slice());
        assert_eq!(parsed.created_at_ms, 999);
    }

    #[test]
    fn mock_clickhouse_insert_and_list_slices() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let expected = ReplaySlice::new("bs-crash", "BTCUSDT")
            .with_session("sess-crash")
            .with_tags([TAG_BLACK_SWAN, TAG_BENCHMARK])
            .with_weight(4.0);
        let expected_json = serde_json::to_string(&expected).unwrap();

        let handle = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.contains("SELECT%20slice_id") {
                    format!("{expected_json}\n")
                } else {
                    String::new()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let client = ClickHouseTicks {
            url: format!("http://{addr}"),
            database: DEFAULT_DATABASE.into(),
            table: DEFAULT_TABLE.into(),
        };
        client.insert_slice(&expected).unwrap();
        let listed = client
            .list_slices(Some("BTCUSDT"), &[TAG_BLACK_SWAN.into()], true)
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].slice_id, "bs-crash");
        assert!(listed[0].is_benchmark_slice());
        handle.join().unwrap();
    }
}
