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
  SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
  export REF EXPECTED_TRAIN_BRANCH SCRIPT_DIR
  meta="$(python3 <<'PY'
import json, os, subprocess, sys

sys.path.insert(0, os.environ["SCRIPT_DIR"])
from read_train_metrics_diagnostics import format_run_summary, load_sim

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
metrics_log = ""
try:
    metrics_log = subprocess.check_output(["git", "show", f"{ref}:latest/metrics.log"], text=True)
except subprocess.CalledProcessError:
    pass

print(format_run_summary(r, extra, metrics_log, expected, load_sim()))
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
