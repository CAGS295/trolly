# Paper trading (`paper_trader`)

Long-running daemon: gym-free CfC (`best.safetensors`) → sizer → `RiskGuard` → fill → JSONL ledger. Default is **local L1 paper-fill**. Binance Demo WS is a separate opt-in.

The default training systemd install (`install-systemd-timers.sh` with no extra flags) does **not** install, enable, or start `paper_trader`.

## Modes

| Mode | How | What it does |
| --- | --- | --- |
| Local L1 paper-fill (default) | no `--execute-demo-orders`, `RUN_BINANCE_DEMO_ORDERS=0` | Public Binance depth feed; fills simulated against live top-of-book (fee bps, optional latency). No demo credentials. |
| Binance Demo WS | `--execute-demo-orders` **and** `RUN_BINANCE_DEMO_ORDERS=1` | Places orders on Binance Demo WS (`order.place`). Both the CLI flag and the env guard are required; either one alone stays local or refuses to start. |

The shipped user unit does **not** pass `--execute-demo-orders`. Demo mode needs both a unit `ExecStart` edit (`--execute-demo-orders`) **and** `RUN_BINANCE_DEMO_ORDERS=1` in the env file.

## Environment

Optional file (dash-prefix in the unit, so missing is fine):

`~/.config/trolly/paper-trader.env`

| Variable | Required when | Notes |
| --- | --- | --- |
| `RUN_BINANCE_DEMO_ORDERS` | always present in the unit as `0` | Set `1` in the env file only for Demo WS. Unit `EnvironmentFile=` overrides the unit default. |
| `DEMO_BINANCE_KEY` | Demo WS only | Demo API key. Unused in local paper-fill. |
| `DEMO_BINANCE_SECRET` | Demo WS only | Demo API secret. Unused in local paper-fill. |

Local paper-fill needs none of the demo keys.

## Ledger

Working directory is `%h/trolly`. Ledger path (relative):

`checkpoints/paper_trader/ledger.jsonl`

Inspect without starting the daemon:

```bash
scripts/read-paper-metrics.sh checkpoints/paper_trader/ledger.jsonl
```

Prints net PnL, max drawdown, fill count, turnover, mean slippage bps, and `risk_trip` reasons.

## Kill-switch recovery (`RiskGuard`)

Drawdown / daily-loss trips **latch**. After a trip:

- risk-**increasing** orders are blocked (`RiskDecision::Flatten`)
- flatten toward inventory 0 is still allowed
- each trip is appended to the ledger as `risk_trip`

The latch lives in process memory (`RiskGuard::reset_kill_switch` rebases peak / session-start equity so the same trough does not immediately re-trip). There is no CLI reset: **restart the user service** to construct a fresh `RiskGuard`. The JSONL ledger is kept.

```bash
systemctl --user restart trolly-paper-trader.service
```

Default CLI risk limits leave drawdown / daily-loss **disabled** (non-positive caps). Trips still show up if those limits are set in code or a future flag.

## Install the user service (opt-in)

Build the release binary first (`cargo +stable build --release --bin paper_trader`), then:

```bash
crates/trolly-gym/scripts/install-systemd-timers.sh --with-paper-trader
```

That copies `crates/trolly-gym/systemd/trolly-paper-trader.service` into `$XDG_CONFIG_HOME/systemd/user` (or `~/.config/systemd/user`) and runs:

```bash
systemctl --user enable --now trolly-paper-trader.service
```

The unit runs `paper_trader --probe` as a hard `ExecStartPre` before the daemon; see [Checkpoint probe](#checkpoint-probe-no-network). Training timers are still installed/enabled on this path. `--with-paper-trader` can be combined with `--sanity-check`.

Default training-only install (no paper trader):

```bash
crates/trolly-gym/scripts/install-systemd-timers.sh
```

## Disable / stop

```bash
systemctl --user stop trolly-paper-trader.service
systemctl --user disable trolly-paper-trader.service
```

Stopping does not uninstall the unit file. Training timers are independent and keep running.

## Checkpoint probe (no network)

Load `best.safetensors` (then `latest` / `final`) and print one finite `a_t` without opening a ledger or constructing a demo backend:

```bash
target/release/paper_trader --probe --checkpoint-dir checkpoints/gpu_train_orchestrator/microstructure/gaussian_liquid
```

Does not require `RUN_BINANCE_DEMO_ORDERS`. The user unit runs this same `--probe` as a hard `ExecStartPre` (no `-` prefix, no `--execute-demo-orders`) before `ExecStart`. Working directory is `%h/trolly`, so the checkpoint dir is relative. A failed pre-start means the release binary or weekday `gaussian_liquid/best.safetensors` is missing or corrupt: build with `cargo +stable build --release --bin paper_trader`, wait for a training slice to write the checkpoint, then `systemctl --user restart trolly-paper-trader.service`. Default training install without `--with-paper-trader` still does not enable this unit.
