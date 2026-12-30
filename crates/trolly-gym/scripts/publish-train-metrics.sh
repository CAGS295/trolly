#!/usr/bin/env bash
# Publish a curated metrics bundle for one host training run to the
# `trainer/metrics` branch so cloud automations can read results without
# shell access to the GPU host.
#
# Usage: publish-train-metrics.sh <run-log> <exit-code> <started-at> <mode>
#
# The repository is public: only allowlisted, scrubbed content is committed
# (progress.json, fingerprint sidecars, metric lines grepped from the log,
# effective steering knobs). Never weights, ClickHouse data, env dumps or
# .env files. Builds the commit with plumbing and a throwaway index so the
# host working tree, index and checked-out branch are never touched.
set -uo pipefail

RUN_LOG="${1:?run log path}"
EXIT_CODE="${2:?exit code}"
STARTED_AT="${3:?started-at}"
MODE="${4:?mode}"

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$ROOT"

REMOTE="${TROLLY_METRICS_REMOTE:-origin}"
BRANCH="${TROLLY_METRICS_BRANCH:-trainer/metrics}"
CKPT_ROOT="${CHECKPOINT_DIR:-checkpoints/gpu_train_orchestrator}"
ENDED_AT="$(date -Is)"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"

scrub() {
  local home_re user_re
  home_re="$(printf '%s' "$HOME" | sed 's/[]\/$*.^[]/\\&/g')"
  user_re="$(printf '%s' "${USER:-$(id -un)}" | sed 's/[]\/$*.^[]/\\&/g')"
  sed -e "s/${home_re}/~/g" -e "s/${user_re}/<user>/g" \
      -e 's#https\?://[^/@ ]*@#https://<redacted>@#g'
}

json_str() {
  local s=${1//\\/\\\\}
  s=${s//\"/\\\"}
  printf '"%s"' "$s"
}

STAGE="$(mktemp -d)"
cleanup() { rm -rf "$STAGE"; }
trap cleanup EXIT

PROGRESS_FRESH=false
if [[ -n "$(find "$CKPT_ROOT/progress.json" -newermt "$STARTED_AT" 2>/dev/null)" ]]; then
  PROGRESS_FRESH=true
  scrub <"$CKPT_ROOT/progress.json" >"$STAGE/progress.json"
fi

{
  printf '['
  first=1
  while IFS= read -r -d '' fp; do
    rel="${fp#"$CKPT_ROOT"/}"
    [[ $first -eq 1 ]] || printf ','
    first=0
    printf '\n{"sidecar":%s,"fingerprint":%s}' "$(json_str "$rel")" "$(scrub <"$fp")"
  done < <(find "$CKPT_ROOT" -name 'latest.fingerprint.json' -print0 2>/dev/null | sort -z)
  printf '\n]\n'
} >"$STAGE/fingerprints.json"

if [[ -f "$RUN_LOG" ]]; then
  grep -E 'gpu_train_orchestrator:|^ticks:|^replay:|^feed:|^seed:|^tagged:|^git:|^=== |  checkpoint |  done |  replay_samples |  benchmark |  fingerprint |progress:|outside working hours|continue training locally|ClickHouse|^steering:|^feeder_steering:|gaussian reset|resumed gaussian|TROLLY_RESET_GAUSSIAN|  restored best|  resumed best_bench|resumed gaussian update_count|error|warn|bails|panicked|Killed|out of memory|--> |could not compile|falling back|refusing stale|help: consider' "$RUN_LOG" \
    | grep -vE '^\s*(Compiling|Checking|Downloaded|Downloading) ' \
    | tail -n 400 | scrub >"$STAGE/metrics.log"
  tail -n 40 "$RUN_LOG" | grep -vE '^\s*(Compiling|Checking|Downloaded|Downloading) ' \
    | scrub >"$STAGE/tail.log"
fi

HEAD_SHA="${TROLLY_RUN_GIT_HEAD:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}"
HEAD_BRANCH="$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
TRAIN_ENV_SHA="${TROLLY_RUN_TRAIN_ENV_BLOB:-$(git hash-object crates/trolly-gym/train.env 2>/dev/null || echo none)}"
DEVICE_LINE="$(grep -m1 -oE 'device=[^ ]+' "$RUN_LOG" 2>/dev/null || true)"
STEERING="$(grep -E '^steering: ' "$RUN_LOG" 2>/dev/null | sed 's/^steering: //' | scrub || true)"

{
  printf '{\n'
  printf '  "started_at": %s,\n' "$(json_str "$STARTED_AT")"
  printf '  "ended_at": %s,\n' "$(json_str "$ENDED_AT")"
  printf '  "mode": %s,\n' "$(json_str "$MODE")"
  printf '  "exit_code": %s,\n' "$EXIT_CODE"
  printf '  "progress_written_this_run": %s,\n' "$PROGRESS_FRESH"
  printf '  "git_head": %s,\n' "$(json_str "$HEAD_SHA")"
  printf '  "git_branch": %s,\n' "$(json_str "$HEAD_BRANCH")"
  printf '  "train_env_blob": %s,\n' "$(json_str "$TRAIN_ENV_SHA")"
  printf '  "device": %s,\n' "$(json_str "${DEVICE_LINE#device=}")"
  printf '  "steering": %s\n' "$(json_str "$STEERING")"
  printf '}\n'
} >"$STAGE/run.json"

summary_field() {
  grep -oE "\"$1\": *(\"[^\"]*\"|[^,}]*)" "$STAGE/progress.json" 2>/dev/null \
    | head -1 | sed -E 's/^[^:]*: *//; s/^"//; s/"$//'
}
BENCH_SUMMARY=""
if [[ -f "$STAGE/progress.json" ]] && command -v python3 >/dev/null 2>&1; then
  BENCH_SUMMARY="$(python3 - "$STAGE/progress.json" <<'PY' 2>/dev/null || true
import json, sys
try:
    p = json.load(open(sys.argv[1]))
except Exception:
    sys.exit(0)
bench = p.get("benchmark_results") or {}
ev_scores = p.get("evolve_bench_score") or {}
ho_scores = p.get("holdout_bench_score") or {}
parts = []
for arch, rows in sorted(bench.items()):
    if not isinstance(rows, list) or not rows:
        continue
    ex = [float(r["excess_reward"]) for r in rows if isinstance(r, dict) and "excess_reward" in r]
    if not ex:
        continue
    mean_ex = sum(ex) / len(ex)
    min_ex = min(ex)
    score = mean_ex + 0.5 * min(0.0, min_ex)
    if arch in ev_scores or arch in ho_scores:
        ev = f"{float(ev_scores[arch]):.1f}" if arch in ev_scores else "n/a"
        ho = f"{float(ho_scores[arch]):.1f}" if arch in ho_scores else "n/a"
        parts.append(f"{arch}:evolve={ev}/holdout={ho}(min={min_ex:.1f})")
    else:
        parts.append(f"{arch}:{score:.1f}(min={min_ex:.1f})")
print(";".join(parts))
PY
)"
fi
HIST_LINE="$(printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s' \
  "$STAMP" "$EXIT_CODE" "$MODE" "${HEAD_SHA:0:12}" "${DEVICE_LINE#device=}" \
  "$(summary_field budget_secs)" "$(summary_field ticks_written)" \
  "$(summary_field microstructure_mean_action_vs_hold)" "$(summary_field matrix_last_nes_dist)" \
  "$BENCH_SUMMARY")"

publish_once() {
  local parent="" idx tree commit
  if git fetch -q "$REMOTE" "+refs/heads/$BRANCH:refs/remotes/$REMOTE/$BRANCH" 2>/dev/null; then
    parent="$(git rev-parse -q --verify "refs/remotes/$REMOTE/$BRANCH^{commit}" || true)"
  fi
  idx="$(mktemp)"
  rm -f "$idx"
  export GIT_INDEX_FILE="$idx"
  if [[ -n "$parent" ]]; then
    git read-tree "$parent"
  else
    git read-tree --empty
  fi

  local hist
  hist="$(mktemp)"
  if [[ -n "$parent" ]] && git cat-file -e "$parent:history.tsv" 2>/dev/null; then
    git show "$parent:history.tsv" >"$hist"
    # Upgrade legacy 9-column header in-place to include bench_score.
    if head -1 "$hist" | grep -qv 'bench_score'; then
      sed -i '1s/$/\tbench_score/' "$hist"
    fi
  else
    printf 'stamp\texit\tmode\thead\tdevice\tbudget_secs\tticks\tmicro_mean_action/hold\tmatrix_nes_dist\tbench_score\n' >"$hist"
  fi
  printf '%s\n' "$HIST_LINE" >>"$hist"

  add() { git update-index --add --cacheinfo "100644,$(git hash-object -w "$1"),$2"; }
  git rm -q --cached -r --ignore-unmatch latest >/dev/null
  for f in "$STAGE"/*; do
    [[ -f "$f" ]] || continue
    add "$f" "runs/$STAMP/$(basename "$f")"
    add "$f" "latest/$(basename "$f")"
  done
  add "$hist" history.tsv
  rm -f "$hist"

  tree="$(git write-tree)"
  unset GIT_INDEX_FILE
  rm -f "$idx"
  local msg="metrics: $STAMP exit=$EXIT_CODE mode=$MODE head=${HEAD_SHA:0:12}"
  if [[ -n "$parent" ]]; then
    commit="$(git commit-tree "$tree" -p "$parent" -m "$msg")"
  else
    commit="$(git commit-tree "$tree" -m "$msg")"
  fi
  git push -q "$REMOTE" "$commit:refs/heads/$BRANCH"
}

for attempt in 1 2 3 4; do
  if publish_once; then
    echo "metrics: published $STAMP to $REMOTE/$BRANCH" >&2
    exit 0
  fi
  echo "warn: metrics publish attempt $attempt failed; retrying" >&2
  sleep $((attempt * 4))
done
echo "warn: could not publish metrics to $REMOTE/$BRANCH; run log stays at $RUN_LOG" >&2
exit 0
