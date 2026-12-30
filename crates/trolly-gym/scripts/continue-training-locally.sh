#!/usr/bin/env bash
# Drive the local continue-training / weekday GPU loop.
# Always git-fetch first so this host picks up commits cloud agents pushed.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$ROOT"

# Fetch origin, then rebase onto the tracked upstream when the tree is clean.
# Never reset --hard, never rebase -i, never --no-verify. Dirty tree: fetch + warn.
sync_repo_with_upstream() {
  if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "warn: not a git work tree; skipping fetch" >&2
    return 0
  fi
  if ! git fetch origin; then
    echo "warn: git fetch origin failed; continuing with local tree" >&2
    return 0
  fi
  if ! git diff --quiet || ! git diff --cached --quiet; then
    echo "warn: uncommitted changes; fetched but skipping rebase so local work is not destroyed" >&2
    return 0
  fi
  if ! git rev-parse --abbrev-ref --symbolic-full-name '@{u}' >/dev/null 2>&1; then
    echo "warn: no upstream tracking branch; fetched but skipping rebase" >&2
    return 0
  fi
  if ! git rebase '@{u}'; then
    echo "warn: git rebase @{u} failed; aborting rebase and continuing with local tree" >&2
    git rebase --abort >/dev/null 2>&1 || true
    return 0
  fi
}

SELF="$ROOT/crates/trolly-gym/scripts/continue-training-locally.sh"
SCRIPTS="$ROOT/crates/trolly-gym/scripts"

# Re-exec after the rebase so this run uses the scripts and train.env that
# cloud automations just pushed, not the copy bash already started reading.
if [[ -z "${TROLLY_SYNCED:-}" ]]; then
  before="$(git hash-object "$SELF" 2>/dev/null || true)"
  sync_repo_with_upstream
  export TROLLY_SYNCED=1
  EXPECTED_TRAIN_BRANCH="${TROLLY_TRAIN_GIT_BRANCH:-integrate/orchestrator-branches}"
  cur_branch="$(git rev-parse --abbrev-ref HEAD 2>/dev/null || echo unknown)"
  if [[ "$cur_branch" != "$EXPECTED_TRAIN_BRANCH" ]]; then
    echo "warn: on branch $cur_branch; cloud train.env steering lands on $EXPECTED_TRAIN_BRANCH — checkout with clean tree or set upstream so rebase applies it" >&2
  fi
  if [[ "$(git hash-object "$SELF" 2>/dev/null || true)" != "$before" ]]; then
    echo "continue-training-locally.sh changed upstream; re-executing" >&2
    exec bash "$SELF" "$@"
  fi
fi

MODE="--continue"
ORCH_MODE=""
case "${1:-}" in
  --once|--continue|--continue-local|--daemon|--probe)
    MODE="$1"
    ORCH_MODE="$1"
    ;;
  --plateau-24h)
    # Manual host experiment label (metrics only); orchestrator runs --continue.
    MODE="--plateau-24h"
    ORCH_MODE="--continue"
    ;;
  --cfc-liquid-24h|--plateau-allweather-24h)
    # Host manual labels (metrics); orchestrator runs --continue. Duration,
    # plateau patience, and arch filter come from host .env.gpu when set.
    MODE="$1"
    ORCH_MODE="--continue"
    ;;
  "") ORCH_MODE="--continue" ;;
  *) echo "unknown argument: $1 (expected --once|--continue|--continue-local|--daemon|--probe|--plateau-24h|--cfc-liquid-24h|--plateau-allweather-24h)" >&2; exit 2 ;;
esac

# Run log feeds publish-train-metrics.sh, which pushes a scrubbed summary to
# the `trainer/metrics` branch on exit (TROLLY_PUBLISH_METRICS=0 disables).
STARTED_AT="$(date -Is)"
LOG_DIR="${TROLLY_TRAIN_LOG_DIR:-$HOME/logs/trolly-train}"
mkdir -p "$LOG_DIR"
RUN_LOG="$LOG_DIR/$(date -u +%Y%m%dT%H%M%SZ)-${MODE#--}.log"
exec 3>&1 4>&2
exec > >(tee -a "$RUN_LOG") 2>&1
TEE_PID=$!

publish_on_exit() {
  local code=$?
  exec 1>&3 2>&4
  wait "$TEE_PID" 2>/dev/null || sleep 1
  if [[ "$MODE" == "--probe" || "${TROLLY_PUBLISH_METRICS:-1}" == "0" ]]; then
    return
  fi
  if grep -q 'outside working hours' "$RUN_LOG" 2>/dev/null; then
    return
  fi
  "$SCRIPTS/publish-train-metrics.sh" "$RUN_LOG" "$code" "$STARTED_AT" "$MODE" || true
}
trap publish_on_exit EXIT

# Committed knobs from train.env fill only variables the host left unset.
# Values are assigned literally (never eval'd) and limited to this allowlist.
TRAIN_ENV_KEYS=(
  TROLLY_TRAIN_JOBS
  TROLLY_TRAIN_DURATION_SECS
  TROLLY_CHECKPOINT_INTERVAL_SECS
  TROLLY_TRAIN_DEVICE
  TROLLY_TRAIN_GPU_MATCH
  TROLLY_CLICKHOUSE_WAIT_SECS
  TROLLY_TRAIN_DATA_MODE
  TROLLY_REPLAY_SYMBOL
  TROLLY_REPLAY_TAGS
  TROLLY_REPLAY_TAG_WEIGHTS
  TROLLY_REPLAY_RECENT_TICKS
  TROLLY_REPLAY_MAX_TICKS_PER_SLICE
  TROLLY_REPLAY_BALANCE_BY_SYMBOL
  TROLLY_BENCHMARK_TAGS
  TROLLY_TRAIN_ON_BENCHMARKS
  TROLLY_ALLOW_SEED_IF_EMPTY
  TROLLY_MICROSTRUCTURE_ARCHS
  TROLLY_EPISODES_PER_UPDATE
  TROLLY_INVENTORY_RISK_AVERSION
  TROLLY_RESET_GAUSSIAN_CHECKPOINT
  TROLLY_RESET_GAUSSIAN_SLICES
  TROLLY_LR_DECAY_UPDATES
  TROLLY_PLATEAU_PATIENCE
  TROLLY_PLATEAU_MIN_DELTA
  TROLLY_PLATEAU_WARMUP_SECS
)
load_train_env() {
  local file="$ROOT/crates/trolly-gym/train.env" line key val
  local -A repo=()
  local -a summary=()
  if [[ -f "$file" ]]; then
    while IFS= read -r line || [[ -n "$line" ]]; do
      line="${line%%#*}"
      [[ "$line" =~ ^[[:space:]]*([A-Z_][A-Z0-9_]*)[[:space:]]*=[[:space:]]*(.*[^[:space:]])?[[:space:]]*$ ]] || continue
      key="${BASH_REMATCH[1]}"
      val="${BASH_REMATCH[2]:-}"
      val="${val#[\"\']}"
      val="${val%[\"\']}"
      repo["$key"]="$val"
    done <"$file"
  fi
  for key in "${TRAIN_ENV_KEYS[@]}"; do
    if [[ -n "${!key:-}" ]]; then
      summary+=("$key=${!key}(host)")
    elif [[ -n "${repo[$key]:-}" ]]; then
      export "$key=${repo[$key]}"
      summary+=("$key=${repo[$key]}(repo)")
    fi
  done
  echo "steering: ${summary[*]:-none}"
}
load_train_env

# The tick feeder timer rebases this same checkout every 15 min, so HEAD and
# train.env can move mid-slice; publish reports what this slice trained with.
export TROLLY_RUN_GIT_HEAD="$(git rev-parse HEAD 2>/dev/null || echo unknown)"
export TROLLY_RUN_TRAIN_ENV_BLOB="$(git hash-object crates/trolly-gym/train.env 2>/dev/null || echo none)"

export LIBTORCH_USE_PYTORCH="${LIBTORCH_USE_PYTORCH:-1}"
export LIBTORCH_BYPASS_VERSION_CHECK="${LIBTORCH_BYPASS_VERSION_CHECK:-1}"
export TROLLY_TRAIN_DURATION_SECS="${TROLLY_TRAIN_DURATION_SECS:-120}"
TORCH_LIB="${HOME}/.local/lib/python3.10/site-packages/torch/lib"
if [[ -d "$TORCH_LIB" ]]; then
  export LD_LIBRARY_PATH="${TORCH_LIB}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
CH_URL="${TROLLY_CLICKHOUSE_URL:-http://127.0.0.1:8123}"
CH_PING="${CH_URL%/}/ping"
COMPOSE="$ROOT/crates/trolly-gym/clickhouse/docker-compose.yml"
CLICKHOUSE_WAIT_SECS="${TROLLY_CLICKHOUSE_WAIT_SECS:-180}"

clickhouse_ping_ok() {
  curl -fsS --connect-timeout 2 --max-time 5 "$CH_PING" >/dev/null 2>&1
}

wait_for_clickhouse() {
  local attempts=$((CLICKHOUSE_WAIT_SECS * 2))
  local n=0
  while (( n < attempts )); do
    if clickhouse_ping_ok; then
      echo "ClickHouse reachable at $CH_URL (after $((n / 2))s)" >&2
      return 0
    fi
    sleep 0.5
    ((n++)) || true
  done
  return 1
}

clickhouse_diagnostics() {
  echo "error: ClickHouse is not reachable at $CH_URL after ${CLICKHOUSE_WAIT_SECS}s" >&2
  if command -v docker >/dev/null 2>&1; then
    docker compose -f "$COMPOSE" ps >&2 || true
    docker logs trolly-clickhouse --tail 40 >&2 || true
  fi
}

if ! clickhouse_ping_ok; then
  if ! command -v docker >/dev/null 2>&1; then
    echo "error: ClickHouse is not reachable at $CH_URL and docker is not available" >&2
    exit 1
  fi
  echo "starting ClickHouse via docker compose..." >&2
  if ! docker compose -f "$COMPOSE" up -d --wait --wait-timeout "$CLICKHOUSE_WAIT_SECS" 2>/dev/null; then
    docker compose -f "$COMPOSE" up -d
  fi
fi
if ! wait_for_clickhouse; then
  clickhouse_diagnostics
  exit 1
fi
# Rebuild from the synced tree so trainer changes pushed upstream take effect.
# A failed --features torch build must not fall back to a stale binary: that
# silently trains the previous architecture and clobbers latest.safetensors.
BIN="$ROOT/target/release/gpu_train_orchestrator"
if [[ "${TROLLY_SKIP_BUILD:-0}" != "1" ]]; then
  if ! cargo build --release -p trolly-gym --features torch --bin gpu_train_orchestrator; then
    echo "error: release build of gpu_train_orchestrator failed; refusing stale binary" >&2
    exit 1
  fi
fi
if [[ ! -x "$BIN" ]]; then
  echo "error: no gpu_train_orchestrator binary at $BIN" >&2
  exit 1
fi
if [[ -z "$ORCH_MODE" ]]; then
  ORCH_MODE="$MODE"
fi
"$BIN" "$ORCH_MODE"
