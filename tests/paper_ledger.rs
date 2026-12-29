//! Offline PaperLedger accounting, JSONL round-trip, and metrics script (WP-255).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use trolly::paper_ledger::{slippage_bps, Fill, LedgerRecord, PaperLedger};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_jsonl() -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut path = std::env::temp_dir();
    path.push(format!(
        "trolly-wp255-{}-{}-{}.jsonl",
        std::process::id(),
        n,
        nanos
    ));
    path
}

struct TempJsonl(PathBuf);

impl TempJsonl {
    fn new() -> Self {
        Self(unique_jsonl())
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

fn fill(qty: f64, fill_px: f64, decision_mid: f64, fee: f64) -> Fill {
    Fill {
        qty,
        fill_px,
        decision_mid,
        fee,
    }
}

fn assert_approx(actual: f64, expected: f64) {
    let tol = 1e-9_f64.max(expected.abs() * 1e-9);
    assert!(
        (actual - expected).abs() <= tol,
        "expected {expected}, got {actual} (tol {tol})"
    );
}

fn metrics_script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/read-paper-metrics.sh")
}

#[test]
fn long_round_trip_realized_pnl() {
    let tmp = TempJsonl::new();
    let mut ledger = PaperLedger::create(tmp.path()).unwrap();

    ledger.record_fill(fill(2.0, 50.0, 50.0, 0.0)).unwrap();
    assert_approx(ledger.position(), 2.0);
    assert_approx(ledger.avg_entry(), 50.0);
    assert_approx(ledger.realized_pnl(), 0.0);
    assert_approx(ledger.unrealized_pnl(), 0.0);

    ledger.record_fill(fill(-2.0, 55.0, 55.0, 0.0)).unwrap();
    assert_approx(ledger.position(), 0.0);
    assert_approx(ledger.realized_pnl(), (55.0 - 50.0) * 2.0);
    assert_approx(ledger.net_pnl(), 10.0);
    assert_approx(ledger.unrealized_pnl(), 0.0);
    assert_approx(ledger.turnover(), 4.0);
}

#[test]
fn short_round_trip_realized_pnl() {
    let tmp = TempJsonl::new();
    let mut ledger = PaperLedger::create(tmp.path()).unwrap();

    ledger.record_fill(fill(-3.0, 200.0, 200.0, 0.0)).unwrap();
    assert_approx(ledger.position(), -3.0);
    assert_approx(ledger.avg_entry(), 200.0);

    ledger.record_fill(fill(3.0, 190.0, 190.0, 0.0)).unwrap();
    // (entry - cover) * qty = (200 - 190) * 3
    assert_approx(ledger.position(), 0.0);
    assert_approx(ledger.realized_pnl(), 30.0);
    assert_approx(ledger.net_pnl(), 30.0);
}

#[test]
fn partial_fills_update_average_entry() {
    let tmp = TempJsonl::new();
    let mut ledger = PaperLedger::create(tmp.path()).unwrap();

    ledger.record_fill(fill(2.0, 100.0, 100.0, 0.0)).unwrap();
    ledger.record_fill(fill(2.0, 110.0, 110.0, 0.0)).unwrap();
    assert_approx(ledger.position(), 4.0);
    assert_approx(ledger.avg_entry(), 105.0);
    assert_approx(ledger.realized_pnl(), 0.0);

    ledger.record_fill(fill(-1.0, 120.0, 120.0, 0.0)).unwrap();
    assert_approx(ledger.position(), 3.0);
    assert_approx(ledger.avg_entry(), 105.0);
    assert_approx(ledger.realized_pnl(), (120.0 - 105.0) * 1.0);
    ledger.mark_to_market(105.0).unwrap();
    assert_approx(ledger.unrealized_pnl(), 0.0);
}

#[test]
fn fees_subtract_from_realized_pnl() {
    let tmp = TempJsonl::new();
    let mut ledger = PaperLedger::create(tmp.path()).unwrap();

    ledger.record_fill(fill(1.0, 100.0, 100.0, 0.25)).unwrap();
    assert_approx(ledger.realized_pnl(), -0.25);
    assert_approx(ledger.cumulative_fees(), 0.25);

    ledger.record_fill(fill(-1.0, 110.0, 110.0, 0.25)).unwrap();
    assert_approx(ledger.cumulative_fees(), 0.5);
    assert_approx(ledger.realized_pnl(), 10.0 - 0.5);
    assert_approx(ledger.net_pnl(), 9.5);
}

#[test]
fn slippage_bps_signed_with_trade_direction() {
    let tmp = TempJsonl::new();
    let mut ledger = PaperLedger::create(tmp.path()).unwrap();

    // Buyer pays above mid → positive slippage.
    let buy_slip = ledger.record_fill(fill(1.0, 101.0, 100.0, 0.0)).unwrap();
    assert_approx(buy_slip, 100.0);
    assert_approx(slippage_bps(101.0, 100.0, 1.0), 100.0);

    // Seller receives below mid → positive slippage.
    let sell_slip = ledger.record_fill(fill(-1.0, 99.0, 100.0, 0.0)).unwrap();
    assert_approx(sell_slip, 100.0);
    assert_approx(slippage_bps(99.0, 100.0, -1.0), 100.0);
    assert_approx(ledger.mean_slippage_bps(), 100.0);
}

#[test]
fn max_drawdown_peak_to_trough_on_equity() {
    let tmp = TempJsonl::new();
    let mut ledger = PaperLedger::create(tmp.path()).unwrap();

    // Equity = realized + unrealized. Initial peak is 0.
    ledger.record_fill(fill(1.0, 100.0, 100.0, 0.0)).unwrap();
    assert_approx(ledger.equity(), 0.0);
    assert_approx(ledger.max_drawdown(), 0.0);

    ledger.mark_to_market(120.0).unwrap();
    assert_approx(ledger.unrealized_pnl(), 20.0);
    assert_approx(ledger.equity(), 20.0);
    assert_approx(ledger.max_drawdown(), 0.0);

    ledger.mark_to_market(90.0).unwrap();
    assert_approx(ledger.unrealized_pnl(), -10.0);
    assert_approx(ledger.equity(), -10.0);
    // peak 20 → trough -10
    assert_approx(ledger.max_drawdown(), 30.0);

    ledger.mark_to_market(100.0).unwrap();
    assert_approx(ledger.equity(), 0.0);
    assert_approx(ledger.max_drawdown(), 30.0);
}

#[test]
fn jsonl_write_read_back_summary_round_trip() {
    let tmp = TempJsonl::new();
    let expected = {
        let mut ledger = PaperLedger::create(tmp.path()).unwrap();
        ledger.record_fill(fill(2.0, 100.0, 99.5, 0.1)).unwrap();
        ledger.mark_to_market(102.0).unwrap();
        ledger.record_fill(fill(-1.0, 103.0, 102.5, 0.05)).unwrap();
        ledger.record_risk_trip("max_drawdown").unwrap();
        ledger.snapshot().unwrap();
        ledger.summary()
    };

    let replayed = PaperLedger::open(tmp.path()).unwrap();
    let from_open = replayed.summary();
    let from_path = PaperLedger::summary_from_path(tmp.path()).unwrap();

    assert_approx(from_open.position, expected.position);
    assert_approx(from_open.avg_entry, expected.avg_entry);
    assert_approx(from_open.mark, expected.mark);
    assert_approx(from_open.realized_pnl, expected.realized_pnl);
    assert_approx(from_open.unrealized_pnl, expected.unrealized_pnl);
    assert_approx(from_open.net_pnl, expected.net_pnl);
    assert_approx(from_open.cumulative_fees, expected.cumulative_fees);
    assert_approx(from_open.turnover, expected.turnover);
    assert_approx(from_open.max_drawdown, expected.max_drawdown);
    assert_eq!(from_open.fill_count, expected.fill_count);
    assert_approx(from_open.mean_slippage_bps, expected.mean_slippage_bps);
    assert_eq!(from_open.risk_trips, expected.risk_trips);
    assert_eq!(from_open.risk_trips, vec!["max_drawdown".to_string()]);

    assert_approx(from_path.net_pnl, expected.net_pnl);
    assert_eq!(from_path.fill_count, expected.fill_count);
    assert_eq!(from_path.risk_trips, expected.risk_trips);

    let text = fs::read_to_string(tmp.path()).unwrap();
    let mut kinds = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let rec: LedgerRecord = serde_json::from_str(line).unwrap();
        match rec {
            LedgerRecord::Fill { .. } => kinds.push("fill"),
            LedgerRecord::Snapshot { .. } => kinds.push("snapshot"),
            LedgerRecord::RiskTrip { ref reason, .. } => {
                kinds.push("risk_trip");
                assert_eq!(reason, "max_drawdown");
            }
        }
    }
    assert_eq!(kinds, ["fill", "snapshot", "fill", "risk_trip", "snapshot"]);
}

#[test]
fn risk_trip_appears_in_metrics_script() {
    let tmp = TempJsonl::new();
    {
        let mut ledger = PaperLedger::create(tmp.path()).unwrap();
        ledger.record_fill(fill(1.0, 100.0, 100.0, 0.0)).unwrap();
        ledger.mark_to_market(90.0).unwrap();
        ledger.record_risk_trip("stale_feed").unwrap();
    }

    let output = Command::new("bash")
        .arg(metrics_script())
        .arg(tmp.path())
        .output()
        .expect("run read-paper-metrics.sh");
    assert!(
        output.status.success(),
        "script failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("stale_feed"),
        "missing risk trip in script output:\n{stdout}"
    );
    assert!(
        stdout.contains("risk_trips: 1"),
        "missing risk_trips count:\n{stdout}"
    );
    assert!(
        stdout.contains("fill_count: 1"),
        "missing fill_count:\n{stdout}"
    );
    assert!(stdout.contains("net_pnl:"), "missing net_pnl:\n{stdout}");
    assert!(
        stdout.contains("max_drawdown:"),
        "missing max_drawdown:\n{stdout}"
    );
    assert!(stdout.contains("turnover:"), "missing turnover:\n{stdout}");
    assert!(
        stdout.contains("mean_slippage_bps:"),
        "missing mean_slippage_bps:\n{stdout}"
    );
}
