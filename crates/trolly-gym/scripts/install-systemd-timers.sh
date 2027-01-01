#!/usr/bin/env bash
# Install/update systemd user units on pop-os:
#   1. trolly-tick-feeder.{service,timer}  (Job 1: ticker feeder + slice tagger)
#   2. trolly-gpu-train.{service,timer}    (Job 2: GPU replay-buffer trainer)
#   3. trolly-paper-trader.service         (optional paper_trader daemon; opt-in only)
#
# Usage:
#   crates/trolly-gym/scripts/install-systemd-timers.sh [--sanity-check] [--with-paper-trader]
#
# Default (no flags): training-only. Installs/enables tick-feeder + gpu-train
# timers. Does NOT install, enable, or start paper_trader.
#
# With --with-paper-trader:
#   - Also install trolly-paper-trader.service into the user unit dir
#   - systemctl --user enable --now trolly-paper-trader.service
#   The unit's ExecStartPre --probe is a hard gate (missing weekday
#   gaussian_liquid/best.safetensors or release binary fails start).
#   Default training-only installs still skip this unit.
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
WITH_PAPER_TRADER=0
for arg in "$@"; do
  case "$arg" in
    --sanity-check) SANITY_CHECK=1 ;;
    --with-paper-trader) WITH_PAPER_TRADER=1 ;;
    -h|--help)
      sed -n '2,/^set -euo pipefail$/p' "$0" | sed '$d'
      exit 0
      ;;
    *)
      echo "unknown argument: $arg (expected --sanity-check, --with-paper-trader, or -h|--help)" >&2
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

if [[ "$WITH_PAPER_TRADER" == "1" ]]; then
  install -m 0644 "$UNIT_SRC/trolly-paper-trader.service" "$UNIT_DST/trolly-paper-trader.service"
  echo "installed $UNIT_DST/trolly-paper-trader.service"
fi

systemctl --user daemon-reload
systemctl --user enable --now trolly-tick-feeder.timer trolly-gpu-train.timer
if [[ "$WITH_PAPER_TRADER" == "1" ]]; then
  systemctl --user enable --now trolly-paper-trader.service
fi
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
