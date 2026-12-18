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
    parts = []
    for arch, rows in sorted(bench.items()):
        if not isinstance(rows, list):
            continue
        excess = [row.get("excess_reward") for row in rows if isinstance(row, dict)]
        if excess:
            parts.append(f"{arch} excess={','.join(f'{x:.1f}' for x in excess)}")
    if parts:
        lines.append("benchmarks: " + "; ".join(parts))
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
