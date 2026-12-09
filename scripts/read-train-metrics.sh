#!/usr/bin/env bash
# Read what the pop-os trainer published to `trainer/metrics` (cloud side).
#
# Usage: scripts/read-train-metrics.sh [history-rows]   (default 15)
set -euo pipefail

REMOTE="${TROLLY_METRICS_REMOTE:-origin}"
BRANCH="${TROLLY_METRICS_BRANCH:-trainer/metrics}"
ROWS="${1:-15}"
REF="refs/remotes/$REMOTE/$BRANCH"

if ! git fetch -q "$REMOTE" "+refs/heads/$BRANCH:$REF" 2>/dev/null; then
  echo "no $BRANCH on $REMOTE yet: the host has not published a run since publish-train-metrics.sh landed" >&2
  exit 1
fi

echo "## $BRANCH @ $(git log -1 --format='%h %cI %s' "$REF")"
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
