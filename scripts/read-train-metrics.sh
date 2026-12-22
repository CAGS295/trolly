#!/usr/bin/env bash
# Read what the pop-os trainer published to `trainer/metrics` (cloud side).
#
# Usage: scripts/read-train-metrics.sh [history-rows]   (default 15)
set -euo pipefail

REMOTE="${TROLLY_METRICS_REMOTE:-origin}"
BRANCH="${TROLLY_METRICS_BRANCH:-trainer/metrics}"
ROWS="${1:-15}"
REF="refs/remotes/$REMOTE/$BRANCH"
EXPECTED_TRAIN_BRANCH="${TROLLY_EXPECTED_TRAIN_BRANCH:-integrate/orchestrator-branches}"

if ! git fetch -q "$REMOTE" "+refs/heads/$BRANCH:$REF" 2>/dev/null; then
  echo "no $BRANCH on $REMOTE yet: the host has not published a run since publish-train-metrics.sh landed" >&2
  exit 1
fi

echo "## $BRANCH @ $(git log -1 --format='%h %cI %s' "$REF")"
if git cat-file -e "$REF:latest/run.json" 2>/dev/null; then
  export REF EXPECTED_TRAIN_BRANCH
  meta="$(python3 <<'PY'
import json, os, subprocess

ref = os.environ["REF"]
expected = os.environ.get("EXPECTED_TRAIN_BRANCH", "integrate/orchestrator-branches")
r = json.loads(subprocess.check_output(["git", "show", f"{ref}:latest/run.json"], text=True))
extra = {}
try:
    extra = json.loads(
        subprocess.check_output(["git", "show", f"{ref}:latest/progress.json"], text=True)
    )
except subprocess.CalledProcessError:
    pass
dev = r.get("device") or "?"
branch = r.get("git_branch") or "?"
exit_code = r.get("exit_code", "?")
mode = r.get("mode", "?")
dm = extra.get("data_mode", "?")
ticks = extra.get("ticks_written", "?")
micro = extra.get("microstructure_mean_action_vs_hold", "?")
lines = [
    f"host_branch={branch} exit={exit_code} {mode} device={dev} "
    f"data_mode={dm} ticks={ticks} micro={micro}"
]
if branch not in ("?", expected):
    lines.append(
        f"warn: host_branch={branch} != {expected} — cloud train.env on ship "
        "branch may not apply until pop-os checks out with upstream set"
    )
if str(exit_code) == "1" and "plateau" in str(mode):
    lines.append(
        "note: exit=1 with plateau mode often means loss-plateau early stop "
        "(progress.json written) — verify metrics.log for ClickHouse/GPU errors"
    )
bench = extra.get("benchmark_results") or {}
if isinstance(bench, dict) and bench:
    for arch, rows in sorted(bench.items()):
        if not isinstance(rows, list) or not rows:
            continue
        valid = [row for row in rows if isinstance(row, dict) and "excess_reward" in row]
        if not valid:
            continue
        excess = [float(row["excess_reward"]) for row in valid]
        mean_ex = sum(excess) / len(excess)
        min_ex = min(excess)
        max_ex = max(excess)
        score = mean_ex + 0.5 * min(0.0, min_ex)
        lines.append(
            f"bench_summary[{arch}]: score={score:.1f} mean_excess={mean_ex:.1f} "
            f"min_excess={min_ex:.1f} (primary KPI; note hold=0.000 is q=0 Hold, not reward_stub)"
        )
        for row in valid:
            sid = row.get("slice_id", "?")
            ex = float(row.get("excess_reward", 0.0))
            mq = float(row.get("mean_abs_inventory", 0.0))
            sq = row.get("mean_inventory")
            sq_s = f" mean_q={float(sq):+.3f}" if sq is not None else ""
            tr = row.get("trades", "?")
            dd = float(row.get("max_drawdown", 0.0))
            lines.append(
                f"  slice[{arch}] {sid}: excess={ex:+.1f} mean_|q|={mq:.3f}{sq_s} trades={tr} max_dd={dd:.1f}"
            )
        # Flag high-signal training pathologies automatically for orchestrator / maintainer.
        flags = []
        high_q = [float(r.get("mean_abs_inventory", 0.0)) > 0.85 for r in valid]
        if any(high_q) and max_ex > 200.0 and min_ex < -200.0:
            flags.append("ONE-SIDED_SIGN_LOCK (high |q| + opposite tails >+200 / <-200)")
        shock_rows = [
            r for r in valid if "black-swan" in (r.get("tags") or []) or "black-swan" in str(r.get("slice_id", ""))
        ]
        if shock_rows and all(
            float(r.get("mean_abs_inventory", 0.0)) < 0.15 and float(r.get("excess_reward", 0.0)) < 0.0
            for r in shock_rows
        ):
            max_shock_q = max(float(r.get("mean_abs_inventory", 0.0)) for r in shock_rows)
            flags.append(f"SHOCK_PARALYSIS (all shock slices mean_|q|<={max_shock_q:.3f} & negative excess)")
        for row in valid:
            tags = row.get("tags") or []
            if "normal" in tags:
                if float(row.get("excess_reward", 0.0)) < -5.0 or float(row.get("mean_abs_inventory", 0.0)) > 0.25:
                    flags.append(
                        f"CALM_MARKET_CHURN (normal excess={float(row['excess_reward']):+.1f}, "
                        f"mean_|q|={float(row.get('mean_abs_inventory', 0.0)):.3f})"
                    )
        if score <= 0.0:
            flags.append(f"NEGATIVE_BENCH_SCORE ({score:.1f})")
        elif not flags and min_ex > -5.0:
            flags.append("ALL_WEATHER_PASS")
        # Compare against Self-Improvement Memory incumbent_best if present.
        try:
            with open("docs/training-sim.json", "r", encoding="utf-8") as fh:
                sim = json.load(fh)
            inc = sim.get("incumbent_best") or {}
            inc_score = inc.get("bench_score")
            if inc_score is not None and score < float(inc_score):
                flags.append(
                    f"BELOW_SIM_INCUMBENT ({score:.1f} < {float(inc_score):.1f} @ {inc.get('git_head', '?')})"
                )
            pending = [
                f"{p['id']}/{a['attempt_id']}"
                for p in (sim.get("problems") or [])
                for a in (p.get("attempts") or [])
                if a.get("verdict") == "pending"
            ]
            if pending:
                lines.append(f"sim_pending: {', '.join(pending)} (see docs/training-sim.json)")
        except OSError:
            pass
        if flags:
            lines.append(f"diagnostics[{arch}]: " + "; ".join(flags))
print("\n".join(lines))
PY
)" || true
  [[ -n "${meta:-}" ]] && echo "$meta"
fi
echo
echo "### history.tsv (last $ROWS)"
git show "$REF:history.tsv" | { IFS= read -r header; echo "$header"; tail -n "$ROWS"; } | column -ts $'\t'
for f in run.json progress.json fingerprints.json metrics.log; do
  if git cat-file -e "$REF:latest/$f" 2>/dev/null; then
    echo
    echo "### latest/$f"
    git show "$REF:latest/$f"
  fi
done
