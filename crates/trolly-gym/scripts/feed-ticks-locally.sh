#!/usr/bin/env bash
# Job 1 of the split host cron: ingest live/sim ticks into ClickHouse
# (`trolly.ticks`) and maintain tagged slices (`trolly.replay_slices`),
# independently of GPU training and without libtorch/ROCm dependencies.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$ROOT"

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

SELF="$ROOT/crates/trolly-gym/scripts/feed-ticks-locally.sh"
SCRIPTS="$ROOT/crates/trolly-gym/scripts"

if [[ -z "${TROLLY_FEED_SYNCED:-}" ]]; then
  before="$(git hash-object "$SELF" 2>/dev/null || true)"
  sync_repo_with_upstream
  export TROLLY_FEED_SYNCED=1
  if [[ "$(git hash-object "$SELF" 2>/dev/null || true)" != "$before" ]]; then
    echo "feed-ticks-locally.sh changed upstream; re-executing" >&2
    exec bash "$SELF" "$@"
  fi
fi

SUBCMD="${1:-feed}"
if [[ $# -gt 0 ]]; then
  shift
fi

STARTED_AT="$(date -Is)"
LOG_DIR="${TROLLY_FEED_LOG_DIR:-$HOME/logs/trolly-feed}"
mkdir -p "$LOG_DIR"
RUN_LOG="$LOG_DIR/$(date -u +%Y%m%dT%H%M%SZ)-${SUBCMD}.log"
exec 3>&1 4>&2
exec > >(tee -a "$RUN_LOG") 2>&1
TEE_PID=$!

publish_on_exit() {
  local code=$?
  exec 1>&3 2>&4
  wait "$TEE_PID" 2>/dev/null || sleep 1
  # Feeder runs frequently; keep trainer/metrics noise-free unless opted in.
  if [[ "${TROLLY_PUBLISH_FEED_METRICS:-0}" == "1" && "$SUBCMD" != "probe" ]]; then
    "$SCRIPTS/publish-train-metrics.sh" "$RUN_LOG" "$code" "$STARTED_AT" "--feed-${SUBCMD}" || true
  fi
}
trap publish_on_exit EXIT

# Committed knobs from train.env fill only variables the host left unset.
FEED_ENV_KEYS=(
  TROLLY_CLICKHOUSE_WAIT_SECS
  TROLLY_FEED_SOURCE
  TROLLY_FEED_SYMBOLS
  TROLLY_FEED_DURATION_SECS
  TROLLY_FEED_INTERVAL_MS
  TROLLY_FEED_SIM_STEPS
  TROLLY_FEED_TAGS
  TROLLY_FEED_AUTO_TAG_BLACK_SWAN
  TROLLY_BLACK_SWAN_RETURN_BPS
  TROLLY_BLACK_SWAN_SPREAD_BPS
  TROLLY_FEED_SEED_BLACK_SWAN
  TROLLY_FEED_SEED_SYMBOL
  TROLLY_BINANCE_REST_URL
  TROLLY_BINANCE_WS_URL
)
load_feed_env() {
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
  for key in "${FEED_ENV_KEYS[@]}"; do
    if [[ -n "${!key:-}" ]]; then
      summary+=("$key=${!key}(host)")
    elif [[ -n "${repo[$key]:-}" ]]; then
      export "$key=${repo[$key]}"
      summary+=("$key=${repo[$key]}(repo)")
    fi
  done
  echo "feeder_steering: ${summary[*]:-none}"
}
load_feed_env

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
  echo "error: ClickHouse is not reachable at $CH_URL after ${CLICKHOUSE_WAIT_SECS}s" >&2
  if command -v docker >/dev/null 2>&1; then
    docker compose -f "$COMPOSE" ps >&2 || true
    docker logs trolly-clickhouse --tail 40 >&2 || true
  fi
  exit 1
fi

BIN="$ROOT/target/release/tick_feeder"
if [[ "${TROLLY_SKIP_BUILD:-0}" != "1" ]]; then
  if ! cargo build --release -p trolly-gym --bin tick_feeder; then
    echo "warn: release build of tick_feeder failed; falling back to existing binary" >&2
  fi
fi
if [[ ! -x "$BIN" ]]; then
  echo "error: no tick_feeder binary at $BIN" >&2
  exit 1
fi

# Idempotently seed baseline black-swan training + held-out benchmark slices when enabled.
if [[ "$SUBCMD" == "feed" && "${TROLLY_FEED_SEED_BLACK_SWAN:-0}" == "1" ]]; then
  "$BIN" seed-black-swan --symbol "${TROLLY_FEED_SEED_SYMBOL:-SYNTHUSDT}"
fi

"$BIN" "$SUBCMD" "$@"
