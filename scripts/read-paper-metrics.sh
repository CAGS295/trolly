#!/usr/bin/env bash
# Summarize a PaperLedger JSONL file (WP-255). Offline; no git/network.
#
# Usage: scripts/read-paper-metrics.sh <jsonl_path>
#
# Prints net PnL (realized + unrealized), max drawdown, fill count,
# turnover, mean slippage bps, and any risk trips.
set -euo pipefail

if [[ $# -lt 1 ]]; then
  echo "usage: $0 <jsonl_path>" >&2
  exit 1
fi

JSONL="$1"
if [[ ! -f "$JSONL" ]]; then
  echo "missing jsonl: $JSONL" >&2
  exit 1
fi

python3 - "$JSONL" <<'PY'
import json
import sys

path = sys.argv[1]
fills = []
trips = []
last = None

with open(path, encoding="utf-8") as fh:
    for raw in fh:
        line = raw.strip()
        if not line:
            continue
        rec = json.loads(line)
        kind = rec.get("type")
        if kind == "fill":
            fills.append(rec)
            last = rec
        elif kind == "snapshot":
            last = rec
        elif kind == "risk_trip":
            trips.append(rec.get("reason") or "")

def num(rec, key, default=0.0):
    if rec is None:
        return default
    val = rec.get(key, default)
    try:
        return float(val)
    except (TypeError, ValueError):
        return default

if last is None:
    net_pnl = 0.0
    max_drawdown = 0.0
    turnover = sum(abs(float(f.get("qty") or 0.0)) for f in fills)
else:
    net_pnl = num(last, "equity", num(last, "realized_pnl") + num(last, "unrealized_pnl"))
    max_drawdown = num(last, "max_drawdown")
    turnover = num(last, "turnover", sum(abs(float(f.get("qty") or 0.0)) for f in fills))

fill_count = len(fills)
if fill_count:
    mean_slippage_bps = sum(float(f.get("slippage_bps") or 0.0) for f in fills) / fill_count
else:
    mean_slippage_bps = 0.0

print(f"net_pnl: {net_pnl:.10g}")
print(f"max_drawdown: {max_drawdown:.10g}")
print(f"fill_count: {fill_count}")
print(f"turnover: {turnover:.10g}")
print(f"mean_slippage_bps: {mean_slippage_bps:.10g}")
print(f"risk_trips: {len(trips)}")
for reason in trips:
    print(f"  - {reason}")
PY
