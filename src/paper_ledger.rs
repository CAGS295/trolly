//! Paper-trading PnL, fill, and mark-to-market telemetry ledger.
//!
//! [`PaperLedger`] is a gym-free accounting log for the paper trader (WP-256).
//! It tracks a **signed** live position (buy `+`, sell `−`), average entry,
//! realized PnL, unrealized mark-to-market PnL, cumulative fees, signed
//! decision-mid vs fill-price slippage in bps, cumulative turnover
//! (`sum(|fill_qty|)`), and peak-to-trough max drawdown.
//!
//! # Equity and max drawdown
//!
//! Equity is **realized PnL + unrealized mark-to-market PnL**. There is no
//! separate cash balance: fees are subtracted from realized PnL as they
//! occur, and `net_pnl == equity`. Peak-to-trough max drawdown is the
//! maximum of `peak_equity - equity` after every fill and every mark.
//! The initial peak is `0` (flat book, zero PnL).
//!
//! # Average entry and realized PnL
//!
//! Increasing a position (open or add in the same direction) updates
//! `avg_entry` as a quantity-weighted average. Reducing a position realizes
//! `(fill_px - avg_entry) * close_qty * sign(position)` and leaves
//! `avg_entry` unchanged on the remainder. A reverse through zero closes
//! the old side then opens the new side at `fill_px`.
//!
//! Unrealized PnL is `position * (mark - avg_entry)` with the signed
//! position, so shorts mark correctly without a separate formula.
//!
//! # Slippage
//!
//! `slippage_bps = (fill_px - decision_mid) / decision_mid * 1e4`, then
//! multiplied by the trade sign (`+1` buy, `−1` sell). A buyer who fills
//! above mid records **positive** slippage; a seller who fills below mid
//! likewise records positive slippage.
//!
//! # JSONL
//!
//! Every fill, mark-to-market snapshot, and risk-trip is appended to a
//! configurable JSONL path and flushed (`BufWriter::flush` + `File::sync_all`)
//! so a crash keeps history. [`PaperLedger::open`] replays an existing file
//! into live state and then appends.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Positions smaller than this (absolute) are treated as flat.
const FLAT_EPS: f64 = 1e-12;

/// A signed fill to apply to the ledger.
///
/// `qty` is signed: buy `+`, sell `−`. `fee` is subtracted from realized
/// PnL (a rebate may be passed as a negative fee).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fill {
    pub qty: f64,
    pub fill_px: f64,
    pub decision_mid: f64,
    pub fee: f64,
}

/// Point-in-time ledger metrics. `net_pnl` is realized + unrealized.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaperSummary {
    pub position: f64,
    pub avg_entry: f64,
    pub mark: f64,
    pub realized_pnl: f64,
    pub unrealized_pnl: f64,
    pub net_pnl: f64,
    pub cumulative_fees: f64,
    pub turnover: f64,
    pub max_drawdown: f64,
    pub fill_count: u64,
    pub mean_slippage_bps: f64,
    pub risk_trips: Vec<String>,
}

/// One JSONL line. `type` is `fill`, `snapshot`, or `risk_trip`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LedgerRecord {
    Fill {
        ts_ms: u64,
        qty: f64,
        fill_px: f64,
        decision_mid: f64,
        fee: f64,
        slippage_bps: f64,
        position: f64,
        avg_entry: f64,
        mark: f64,
        realized_pnl: f64,
        unrealized_pnl: f64,
        equity: f64,
        turnover: f64,
        cumulative_fees: f64,
        max_drawdown: f64,
        fill_count: u64,
        mean_slippage_bps: f64,
    },
    Snapshot {
        ts_ms: u64,
        position: f64,
        avg_entry: f64,
        mark: f64,
        realized_pnl: f64,
        unrealized_pnl: f64,
        equity: f64,
        turnover: f64,
        cumulative_fees: f64,
        max_drawdown: f64,
        fill_count: u64,
        mean_slippage_bps: f64,
    },
    RiskTrip {
        ts_ms: u64,
        reason: String,
        position: f64,
        equity: f64,
        max_drawdown: f64,
    },
}

/// Crash-safe JSONL paper-trading ledger.
#[derive(Debug)]
pub struct PaperLedger {
    path: PathBuf,
    writer: Option<BufWriter<File>>,
    position: f64,
    avg_entry: f64,
    mark: f64,
    realized_pnl: f64,
    unrealized_pnl: f64,
    cumulative_fees: f64,
    turnover: f64,
    peak_equity: f64,
    max_drawdown: f64,
    fill_count: u64,
    slippage_bps_sum: f64,
    last_slippage_bps: f64,
    risk_trips: Vec<String>,
}

impl PaperLedger {
    /// Create (or truncate) a JSONL ledger at `path`.
    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)?;
        Ok(Self::with_writer(
            path,
            Some(BufWriter::new(file)),
            Self::empty_state(),
        ))
    }

    /// Open `path`, replaying any existing JSONL into live state, then append.
    ///
    /// Missing files are created empty.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if !path.exists() {
            return Self::create(&path);
        }
        let state = Self::replay_path(&path)?;
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self::with_writer(path, Some(BufWriter::new(file)), state))
    }

    /// Replay `path` into a summary without holding a writer.
    pub fn summary_from_path(path: impl AsRef<Path>) -> io::Result<PaperSummary> {
        Ok(Self::replay_path(path.as_ref())?.summary())
    }

    fn empty_state() -> Self {
        Self {
            path: PathBuf::new(),
            writer: None,
            position: 0.0,
            avg_entry: 0.0,
            mark: 0.0,
            realized_pnl: 0.0,
            unrealized_pnl: 0.0,
            cumulative_fees: 0.0,
            turnover: 0.0,
            peak_equity: 0.0,
            max_drawdown: 0.0,
            fill_count: 0,
            slippage_bps_sum: 0.0,
            last_slippage_bps: 0.0,
            risk_trips: Vec::new(),
        }
    }

    fn with_writer(path: PathBuf, writer: Option<BufWriter<File>>, mut state: Self) -> Self {
        state.path = path;
        state.writer = writer;
        state
    }

    fn replay_path(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);
        let mut state = Self::empty_state();
        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let rec: LedgerRecord = serde_json::from_str(&line)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            state.apply_record(&rec);
        }
        Ok(state)
    }

    fn apply_record(&mut self, rec: &LedgerRecord) {
        match rec {
            LedgerRecord::Fill {
                qty,
                fill_px,
                decision_mid,
                fee,
                ..
            } => {
                self.apply_fill(Fill {
                    qty: *qty,
                    fill_px: *fill_px,
                    decision_mid: *decision_mid,
                    fee: *fee,
                });
            }
            LedgerRecord::Snapshot { mark, .. } => {
                self.apply_mark(*mark);
            }
            LedgerRecord::RiskTrip { reason, .. } => {
                self.risk_trips.push(reason.clone());
            }
        }
    }

    /// Apply a signed fill, append a `fill` JSONL record, and flush.
    ///
    /// Returns the signed slippage in bps for this fill.
    pub fn record_fill(&mut self, fill: Fill) -> io::Result<f64> {
        let slippage = self.apply_fill(fill);
        let rec = LedgerRecord::Fill {
            ts_ms: now_ms(),
            qty: fill.qty,
            fill_px: fill.fill_px,
            decision_mid: fill.decision_mid,
            fee: fill.fee,
            slippage_bps: slippage,
            position: self.position,
            avg_entry: self.avg_entry,
            mark: self.mark,
            realized_pnl: self.realized_pnl,
            unrealized_pnl: self.unrealized_pnl,
            equity: self.equity(),
            turnover: self.turnover,
            cumulative_fees: self.cumulative_fees,
            max_drawdown: self.max_drawdown,
            fill_count: self.fill_count,
            mean_slippage_bps: self.mean_slippage_bps(),
        };
        self.append(&rec)?;
        Ok(slippage)
    }

    /// Update the mark, refresh unrealized PnL / drawdown, and append a snapshot.
    pub fn mark_to_market(&mut self, mark: f64) -> io::Result<()> {
        self.apply_mark(mark);
        self.snapshot()
    }

    /// Append a `snapshot` JSONL record of the current state and flush.
    pub fn snapshot(&mut self) -> io::Result<()> {
        let rec = LedgerRecord::Snapshot {
            ts_ms: now_ms(),
            position: self.position,
            avg_entry: self.avg_entry,
            mark: self.mark,
            realized_pnl: self.realized_pnl,
            unrealized_pnl: self.unrealized_pnl,
            equity: self.equity(),
            turnover: self.turnover,
            cumulative_fees: self.cumulative_fees,
            max_drawdown: self.max_drawdown,
            fill_count: self.fill_count,
            mean_slippage_bps: self.mean_slippage_bps(),
        };
        self.append(&rec)
    }

    /// Append a `risk_trip` record with a reason string. Does not compute risk.
    pub fn record_risk_trip(&mut self, reason: impl Into<String>) -> io::Result<()> {
        let reason = reason.into();
        let rec = LedgerRecord::RiskTrip {
            ts_ms: now_ms(),
            reason: reason.clone(),
            position: self.position,
            equity: self.equity(),
            max_drawdown: self.max_drawdown,
        };
        self.risk_trips.push(reason);
        self.append(&rec)
    }

    /// JSONL path this ledger is writing.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn avg_entry(&self) -> f64 {
        self.avg_entry
    }

    pub fn mark(&self) -> f64 {
        self.mark
    }

    pub fn realized_pnl(&self) -> f64 {
        self.realized_pnl
    }

    pub fn unrealized_pnl(&self) -> f64 {
        self.unrealized_pnl
    }

    /// Realized + unrealized. Same as [`Self::equity`].
    pub fn net_pnl(&self) -> f64 {
        self.equity()
    }

    /// Realized + unrealized mark-to-market PnL.
    pub fn equity(&self) -> f64 {
        self.realized_pnl + self.unrealized_pnl
    }

    pub fn cumulative_fees(&self) -> f64 {
        self.cumulative_fees
    }

    pub fn turnover(&self) -> f64 {
        self.turnover
    }

    pub fn max_drawdown(&self) -> f64 {
        self.max_drawdown
    }

    pub fn fill_count(&self) -> u64 {
        self.fill_count
    }

    pub fn mean_slippage_bps(&self) -> f64 {
        if self.fill_count == 0 {
            0.0
        } else {
            self.slippage_bps_sum / self.fill_count as f64
        }
    }

    pub fn last_slippage_bps(&self) -> f64 {
        self.last_slippage_bps
    }

    pub fn risk_trips(&self) -> &[String] {
        &self.risk_trips
    }

    pub fn summary(&self) -> PaperSummary {
        PaperSummary {
            position: self.position,
            avg_entry: self.avg_entry,
            mark: self.mark,
            realized_pnl: self.realized_pnl,
            unrealized_pnl: self.unrealized_pnl,
            net_pnl: self.equity(),
            cumulative_fees: self.cumulative_fees,
            turnover: self.turnover,
            max_drawdown: self.max_drawdown,
            fill_count: self.fill_count,
            mean_slippage_bps: self.mean_slippage_bps(),
            risk_trips: self.risk_trips.clone(),
        }
    }

    fn apply_fill(&mut self, fill: Fill) -> f64 {
        let Fill {
            qty,
            fill_px,
            decision_mid,
            fee,
        } = fill;
        let slippage = slippage_bps(fill_px, decision_mid, qty);
        if !qty.is_finite() || qty.abs() == 0.0 {
            return slippage;
        }

        self.cumulative_fees += fee;
        self.realized_pnl -= fee;
        self.turnover += qty.abs();
        self.fill_count += 1;
        self.slippage_bps_sum += slippage;
        self.last_slippage_bps = slippage;

        let pos = self.position;
        let same_direction = pos.abs() <= FLAT_EPS || pos.signum() == qty.signum();
        if same_direction {
            let new_pos = pos + qty;
            let abs_new = new_pos.abs();
            if abs_new > 0.0 {
                self.avg_entry = (self.avg_entry * pos.abs() + fill_px * qty.abs()) / abs_new;
            }
            self.position = new_pos;
        } else {
            let close_qty = qty.abs().min(pos.abs());
            self.realized_pnl += (fill_px - self.avg_entry) * close_qty * pos.signum();
            let new_pos = pos + qty;
            if new_pos.abs() <= FLAT_EPS {
                self.position = 0.0;
                self.avg_entry = 0.0;
            } else if new_pos.signum() != pos.signum() {
                self.position = new_pos;
                self.avg_entry = fill_px;
            } else {
                self.position = new_pos;
            }
        }

        self.mark = fill_px;
        self.refresh_mtm();
        slippage
    }

    fn apply_mark(&mut self, mark: f64) {
        self.mark = mark;
        self.refresh_mtm();
    }

    fn refresh_mtm(&mut self) {
        if self.position.abs() <= FLAT_EPS {
            self.unrealized_pnl = 0.0;
        } else {
            self.unrealized_pnl = self.position * (self.mark - self.avg_entry);
        }
        self.update_drawdown();
    }

    fn update_drawdown(&mut self) {
        let equity = self.equity();
        if equity > self.peak_equity {
            self.peak_equity = equity;
        }
        let dd = self.peak_equity - equity;
        if dd > self.max_drawdown {
            self.max_drawdown = dd;
        }
    }

    fn append(&mut self, rec: &LedgerRecord) -> io::Result<()> {
        let writer = self.writer.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Other, "paper ledger has no JSONL writer")
        })?;
        serde_json::to_writer(&mut *writer, rec)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        Ok(())
    }
}

impl Drop for PaperLedger {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.flush();
        }
    }
}

/// Signed slippage in basis points.
///
/// `(fill_px - decision_mid) / decision_mid * 1e4`, multiplied by the
/// trade sign so a buyer paying above mid (or a seller receiving below mid)
/// records a positive value.
pub fn slippage_bps(fill_px: f64, decision_mid: f64, qty: f64) -> f64 {
    if !decision_mid.is_finite() || decision_mid.abs() == 0.0 {
        return 0.0;
    }
    let raw = (fill_px - decision_mid) / decision_mid * 10_000.0;
    let sign = if qty < 0.0 { -1.0 } else { 1.0 };
    raw * sign
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
