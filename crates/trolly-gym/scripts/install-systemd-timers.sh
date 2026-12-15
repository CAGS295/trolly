#!/usr/bin/env bash
# Install/update both host systemd user timers on pop-os:
#   1. trolly-tick-feeder.{service,timer}  (Job 1: ticker feeder + slice tagger)
#   2. trolly-gpu-train.{service,timer}    (Job 2: GPU replay-buffer trainer)
#
# Usage:
#   crates/trolly-gym/scripts/install-systemd-timers.sh [--sanity-check]
#
# With --sanity-check:
#   - Triggers trolly-tick-feeder.service via systemd to verify the unit end-to-end
#   - Prints `tick_feeder probe` and `tick_feeder slices`
#   - Runs a short GPU trainer slice via `continue-training-locally.sh --continue`
#     (30s by default; overrides weekday working-hours gate so weekend checks work)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
SCRIPTS="$ROOT/crates/trolly-gym/scripts"
UNIT_SRC="$ROOT/crates/trolly-gym/systemd"
UNIT_DST="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"

SANITY_CHECK=0
for arg in "$@"; do
  case "$arg" in
    --sanity-check) SANITY_CHECK=1 ;;
    -h|--help)
      sed -n '2,14p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $arg (expected --sanity-check)" >&2
      exit 2
      ;;
  esac
done

mkdir -p "$UNIT_DST"
for unit in \
  trolly-tick-feeder.service \
  trolly-tick-feeder.timer \
  trolly-gpu-train.service \
  trolly-gpu-train.timer; do
  install -m 0644 "$UNIT_SRC/$unit" "$UNIT_DST/$unit"
  echo "installed $UNIT_DST/$unit"
done

systemctl --user daemon-reload
systemctl --user enable --now trolly-tick-feeder.timer trolly-gpu-train.timer
systemctl --user list-timers --all 'trolly-*' --no-pager

if [[ "$SANITY_CHECK" == "1" ]]; then
  echo
  echo "=== Sanity check 1/3: systemd trolly-tick-feeder.service ==="
  systemctl --user start --wait trolly-tick-feeder.service
  systemctl --user status trolly-tick-feeder.service --no-pager || true

  echo
  echo "=== Sanity check 2/3: ClickHouse ticks & tagged slices ==="
  "$ROOT/target/release/tick_feeder" probe
  "$ROOT/target/release/tick_feeder" slices

  echo
  echo "=== Sanity check 3/3: GPU trainer replay-buffer slice (${TROLLY_SANITY_TRAIN_SECS:-30}s) ==="
  if [[ -f "$ROOT/.env.gpu" ]]; then
    set -a
    # shellcheck disable=SC1091
    source "$ROOT/.env.gpu"
    set +a
  fi
  TROLLY_TRAIN_DURATION_SECS="${TROLLY_SANITY_TRAIN_SECS:-30}" \
    TROLLY_TRAIN_DATA_MODE=replay \
    "$SCRIPTS/continue-training-locally.sh" --continue
fi
