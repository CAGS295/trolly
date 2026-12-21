# trolly-gym

Training gym scaffold for reinforcement learning over trolly market streams.

## Default build (no libtorch / no ONNX Runtime)

CI and the default workspace build do **not** link libtorch or ONNX Runtime:

```bash
cargo check -p trolly-gym
cargo test -p trolly-gym
```

## Libtorch build (`torch` feature)

Libtorch integration lives in `src/libtorch.rs` and is compiled only with the
`torch` feature. You must install [libtorch](https://pytorch.org/get-started/locally/)
and point the build at it (typically via `LIBTORCH` or `LIBTORCH_USE_PYTORCH=1`).

```bash
export LIBTORCH_USE_PYTORCH=1   # or LIBTORCH=/path/to/libtorch
cargo check -p trolly-gym --features torch
cargo test -p trolly-gym --features torch
```

The optional `tch` crate is pulled in only when `--features torch` is set.

## ONNX Runtime inference build (`ort` feature)

Live inference can use an exported ONNX actor model without libtorch:

```bash
cargo test -p trolly-gym --features ort --test onnx_policy

export ONNX_MODEL_PATH=checkpoints/microstructure_train/policy.onnx
export ORT_DYLIB_PATH=/path/to/libonnxruntime.so  # omit when it is on the loader path
export WINDOW_FRAMES=1
cargo run -p trolly-gym --features ort --example checkpoint_policy_harness
```

`OnnxPolicy` expects a static actor graph with one `f32` input shaped
`[1, obs_dim]`, where `obs_dim = 7 * WINDOW_FRAMES` for the current
microstructure stream features. The first output must contain at least three
logits ordered as `Hold`, `Buy`, `Sell`; the provider returns the argmax action
and falls back to `Hold` if inference fails through the `PolicyProvider` trait.

`OnnxGaussianMeanPolicy` is the optional Gaussian μ path (WP-038). It loads a
static `[1, V×5] → [1]` or `[1,1]` head, clamps μ onto `(-1, 1)`, and quantizes
through [`Action::quantize_inventory`](src/action.rs). The 3-logit `OnnxPolicy`
path is unchanged. `execute policy-demo` selects this provider via
`ONNX_GAUSSIAN_MODEL_PATH` (after `ONNX_MODEL_PATH`) and feeds the WP-032
ladder frame.

A minimal PyTorch export flow for a trained 3-logit actor is:

```python
import torch

actor = ...  # load the trained microstructure actor head
actor.eval()
obs_dim = 7 * window_frames
dummy_obs = torch.zeros(1, obs_dim, dtype=torch.float32)
torch.onnx.export(
    actor,
    dummy_obs,
    "checkpoints/microstructure_train/policy.onnx",
    input_names=["observation"],
    output_names=["logits"],
    dynamic_axes=None,  # keep the live actor shape static
    opset_version=17,
)
```

A Gaussian μ head export stays a single static scalar (or `[1,1]`) so
`OnnxGaussianMeanPolicy` can quantize without libtorch. WP-039 writes that
graph offline via [`scripts/export_gaussian_mu_onnx.py`](scripts/export_gaussian_mu_onnx.py)
(recorded-mean stand-in, no torch) or from a weekday
`microstructure/gaussian_mlp` checkpoint (torch, does not train):

```bash
# Recorded-mean stand-in [1, V×5] → [1,1] (Gemm zeros + μ). No libtorch.
python3 crates/trolly-gym/scripts/export_gaussian_mu_onnx.py \
    --output checkpoints/microstructure/gaussian_mlp/mu.onnx \
    --mean 0.8

# Weekday gaussian_mlp latest.safetensors → static μ graph (needs torch).
python3 crates/trolly-gym/scripts/export_gaussian_mu_onnx.py \
    --checkpoint-dir checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp \
    --output checkpoints/microstructure/gaussian_mlp/mu.onnx
```

Rust default builds can write the same stand-in with
`write_recorded_mean_mu_onnx` (used by offline tests). Do **not** point either
path at `_retired_unit_lot_microstructure`.

The optional `ort` crate is pulled in only when `--features ort` is set and is
configured for dynamic loading. Set `ORT_DYLIB_PATH` when `libonnxruntime.so`
is not discoverable by the platform loader. This keeps default
`cargo test -p trolly-gym` builds free of both libtorch and ONNX Runtime.

AMD GPUs (ROCm/HIP) use the same `tch::Device::Cuda` API as NVIDIA. Set
`TROLLY_TRAIN_DEVICE=auto` (default for the orchestrator), `cpu`, `cuda`, or
`cuda:N`. The inbox `amdgpu` kernel plus a ROCm PyTorch / libtorch build with
**gfx1102** in `torch.cuda.get_arch_list()` are required for the RX 7600
(PyTorch 2.7+ ROCm wheels). `gpu_train_orchestrator` **bails** unless HIP
names a discrete RX card (`TROLLY_TRAIN_GPU_MATCH`, default `RX`) — CPU and
the iGPU are refused. The trainer searches visible HIP devices by name
(do not pin `HIP_VISIBLE_DEVICES=0`; that can hide the RX card if it is not
index 0). The user must be in the `render` and `video` groups. Training
also **bails** if ClickHouse is not reachable (`TROLLY_CLICKHOUSE_URL`,
default `http://127.0.0.1:8123`); it will not fall back to an in-memory tape.
`latest.safetensors` is overwritten every `TROLLY_CHECKPOINT_INTERVAL_SECS`
(default 60) and again when each architecture slice ends. Set the interval to
`0` to persist after every update.

## Daily local GPU training orchestrator

`gpu_train_orchestrator` trains on this machine during weekday working hours
(default Mon–Fri 09:00–17:00 local). It reuses the existing matrix-game and
microstructure WoLF-PPO sessions.

**Broad goal** (same north star as the Daily workplan orchestrator in
`WORKPLAN.md`): close the loop from GPU-trained WoLF-PPO policies to demo/live
Binance trading via trolly-stream observations, trolly-strategy actions, and
exec-crate order placement. Each `--once` window must leave a real increment
(`latest.safetensors`, `latest.fingerprint.json`, and
`checkpoints/gpu_train_orchestrator/progress.json`). Job choice prefers
incomplete stream-shaped microstructure checkpoints over matrix NES drills
unless `TROLLY_TRAIN_JOBS` overrides. The weekday window is unchanged.
Do **not** resume `checkpoints/gpu_train_orchestrator/_retired_unit_lot_microstructure/`
(old 3-logit unit-lot snap). The live microstructure job writes
`microstructure/gaussian_mlp/` (WP-033 tanh-Gaussian on the ladder). Matrix
Liquid Matching Pennies stays under `checkpoints/gpu_train_orchestrator/matrix/`
as the NES gate. Demo harnesses still load `checkpoints/microstructure_train/`
and stay on discrete `{Hold,Buy,Sell}` via
[`Action::quantize_inventory`](src/action.rs) (WP-035 deadzone map).

**Continue training locally** (`--continue-local` / `--continue` /
`TROLLY_CONTINUE_LOCAL=1` / `scripts/continue-training-locally.sh`):
`git fetch origin` and rebase onto `@{u}` when the tree is clean (fetch +
warn and skip rebase if uncommitted work would be destroyed), then ignore
the weekday window, require a reachable ClickHouse, ingest sim ticks into `trolly.ticks`,
train a `TROLLY_TRAIN_DURATION_SECS` slice (from [`train.env`](train.env);
120s if unset), and write checkpoint fingerprints. Compose file: `clickhouse/docker-compose.yml`
(`TROLLY_CLICKHOUSE_URL`, default `http://127.0.0.1:8123`).

The script re-executes itself when the rebase changed it, fills unset
`TROLLY_*` knobs from the committed `train.env`, rebuilds the release
binary from the synced tree (`TROLLY_SKIP_BUILD=1` skips), tees a run log to
`~/logs/trolly-train/`, and on exit pushes a scrubbed metrics bundle to the
`trainer/metrics` branch via `scripts/publish-train-metrics.sh`
(`TROLLY_PUBLISH_METRICS=0` disables). Read it from any checkout with
`scripts/read-train-metrics.sh`. See
[`docs/gpu-train-orchestration-flow.md`](../../docs/gpu-train-orchestration-flow.md).

```bash
export LIBTORCH_USE_PYTORCH=1
export LIBTORCH_BYPASS_VERSION_CHECK=1
./crates/trolly-gym/scripts/continue-training-locally.sh   # fetch + --continue
cargo build -p trolly-gym --features torch --release --bin gpu_train_orchestrator
./target/release/gpu_train_orchestrator --probe
./target/release/gpu_train_orchestrator --once   # no-op outside the window
./target/release/gpu_train_orchestrator --continue-local
```

Enable the user systemd timer (no root):

```bash
mkdir -p ~/.config/systemd/user
cp crates/trolly-gym/systemd/trolly-gpu-train.* ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now trolly-gpu-train.timer
```

Override hours / device with `TROLLY_WORK_START`, `TROLLY_WORK_END`,
`TROLLY_WORK_WEEKDAYS` (`1-5`), `TROLLY_TRAIN_DEVICE`, or `%h/trolly/.env.gpu`.

Host ROCm (needs sudo; keep inbox `amdgpu`, do not install DKMS on Pop!_OS):

```bash
sudo usermod -aG render,video "$USER"   # then log out/in
# Ubuntu 22.04 ROCm userspace, e.g.:
wget https://repo.radeon.com/amdgpu-install/7.2.3/ubuntu/jammy/amdgpu-install_7.2.3.70203-1_all.deb
sudo apt install ./amdgpu-install_7.2.3.70203-1_all.deb
sudo amdgpu-install -y --usecase=rocm --no-dkms
```

## Architecture

- **Observations** — normalized [`StreamEvent`](https://github.com/CAGS295/trolly/tree/main/crates/trolly-strategy) values from `trolly-stream` ingress are converted to feature vectors and kept in a rolling [`ObservationWindow`](src/observation.rs).
- **Policies** — [`PolicyProvider`](src/policy.rs) turns flattened observations into [`Action`](src/action.rs) values. Override [`PolicyProvider::decide`](src/policy.rs) to name a tracked extra symbol; default `act()` stays on the primary pair. `HoldPolicy` is the default safe baseline; `RecordedMeanActionPolicy` replays a Gaussian mean-action tape and quantizes via WP-035; torch builds can load a 3-logit `CheckpointPolicy` or a Gaussian ladder checkpoint; ONNX Runtime builds can load exported 3-logit actors with `OnnxPolicy` or a Gaussian μ head with `OnnxGaussianMeanPolicy`.
- **Actions** — discrete [`Action`](src/action.rs) values map to [`OutboundMessage`](https://github.com/CAGS295/trolly/tree/main/crates/trolly-strategy) commands and dispatch through [`StreamEgress`](https://github.com/CAGS295/trolly/tree/main/crates/trolly-strategy). Env stepping always calls `Action::dispatch`; it does not build parallel order messages. Qty is `EnvConfig.default_qty`; side is Buy/Sell/Hold; symbol is the primary pair unless `decide()` or `EnvConfig.dispatch_symbol` names a tracked extra.
- **Replay** — [`ReplayBuffer`](src/replay.rs) FIFO ring plus recency-bounded [`TrajectoryReplay`](src/replay.rs) (on-policy trajectories, age-decayed sample; not classic PER).
- **Env** — [`Env`](src/env.rs) ties ingest -> window -> policy/action step -> egress; see `tests/smoke.rs` for an offline mock flow.

## Stream Env policies and market reward (WP-023)

`Env::step` accepts either an explicit `Action` or a borrowed policy provider:

```rust
use trolly_gym::{Action, Env, EnvConfig, HoldPolicy};
use trolly_strategy::RecordingEgress;

let mut env = Env::new(EnvConfig::new("BTCUSDT"), RecordingEgress::default());
let hold = HoldPolicy;

let _ = env.step(Action::Buy); // explicit action
let _ = env.step(&hold);       // provider-selected action
```

The provider API is intentionally small:

```rust
use trolly_gym::{Action, PolicyProvider};

struct MyPolicy;

impl PolicyProvider for MyPolicy {
    fn act(&self, obs: &[f32]) -> Action {
        if obs.last().copied().unwrap_or_default() > 0.0 {
            Action::Buy
        } else {
            Action::Hold
        }
    }
}
```

`decide()` defaults to that `act()` on the primary pair. To trade a joined extra
book, return `Action::Buy.on_symbol("ETHUSDT")`. Qty is still
`EnvConfig.default_qty`; an unknown name falls back to primary. Inventory and
market reward for that step use the dispatched book's mid/spread; primary
`Env::position()` stays on the first symbol.

Stream rewards now mirror the synthetic microstructure benchmark: the env keeps
a unit inventory (`-1`, `0`, `1`) and computes
`inventory * delta_mid - spread_cost` from the latest 7-feature depth frame.
`EnvConfig::reward.spread_cost_multiplier` scales the observed spread charged
when inventory changes, and `EnvConfig::episode_steps` controls when `done`
becomes true.

With `--features torch`, `CheckpointPolicy::from_latest_checkpoint_dir(dir,
obs_dim, config)` loads `latest.safetensors` from a microstructure checkpoint
directory and chooses the argmax action for the supplied observation. This is a
CPU inference hook for local smoke tests.

With `--features ort`, `OnnxPolicy::from_model(path, obs_dim)` loads an ONNX
actor model and chooses the argmax action from the first three output logits.
`OnnxGaussianMeanPolicy::from_model(path, obs_dim, hold_deadzone)` loads a
static Gaussian μ head (`[1, V×5] → [1]` or `[1,1]`), then quantizes via
WP-035 onto `Action::dispatch`. Both `PolicyProvider` implementations return
`Hold` if runtime inference fails; load errors stay explicit so harnesses can
log and fall back before trading.

## Offline checkpoint policy harness (WP-025)

`run_offline_policy_harness` feeds injected normalized stream envelopes into
`Env`; after each matching observation, it steps a policy and dispatches through
`Action::dispatch`. This keeps checkpoint inference, hold fallback, and injected
test policies on the same egress path used by strategy execution adapters.

Default builds use the safe hold path and do not link libtorch:

```bash
cargo run -p trolly-gym --example checkpoint_policy_harness
cargo test -p trolly-gym --test smoke
```

Torch builds can load a microstructure checkpoint directory containing
`latest.safetensors`; ONNX Runtime builds can load an explicit model path:

```bash
export LIBTORCH_USE_PYTORCH=1
export LIBTORCH_BYPASS_VERSION_CHECK=1
export LD_LIBRARY_PATH="$(python3 -c 'import torch, os; print(os.path.dirname(torch.__file__))')/lib:$LD_LIBRARY_PATH"

export CHECKPOINT_DIR=checkpoints/microstructure_train/mlp
export WINDOW_FRAMES=1
cargo run -p trolly-gym --features torch --example checkpoint_policy_harness
cargo test -p trolly-gym --features torch --test train_loop \
    checkpoint_policy_harness_loads_latest_and_steps_injected_stream

export ONNX_MODEL_PATH=checkpoints/microstructure_train/policy.onnx
export ORT_DYLIB_PATH=/path/to/libonnxruntime.so
cargo run -p trolly-gym --features ort --example checkpoint_policy_harness
cargo test -p trolly-gym --features ort --test onnx_policy
```

The example is offline by default: it creates synthetic depth envelopes, uses
`RecordingEgress`, and prints the normalized `OutboundMessage` values. Point the
resulting order intents at demo execution only behind the WP-024 demo-key guards
(`RUN_BINANCE_DEMO_ORDERS=1`, demo credentials in `.env`) and the WP-026
`OrderOnlyEgress` bridge; do not wire this harness to production keys.

## Order-only execution bridge (WP-026)

Checkpoint/offline policies can be handed to the spot or USDM execution egress
adapters by wrapping the adapter in `trolly_strategy::OrderOnlyEgress`. The
wrapper is an egress-boundary filter: `Env::step` still calls
`Action::dispatch`, but only `OutboundMessage::OrderRequest` reaches the inner
execution adapter. Non-order side effects such as `Action::Hold` emitting
`Subscribe`, or custom `Raw` messages, are ignored instead of being reported as
order-placement errors.

```rust
use binance_spot_exec::SpotOrderEgress;
use trolly_gym::{Env, EnvConfig};
use trolly_strategy::OrderOnlyEgress;

let (spot_orders, _rx) = SpotOrderEgress::channel();
let env = Env::new(EnvConfig::new("BTCUSDT"), OrderOnlyEgress::new(spot_orders));
```

This handoff remains offline by default in tests: `tests/policy_execution_bridge.rs`
uses injected depth envelopes and the queue-based exec egress adapters, with no
REST clients, credentials, or live hosts. Demo order placement remains a
separate opt-in path guarded by `RUN_BINANCE_DEMO_ORDERS=1` and demo
credentials; never point checkpoint harness output at production keys.

## Guarded demo policy runner (WP-028)

The root `trolly` CLI joins the WP-025 harness, WP-026 order-only bridge, and
WP-027 policy loading behind an explicit demo runner. It feeds injected
normalized depth observations into `Env`, forwards only order intents to the
selected spot or USDM exec adapter, and logs queued order requests by default:

```bash
cargo run --bin depth_monitor -- execute policy-demo \
    --venue spot \
    --symbol BTCUSDT \
    --qty 0.01
```

`--symbol` accepts a comma-separated list (`BTCUSDT,ETHUSDT`). The first pair
is the default dispatch / inventory symbol `Action::dispatch` uses. Extra pairs
join the Hold / 3-logit observation (latest 7-D stream frame per symbol) and
can be selected for dispatch: a policy may return
`Action::Buy.on_symbol("ETHUSDT")` via `PolicyProvider::decide`, or
`--dispatch-symbol ETHUSDT` pins every step. Qty stays `--qty`; side stays the
policy Buy/Sell/Hold. Unknown names fall back to the primary pair. Synthetic
depth still emits only the primary pair. `--depth-json` and injected/subscribed
public depth can carry every listed symbol. Gaussian sources (recorded
mean-actions, torch `gaussian_mlp`, `mu.onnx`) still receive the **primary**
WP-032 `V×5` ladder so weekday checkpoints keep their `[1, V×5]` dim; they
still dispatch the primary pair unless `--dispatch-symbol` is set.
A terminal extra-symbol `FILLED` row writes that book's inventory through
[`Env::apply_fill`](src/env.rs) / `Env::position_for` (WP-051). The next
`PolicyProvider::act` on a joined ladder sees that pair's `q` (WP-052).
`--continued-depth-json` keeps that Env alive and steps more injected depth
so the continued tape consumes the fill-backed slot (WP-055). Buy/Sell from
those continued steps are drained onto the same `PolicyDemoReport.orders`
with the next `newClientOrderId` values (WP-056). Dry-run still records them
without placing. With `--execute-demo-orders` they go through the same
guarded spot/USDM adapters as the first tape; first-tape receipts stay
unchanged and continued receipts append (WP-058). `--continued-user-data-json`
then matches those new receipts / assigned `newClientOrderId`s and writes
extra-symbol `FILLED` rows into the same harness Env (WP-059). Mock
`--wait-for-user-data` frames reconcile on that same harness Env before the
continued tape (WP-057) and again after continued-tape placement so those
receipts can match without `--continued-user-data-json` (WP-060). After
second-continued-tape placement the same mock wait runs a third time so
those receipts can match without `--second-continued-user-data-json`
(WP-066). After third-continued-tape placement the same mock wait runs a
fourth time so those receipts can match without
`--third-continued-user-data-json` (WP-072). After fourth-continued-tape
placement the same mock wait runs a fifth time so those receipts can
match without `--fourth-continued-user-data-json` (WP-078). After
fifth-continued-tape placement the same mock wait runs a sixth time so
those receipts can match without `--fifth-continued-user-data-json`
(WP-084). After sixth-continued-tape placement the same mock wait runs a
seventh time so those receipts can match without
`--sixth-continued-user-data-json` (WP-090). After
seventh-continued-tape placement the same mock wait runs an eighth time so
those receipts can match without `--seventh-continued-user-data-json`
(WP-096). After eighth-continued-tape placement the same mock wait runs a
ninth time so those receipts can match without
`--eighth-continued-user-data-json` (WP-102). After
ninth-continued-tape placement the same mock wait runs a tenth time so
those receipts can match without `--ninth-continued-user-data-json`
(WP-108). After
tenth-continued-tape placement the same mock wait runs an eleventh time so
those receipts can match without `--tenth-continued-user-data-json`
(WP-114). After
eleventh-continued-tape placement the same mock wait runs a twelfth time so
those receipts can match without `--eleventh-continued-user-data-json`
(WP-120). The live
spot/USDM sockets stay open for that second collect after continued REST
place (WP-061) and a third collect after second-continued REST place
(WP-067) and a fourth collect after third-continued REST place
(WP-073) and a fifth collect after fourth-continued REST place
(WP-079) and a sixth collect after fifth-continued REST place
(WP-085) and a seventh collect after sixth-continued REST place
(WP-091) and an eighth collect after seventh-continued REST place
(WP-097) and a ninth collect after eighth-continued REST place
(WP-103) and a tenth collect after ninth-continued REST place
(WP-109) and an eleventh collect after tenth-continued REST place
(WP-115) and a twelfth collect after eleventh-continued REST place
(WP-121); tests mock the socket via
`run_spot_policy_demo_with_live_user_data_source` /
`run_usdm_policy_demo_with_live_user_data_source`. After that ninth wait
writes eighth-continued extra-symbol `FILLED` rows into the same Env,
`--ninth-continued-depth-json` steps more injected depth so the next
`act()` sees ninth-hop `q` / `position_for` (WP-104). Buy/Sell from those
ninth-continued steps drain onto the same `PolicyDemoReport.orders` with the
next `newClientOrderId` values (WP-105). With `--execute-demo-orders` those
tenth-hop requests go through the same guarded adapters; earlier receipts stay
first (WP-106). Dry-run still records them without placing. After that tenth wait
writes ninth-continued extra-symbol `FILLED` rows into the same Env,
`--tenth-continued-depth-json` steps more injected depth so the next
`act()` sees tenth-hop `q` / `position_for` (WP-110). Buy/Sell from those
tenth-continued steps drain onto the same `PolicyDemoReport.orders` with the
next `newClientOrderId` values (WP-111). With `--execute-demo-orders` those
eleventh-hop requests go through the same guarded adapters; earlier receipts stay
first (WP-112). Dry-run still records them without placing. After that eleventh wait
writes tenth-continued extra-symbol `FILLED` rows into the same Env,
`--eleventh-continued-depth-json` steps more injected depth so the next
`act()` sees eleventh-hop `q` / `position_for` (WP-116). Buy/Sell from those
eleventh-continued steps drain onto the same `PolicyDemoReport.orders` with the
next `newClientOrderId` values (WP-117). With `--execute-demo-orders` those
twelfth-hop requests go through the same guarded adapters; earlier receipts stay
first (WP-118). Dry-run still records them without placing.
`--eleventh-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-119). After
eleventh-continued-tape placement the same mock wait runs a twelfth time so
those receipts can match without `--eleventh-continued-user-data-json`
(WP-120). The live spot/USDM sockets wait again after eleventh-continued REST
place (WP-121). After that twelfth wait writes eleventh-continued extra-symbol
`FILLED` rows into the same Env, `--twelfth-continued-depth-json` steps more
injected depth so the next `act()` sees twelfth-hop `q` / `position_for`
(WP-122). Buy/Sell from those twelfth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-123). With `--execute-demo-orders` those thirteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-124). Dry-run
still records them without placing.
`--twelfth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-125). After
twelfth-continued-tape placement the same mock wait runs a thirteenth time so
those receipts can match without `--twelfth-continued-user-data-json`
(WP-126). The live spot/USDM sockets wait again after twelfth-continued REST
place (WP-127). After that thirteenth wait writes twelfth-continued extra-symbol
`FILLED` rows into the same Env, `--thirteenth-continued-depth-json` steps more
injected depth so the next `act()` sees thirteenth-hop `q` / `position_for`
(WP-128). Buy/Sell from those thirteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-129). With `--execute-demo-orders` those fourteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-130). Dry-run
still records them without placing.
`--thirteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-131). After
thirteenth-continued-tape placement the same mock wait runs a fourteenth time so
those receipts can match without `--thirteenth-continued-user-data-json`
(WP-132). The live spot/USDM sockets wait again after thirteenth-continued REST
place (WP-133). After that fourteenth wait writes thirteenth-continued extra-symbol
`FILLED` rows into the same Env, `--fourteenth-continued-depth-json` steps more
injected depth so the next `act()` sees fourteenth-hop `q` / `position_for`
(WP-134). Buy/Sell from those fourteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-135). With `--execute-demo-orders` those fifteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-136). Dry-run
still records them without placing.
`--fourteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-137). After
fourteenth-continued-tape placement the same mock wait runs a fifteenth time so
those receipts can match without `--fourteenth-continued-user-data-json`
(WP-138). The live spot/USDM sockets wait again after fourteenth-continued REST
place (WP-139). After that fifteenth wait writes fourteenth-continued extra-symbol
`FILLED` rows into the same Env, `--fifteenth-continued-depth-json` steps more
injected depth so the next `act()` sees fifteenth-hop `q` / `position_for`
(WP-140). Buy/Sell from those fifteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-141). With `--execute-demo-orders` those sixteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-142). Dry-run
still records them without placing.
`--fifteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-143). After
fifteenth-continued-tape placement the same mock wait runs a sixteenth time so
those receipts can match without `--fifteenth-continued-user-data-json`
(WP-144). The live spot/USDM sockets wait again after fifteenth-continued REST
place (WP-145). After that sixteenth wait writes fifteenth-continued extra-symbol
`FILLED` rows into the same Env, `--sixteenth-continued-depth-json` steps more
injected depth so the next `act()` sees sixteenth-hop `q` / `position_for`
(WP-146). Buy/Sell from those sixteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-147). With `--execute-demo-orders` those seventeenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-148). Dry-run
still records them without placing.
`--sixteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-149). After
sixteenth-continued-tape placement the same mock wait runs a seventeenth time so
those receipts can match without `--sixteenth-continued-user-data-json`
(WP-150). The live spot/USDM sockets wait again after sixteenth-continued REST
place (WP-151). After that seventeenth wait writes sixteenth-continued extra-symbol
`FILLED` rows into the same Env, `--seventeenth-continued-depth-json` steps more
injected depth so the next `act()` sees seventeenth-hop `q` / `position_for`
(WP-152). Buy/Sell from those seventeenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-153). With `--execute-demo-orders` those eighteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-154). Dry-run
still records them without placing.
`--seventeenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-155). After
seventeenth-continued-tape placement the same mock wait runs an eighteenth time so
those receipts can match without `--seventeenth-continued-user-data-json`
(WP-156). The live spot/USDM sockets wait again after seventeenth-continued REST
place (WP-157). After that eighteenth wait writes seventeenth-continued extra-symbol
`FILLED` rows into the same Env, `--eighteenth-continued-depth-json` steps more
injected depth so the next `act()` sees eighteenth-hop `q` / `position_for`
(WP-158). Buy/Sell from those eighteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-159). With `--execute-demo-orders` those nineteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-160). Dry-run
still records them without placing.
`--eighteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-161). After
eighteenth-continued-tape placement the same mock wait runs a nineteenth time so
those receipts can match without `--eighteenth-continued-user-data-json`
(WP-162). The live spot/USDM sockets wait again after eighteenth-continued REST
place (WP-163). After that nineteenth wait writes eighteenth-continued extra-symbol
`FILLED` rows into the same Env, `--nineteenth-continued-depth-json` steps more
injected depth so the next `act()` sees nineteenth-hop `q` / `position_for`
(WP-164). Buy/Sell from those nineteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-165). With `--execute-demo-orders` those twentieth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-166). Dry-run
still records them without placing.
`--nineteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-167). After
nineteenth-continued-tape placement the same mock wait runs a twentieth time so
those receipts can match without `--nineteenth-continued-user-data-json`
(WP-168). The live spot/USDM sockets wait again after nineteenth-continued REST
place (WP-169). After that twentieth wait writes nineteenth-continued extra-symbol
`FILLED` rows into the same Env, `--twentieth-continued-depth-json` steps more
injected depth so the next `act()` sees twentieth-hop `q` / `position_for`
(WP-170). Buy/Sell from those twentieth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-171). With `--execute-demo-orders` those twenty-first-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-172). Dry-run
still records them without placing.
`--twentieth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-173). After
twentieth-continued-tape placement the same mock wait runs a twenty-first time so
those receipts can match without `--twentieth-continued-user-data-json`
(WP-174). The live spot/USDM sockets wait again after twentieth-continued REST
place (WP-175). After that twenty-first wait writes twentieth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-first-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-first-hop `q` / `position_for`
(WP-176). Buy/Sell from those twenty-first-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-177). With `--execute-demo-orders` those twenty-second-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-178). Dry-run
still records them without placing.
`--twenty-first-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-179). After
twenty-first-continued-tape placement the same mock wait runs a twenty-second time so
those receipts can match without `--twenty-first-continued-user-data-json`
(WP-180). The live spot/USDM sockets wait again after twenty-first-continued REST
place (WP-181). After that twenty-second wait writes twenty-first-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-second-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-second-hop `q` / `position_for`
(WP-182). Buy/Sell from those twenty-second-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-183). With `--execute-demo-orders` those twenty-third-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-184). Dry-run
still records them without placing.
`--twenty-second-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-185). After
twenty-second-continued-tape placement the same mock wait runs a twenty-third time so
those receipts can match without `--twenty-second-continued-user-data-json`
(WP-186). The live spot/USDM sockets wait again after twenty-second-continued REST
place (WP-187). After that twenty-third wait writes twenty-second-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-third-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-third-hop `q` / `position_for`
(WP-188). Buy/Sell from those twenty-third-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-189). With `--execute-demo-orders` those twenty-fourth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-190). Dry-run
still records them without placing.
`--twenty-third-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-191). After
twenty-third-continued-tape placement the same mock wait runs a twenty-fourth time so
those receipts can match without `--twenty-third-continued-user-data-json`
(WP-192). The live spot/USDM sockets wait again after twenty-third-continued REST
place (WP-193). After that twenty-fourth wait writes twenty-third-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-fourth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-fourth-hop `q` / `position_for`
(WP-194). Buy/Sell from those twenty-fourth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-195). With `--execute-demo-orders` those twenty-fifth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-196). Dry-run
still records them without placing.
`--twenty-fourth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-197). After
twenty-fourth-continued-tape placement the same mock wait runs a twenty-fifth time so
those receipts can match without `--twenty-fourth-continued-user-data-json`
(WP-198). The live spot/USDM sockets wait again after twenty-fourth-continued REST
place (WP-199). After that twenty-fifth wait writes twenty-fourth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-fifth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-fifth-hop `q` / `position_for`
(WP-200). Buy/Sell from those twenty-fifth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-201). With `--execute-demo-orders` those twenty-sixth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-202). Dry-run
still records them without placing.
`--twenty-fifth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-203). After
twenty-fifth-continued-tape placement the same mock wait runs a twenty-sixth time so
those receipts can match without `--twenty-fifth-continued-user-data-json`
(WP-204). The live spot/USDM sockets wait again after twenty-fifth-continued REST
place (WP-205). After that twenty-sixth wait writes twenty-fifth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-sixth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-sixth-hop `q` / `position_for`
(WP-206). Buy/Sell from those twenty-sixth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-207). With `--execute-demo-orders` those twenty-seventh-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-208). Dry-run
still records them without placing.
`--twenty-sixth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-209). After
twenty-sixth-continued-tape placement the same mock wait runs a twenty-seventh time so
those receipts can match without `--twenty-sixth-continued-user-data-json`
(WP-210). The live spot/USDM sockets wait again after twenty-sixth-continued REST
place (WP-211). After that twenty-seventh wait writes twenty-sixth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-seventh-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-seventh-hop `q` / `position_for`
(WP-212). Buy/Sell from those twenty-seventh-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-213). With `--execute-demo-orders` those twenty-eighth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-214). Dry-run
still records them without placing.
`--twenty-seventh-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-215). After
twenty-seventh-continued-tape placement the same mock wait runs a twenty-eighth time so
those receipts can match without `--twenty-seventh-continued-user-data-json`
(WP-216). The live spot/USDM sockets wait again after twenty-seventh-continued REST
place (WP-217). After that twenty-eighth wait writes twenty-seventh-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-eighth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-eighth-hop `q` / `position_for`
(WP-218). Buy/Sell from those twenty-eighth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-219). With `--execute-demo-orders` those twenty-ninth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-220). Dry-run
still records them without placing.
`--twenty-eighth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-221). After
twenty-eighth-continued-tape placement the same mock wait runs a twenty-ninth time so
those receipts can match without `--twenty-eighth-continued-user-data-json`
(WP-222). The live spot/USDM sockets wait again after twenty-eighth-continued REST
place (WP-223). After that twenty-ninth wait writes twenty-eighth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-ninth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-ninth-hop `q` / `position_for`
(WP-224). Buy/Sell from those twenty-ninth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-225). With `--execute-demo-orders` those thirtieth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-226). Dry-run
still records them without placing.
`--twenty-ninth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-227). After
twenty-ninth-continued-tape placement the same mock wait runs a thirtieth time so
those receipts can match without `--twenty-ninth-continued-user-data-json`
(WP-228). The live spot/USDM sockets wait again after twenty-ninth-continued REST
place (WP-229). After that thirtieth wait writes twenty-ninth-continued extra-symbol
`FILLED` rows into the same Env, `--thirtieth-continued-depth-json` steps more
injected depth so the next `act()` sees thirtieth-hop `q` / `position_for`
(WP-230). Buy/Sell from those thirtieth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-231). With `--execute-demo-orders` those thirty-first-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-232). Dry-run
still records them without placing. Unset keeps the harness ending after the thirtieth wait.
After that second wait
writes continued-tape extra-symbol `FILLED` rows into the same Env,
`--second-continued-depth-json` steps more injected depth so the next
`act()` sees second-hop `q` / `position_for` (WP-062). Buy/Sell from those
second-continued steps drain onto the same `PolicyDemoReport.orders` with
the next `newClientOrderId` values (WP-063). With `--execute-demo-orders`
those third-hop requests go through the same guarded adapters; first-tape
and first-continue receipts stay first (WP-064). Dry-run still records
them without placing. `--second-continued-user-data-json` then matches
those new receipts / assigned `newClientOrderId`s and writes extra-symbol
`FILLED` rows into the same harness Env; first-tape and first-continue
rows stay on the report (WP-065). After that third wait writes
second-continued extra-symbol `FILLED` rows into the same Env,
`--third-continued-depth-json` steps more injected depth so the next
`act()` sees third-hop `q` / `position_for` (WP-068). Buy/Sell from those
third-continued steps drain onto the same `PolicyDemoReport.orders` with
the next `newClientOrderId` values (WP-069). With `--execute-demo-orders`
those fourth-hop requests go through the same guarded adapters; first-tape,
first-continue, and second-continue receipts stay first (WP-070). Dry-run
still records them without placing. `--third-continued-user-data-json` then
matches those new receipts / assigned `newClientOrderId`s and writes
extra-symbol `FILLED` rows into the same harness Env; first-tape,
first-continue, and second-continue rows stay on the report (WP-071).
After that fourth wait writes third-continued extra-symbol `FILLED` rows
into the same Env, `--fourth-continued-depth-json` steps more injected
depth so the next `act()` sees fourth-hop `q` / `position_for` (WP-074).
Buy/Sell from those fourth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-075). With `--execute-demo-orders` those fifth-hop requests go
through the same guarded adapters; first-tape, first-continue,
second-continue, and third-continue receipts stay first (WP-076).
Dry-run still records them without placing. `--fourth-continued-user-data-json`
then matches those new receipts / assigned `newClientOrderId`s and writes
extra-symbol `FILLED` rows into the same harness Env; first-tape,
first-continue, second-continue, and third-continue rows stay on the
report (WP-077). After that fifth wait writes fourth-continued extra-symbol
`FILLED` rows into the same Env, `--fifth-continued-depth-json` steps more
injected depth so the next `act()` sees fifth-hop `q` / `position_for`
(WP-080). Buy/Sell from those fifth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-081). With `--execute-demo-orders` those sixth-hop requests go
through the same guarded adapters; first-tape, first-continue,
second-continue, third-continue, and fourth-continue receipts stay first
(WP-082). Dry-run still records them without placing. `--fifth-continued-user-data-json`
then matches those new receipts / assigned `newClientOrderId`s and writes
extra-symbol `FILLED` rows into the same harness Env; first-tape,
first-continue, second-continue, third-continue, and fourth-continue rows
stay on the report (WP-083). Mock `--wait-for-user-data` can supply frames
after that fifth-continued place so those receipts reconcile without
`--fifth-continued-user-data-json` (WP-084). The live spot/USDM sockets
wait again after fifth-continued REST place (WP-085). After that sixth wait
writes fifth-continued extra-symbol `FILLED` rows into the same Env,
`--sixth-continued-depth-json` steps more injected depth so the next
`act()` sees sixth-hop `q` / `position_for` (WP-086). Buy/Sell from those
sixth-continued steps drain onto the same `PolicyDemoReport.orders` with
the next `newClientOrderId` values (WP-087). With `--execute-demo-orders`
those seventh-hop requests go through the same guarded adapters; earlier
receipts stay first (WP-088). Dry-run still records them without placing.
`--sixth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-089). Mock
`--wait-for-user-data` can supply frames after that sixth-continued place so
those receipts reconcile without `--sixth-continued-user-data-json`
(WP-090). The live spot/USDM sockets wait again after sixth-continued REST
place (WP-091). After that seventh wait writes sixth-continued extra-symbol
`FILLED` rows into the same Env, `--seventh-continued-depth-json` steps more
injected depth so the next `act()` sees seventh-hop `q` / `position_for`
(WP-092). Buy/Sell from those seventh-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-093). With `--execute-demo-orders` those eighth-hop requests go
through the same guarded adapters; earlier receipts stay first (WP-094).
Dry-run still records them without placing. `--seventh-continued-user-data-json`
then matches those new receipts / assigned `newClientOrderId`s and writes
extra-symbol `FILLED` rows into the same harness Env; earlier hops stay on
the report (WP-095). Mock `--wait-for-user-data` can supply frames after
that seventh-continued place so those receipts reconcile without
`--seventh-continued-user-data-json` (WP-096). The live spot/USDM sockets
wait again after seventh-continued REST place (WP-097). After that eighth wait
writes seventh-continued extra-symbol `FILLED` rows into the same Env,
`--eighth-continued-depth-json` steps more injected depth so the next `act()`
sees eighth-hop `q` / `position_for` (WP-098). Buy/Sell from those
eighth-continued steps drain onto the same `PolicyDemoReport.orders` with the
next `newClientOrderId` values (WP-099). With `--execute-demo-orders` those
ninth-hop requests go through the same guarded adapters; earlier receipts stay
first (WP-100). Dry-run still records them without placing.
`--eighth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-101). Mock
`--wait-for-user-data` can supply frames after that eighth-continued place so
those receipts reconcile without `--eighth-continued-user-data-json`
(WP-102). The live spot/USDM sockets wait again after eighth-continued REST
place (WP-103). After that ninth wait writes eighth-continued extra-symbol
`FILLED` rows into the same Env, `--ninth-continued-depth-json` steps more
injected depth so the next `act()` sees ninth-hop `q` / `position_for`
(WP-104). Buy/Sell from those ninth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-105). With `--execute-demo-orders` those tenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-106). Dry-run
still records them without placing. `--ninth-continued-user-data-json`
then matches those new receipts / assigned `newClientOrderId`s and writes
extra-symbol `FILLED` rows into the same harness Env; earlier hops stay on
the report (WP-107). Mock `--wait-for-user-data` can supply frames after
that ninth-continued place so those receipts reconcile without
`--ninth-continued-user-data-json` (WP-108). The live spot/USDM sockets
wait again after ninth-continued REST place (WP-109). After that tenth wait
writes ninth-continued extra-symbol `FILLED` rows into the same Env,
`--tenth-continued-depth-json` steps more injected depth so the next
`act()` sees tenth-hop `q` / `position_for` (WP-110). Buy/Sell from those
tenth-continued steps drain onto the same `PolicyDemoReport.orders` with the
next `newClientOrderId` values (WP-111). With `--execute-demo-orders` those
eleventh-hop requests go through the same guarded adapters; earlier receipts
stay first (WP-112). Dry-run still records them without placing.
`--tenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-113). Mock
`--wait-for-user-data` can supply frames after that tenth-continued place so
those receipts reconcile without `--tenth-continued-user-data-json`
(WP-114). The live spot/USDM sockets wait again after tenth-continued REST
place (WP-115). After that eleventh wait writes tenth-continued extra-symbol
`FILLED` rows into the same Env, `--eleventh-continued-depth-json` steps more
injected depth so the next `act()` sees eleventh-hop `q` / `position_for`
(WP-116). Buy/Sell from those eleventh-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-117). With `--execute-demo-orders` those twelfth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-118). Dry-run
still records them without placing.
`--eleventh-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-119). Mock
`--wait-for-user-data` can supply frames after that eleventh-continued place so
those receipts reconcile without `--eleventh-continued-user-data-json`
(WP-120). The live spot/USDM sockets wait again after eleventh-continued REST
place (WP-121). After that twelfth wait writes eleventh-continued extra-symbol
`FILLED` rows into the same Env, `--twelfth-continued-depth-json` steps more
injected depth so the next `act()` sees twelfth-hop `q` / `position_for`
(WP-122). Buy/Sell from those twelfth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-123). With `--execute-demo-orders` those thirteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-124). Dry-run
still records them without placing.
`--twelfth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-125). Mock
`--wait-for-user-data` can supply frames after that twelfth-continued place so
those receipts reconcile without `--twelfth-continued-user-data-json`
(WP-126). The live spot/USDM sockets wait again after twelfth-continued REST
place (WP-127). After that thirteenth wait writes twelfth-continued extra-symbol
`FILLED` rows into the same Env, `--thirteenth-continued-depth-json` steps more
injected depth so the next `act()` sees thirteenth-hop `q` / `position_for`
(WP-128). Buy/Sell from those thirteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-129). With `--execute-demo-orders` those fourteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-130). Dry-run
still records them without placing.
`--thirteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-131). Mock
`--wait-for-user-data` can supply frames after that thirteenth-continued place so
those receipts reconcile without `--thirteenth-continued-user-data-json`
(WP-132). The live spot/USDM sockets wait again after thirteenth-continued REST
place (WP-133). After that fourteenth wait writes thirteenth-continued extra-symbol
`FILLED` rows into the same Env, `--fourteenth-continued-depth-json` steps more
injected depth so the next `act()` sees fourteenth-hop `q` / `position_for`
(WP-134). Buy/Sell from those fourteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-135). With `--execute-demo-orders` those fifteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-136). Dry-run
still records them without placing.
`--fourteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-137). Mock
`--wait-for-user-data` can supply frames after that fourteenth-continued place so
those receipts reconcile without `--fourteenth-continued-user-data-json`
(WP-138). The live spot/USDM sockets wait again after fourteenth-continued REST
place (WP-139). After that fifteenth wait writes fourteenth-continued extra-symbol
`FILLED` rows into the same Env, `--fifteenth-continued-depth-json` steps more
injected depth so the next `act()` sees fifteenth-hop `q` / `position_for`
(WP-140). Buy/Sell from those fifteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-141). With `--execute-demo-orders` those sixteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-142). Dry-run
still records them without placing.
`--fifteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-143). Mock
`--wait-for-user-data` can supply frames after that fifteenth-continued place so
those receipts reconcile without `--fifteenth-continued-user-data-json`
(WP-144). The live spot/USDM sockets wait again after fifteenth-continued REST
place (WP-145). After that sixteenth wait writes fifteenth-continued extra-symbol
`FILLED` rows into the same Env, `--sixteenth-continued-depth-json` steps more
injected depth so the next `act()` sees sixteenth-hop `q` / `position_for`
(WP-146). Buy/Sell from those sixteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-147). With `--execute-demo-orders` those seventeenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-148). Dry-run
still records them without placing.
`--sixteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-149). Mock
`--wait-for-user-data` can supply frames after that sixteenth-continued place so
those receipts reconcile without `--sixteenth-continued-user-data-json`
(WP-150). The live spot/USDM sockets wait again after sixteenth-continued REST
place (WP-151). After that seventeenth wait writes sixteenth-continued extra-symbol
`FILLED` rows into the same Env, `--seventeenth-continued-depth-json` steps more
injected depth so the next `act()` sees seventeenth-hop `q` / `position_for`
(WP-152). Buy/Sell from those seventeenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-153). With `--execute-demo-orders` those eighteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-154). Dry-run
still records them without placing.
`--seventeenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-155). Mock
`--wait-for-user-data` can supply frames after that seventeenth-continued place so
those receipts reconcile without `--seventeenth-continued-user-data-json`
(WP-156). The live spot/USDM sockets wait again after seventeenth-continued REST
place (WP-157). After that eighteenth wait writes seventeenth-continued extra-symbol
`FILLED` rows into the same Env, `--eighteenth-continued-depth-json` steps more
injected depth so the next `act()` sees eighteenth-hop `q` / `position_for`
(WP-158). Buy/Sell from those eighteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-159). With `--execute-demo-orders` those nineteenth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-160). Dry-run
still records them without placing.
`--eighteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-161). Mock
`--wait-for-user-data` can supply frames after that eighteenth-continued place so
those receipts reconcile without `--eighteenth-continued-user-data-json`
(WP-162). The live spot/USDM sockets wait again after eighteenth-continued REST
place (WP-163). After that nineteenth wait writes eighteenth-continued extra-symbol
`FILLED` rows into the same Env, `--nineteenth-continued-depth-json` steps more
injected depth so the next `act()` sees nineteenth-hop `q` / `position_for`
(WP-164). Buy/Sell from those nineteenth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-165). With `--execute-demo-orders` those twentieth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-166). Dry-run
still records them without placing.
`--nineteenth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-167). Mock
`--wait-for-user-data` can supply frames after that nineteenth-continued place so
those receipts reconcile without `--nineteenth-continued-user-data-json`
(WP-168). The live spot/USDM sockets wait again after nineteenth-continued REST
place (WP-169). After that twentieth wait writes nineteenth-continued extra-symbol
`FILLED` rows into the same Env, `--twentieth-continued-depth-json` steps more
injected depth so the next `act()` sees twentieth-hop `q` / `position_for`
(WP-170). Buy/Sell from those twentieth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-171). With `--execute-demo-orders` those twenty-first-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-172). Dry-run
still records them without placing.
`--twentieth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-173). Mock
`--wait-for-user-data` can supply frames after that twentieth-continued place so
those receipts reconcile without `--twentieth-continued-user-data-json`
(WP-174). The live spot/USDM sockets wait again after twentieth-continued REST
place (WP-175). After that twenty-first wait writes twentieth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-first-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-first-hop `q` / `position_for`
(WP-176). Buy/Sell from those twenty-first-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-177). With `--execute-demo-orders` those twenty-second-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-178). Dry-run
still records them without placing.
`--twenty-first-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-179). Mock
`--wait-for-user-data` can supply frames after that twenty-first-continued place so
those receipts reconcile without `--twenty-first-continued-user-data-json`
(WP-180). The live spot/USDM sockets wait again after twenty-first-continued REST
place (WP-181). After that twenty-second wait writes twenty-first-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-second-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-second-hop `q` / `position_for`
(WP-182). Buy/Sell from those twenty-second-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-183). With `--execute-demo-orders` those twenty-third-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-184). Dry-run
still records them without placing.
`--twenty-second-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-185). Mock
`--wait-for-user-data` can supply frames after that twenty-second-continued place so
those receipts reconcile without `--twenty-second-continued-user-data-json`
(WP-186). The live spot/USDM sockets wait again after twenty-second-continued REST
place (WP-187). After that twenty-third wait writes twenty-second-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-third-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-third-hop `q` / `position_for`
(WP-188). Buy/Sell from those twenty-third-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-189). With `--execute-demo-orders` those twenty-fourth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-190). Dry-run
still records them without placing.
`--twenty-third-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-191). Mock
`--wait-for-user-data` can supply frames after that twenty-third-continued place so
those receipts reconcile without `--twenty-third-continued-user-data-json`
(WP-192). The live spot/USDM sockets wait again after twenty-third-continued REST
place (WP-193). After that twenty-fourth wait writes twenty-third-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-fourth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-fourth-hop `q` / `position_for`
(WP-194). Buy/Sell from those twenty-fourth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-195). With `--execute-demo-orders` those twenty-fifth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-196). Dry-run
still records them without placing.
`--twenty-fourth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-197). Mock
`--wait-for-user-data` can supply frames after that twenty-fourth-continued place so
those receipts reconcile without `--twenty-fourth-continued-user-data-json`
(WP-198). The live spot/USDM sockets wait again after twenty-fourth-continued REST
place (WP-199). After that twenty-fifth wait writes twenty-fourth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-fifth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-fifth-hop `q` / `position_for`
(WP-200). Buy/Sell from those twenty-fifth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-201). With `--execute-demo-orders` those twenty-sixth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-202). Dry-run
still records them without placing.
`--twenty-fifth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-203). Mock
`--wait-for-user-data` can supply frames after that twenty-fifth-continued place so
those receipts reconcile without `--twenty-fifth-continued-user-data-json`
(WP-204). The live spot/USDM sockets wait again after twenty-fifth-continued REST
place (WP-205). After that twenty-sixth wait writes twenty-fifth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-sixth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-sixth-hop `q` / `position_for`
(WP-206). Buy/Sell from those twenty-sixth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-207). With `--execute-demo-orders` those twenty-seventh-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-208). Dry-run
still records them without placing.
`--twenty-sixth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-209). Mock
`--wait-for-user-data` can supply frames after that twenty-sixth-continued place so
those receipts reconcile without `--twenty-sixth-continued-user-data-json`
(WP-210). The live spot/USDM sockets wait again after twenty-sixth-continued REST
place (WP-211). After that twenty-seventh wait writes twenty-sixth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-seventh-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-seventh-hop `q` / `position_for`
(WP-212). Buy/Sell from those twenty-seventh-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-213). With `--execute-demo-orders` those twenty-eighth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-214). Dry-run
still records them without placing.
`--twenty-seventh-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-215). After
twenty-seventh-continued-tape placement the same mock wait runs a twenty-eighth time so
those receipts can match without `--twenty-seventh-continued-user-data-json`
(WP-216). The live spot/USDM sockets wait again after twenty-seventh-continued REST
place (WP-217). After that twenty-eighth wait writes twenty-seventh-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-eighth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-eighth-hop `q` / `position_for`
(WP-218). Buy/Sell from those twenty-eighth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-219). With `--execute-demo-orders` those twenty-ninth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-220). Dry-run
still records them without placing.
`--twenty-eighth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-221). After
twenty-eighth-continued-tape placement the same mock wait runs a twenty-ninth time so
those receipts can match without `--twenty-eighth-continued-user-data-json`
(WP-222). The live spot/USDM sockets wait again after twenty-eighth-continued REST
place (WP-223). After that twenty-ninth wait writes twenty-eighth-continued extra-symbol
`FILLED` rows into the same Env, `--twenty-ninth-continued-depth-json` steps more
injected depth so the next `act()` sees twenty-ninth-hop `q` / `position_for`
(WP-224). Buy/Sell from those twenty-ninth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-225). With `--execute-demo-orders` those thirtieth-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-226). Dry-run
still records them without placing.
`--twenty-ninth-continued-user-data-json` then matches those new receipts /
assigned `newClientOrderId`s and writes extra-symbol `FILLED` rows into
the same harness Env; earlier hops stay on the report (WP-227). After
twenty-ninth-continued-tape placement the same mock wait runs a thirtieth time so
those receipts can match without `--twenty-ninth-continued-user-data-json`
(WP-228). The live spot/USDM sockets wait again after twenty-ninth-continued REST
place (WP-229). After that thirtieth wait writes twenty-ninth-continued extra-symbol
`FILLED` rows into the same Env, `--thirtieth-continued-depth-json` steps more
injected depth so the next `act()` sees thirtieth-hop `q` / `position_for`
(WP-230). Buy/Sell from those thirtieth-continued steps drain onto the same
`PolicyDemoReport.orders` with the next `newClientOrderId` values
(WP-231). With `--execute-demo-orders` those thirty-first-hop requests go through
the same guarded adapters; earlier receipts stay first (WP-232). Dry-run
still records them without placing. Unset keeps the harness ending after the thirtieth wait.
Unset keeps the harness ending after the thirtieth wait when a later tape is
absent. Primary-book fills stay on the policy-step
inventory path so single-symbol reconcile is unchanged. Gaussian
`join_ladder_symbols = false` still uses primary `q`. The report lists
extra-pair positions as `extra_inventory`.

Default builds use the hold fallback and add no model runtime. To load exported
policy artifacts through the root command, opt in to the matching root feature:

```bash
export ONNX_MODEL_PATH=checkpoints/microstructure_train/policy.onnx
export ORT_DYLIB_PATH=/path/to/libonnxruntime.so
cargo run --features gym-ort --bin depth_monitor -- execute policy-demo

export CHECKPOINT_DIR=checkpoints/microstructure_train/mlp
cargo run --features gym-torch --bin depth_monitor -- execute policy-demo
```

Gaussian ladder checkpoints (`microstructure/gaussian_mlp` or
`gaussian_liquid`) are a separate load path. Default builds can replay a
**recorded mean-action vector** and quantize it through
[`Action::quantize_inventory`](src/action.rs) onto the same
`OutboundMessage::OrderRequest` values `Action::dispatch` already emits.
Torch builds can load `latest.safetensors` from the Gaussian job dir.
Do **not** point `CHECKPOINT_DIR` at `_retired_unit_lot_microstructure`.

```bash
# Offline recorded mean-action tape (no libtorch)
export GAUSSIAN_MEAN_ACTIONS=0.8,-0.8,0.05
export GAUSSIAN_HOLD_DEADZONE=0.25
cargo run --bin depth_monitor -- execute policy-demo --venue spot --qty 0.01

# Load the weekday Gaussian MLP checkpoint (requires gym-torch)
export GAUSSIAN_CHECKPOINT_DIR=checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp
cargo run --features gym-torch --bin depth_monitor -- execute policy-demo
```

Hold and 3-logit ONNX selection are unchanged: `ONNX_MODEL_PATH` still wins
when set. An exported Gaussian μ head is a separate opt-in. After WP-039,
`execute policy-demo` also auto-loads `mu.onnx` from
`GAUSSIAN_CHECKPOINT_DIR` (or the weekday `microstructure/gaussian_mlp` dir)
when `ONNX_GAUSSIAN_MODEL_PATH` and `GAUSSIAN_MEAN_ACTIONS` are unset:

```bash
# After WP-039 export (stand-in or weekday μ graph):
python3 crates/trolly-gym/scripts/export_gaussian_mu_onnx.py \
    --checkpoint-dir checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp \
    --output checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp/mu.onnx
export GAUSSIAN_CHECKPOINT_DIR=checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp
export ORT_DYLIB_PATH=/path/to/libonnxruntime.so
export GAUSSIAN_HOLD_DEADZONE=0.25
cargo run --features gym-ort --bin depth_monitor -- execute policy-demo

# Explicit path still wins over the directory auto-load:
export ONNX_GAUSSIAN_MODEL_PATH=checkpoints/microstructure/gaussian_mlp/mu.onnx
cargo run --features gym-ort --bin depth_monitor -- execute policy-demo
```

Omitting Gaussian env vars keeps the hold fallback. Demo REST placement
still requires `RUN_BINANCE_DEMO_ORDERS=1` plus demo credentials.

When a Gaussian source is selected (recorded mean-actions, torch Gaussian
checkpoint, or `ONNX_GAUSSIAN_MODEL_PATH`), `Env` feeds `PolicyProvider::act`
the WP-032 `V×5` ladder (`[v, α_ask, α_bid, Δα, q]`) built from the ingested
depth half-spread (as δ) plus current inventory. Hold / 3-logit ONNX /
3-logit checkpoint paths stay on the 7-D stream window.

Actual demo REST placement is off unless both the CLI flag and guard variable
are set; the runner uses Binance demo REST bases only. Before placement it
assigns deterministic `newClientOrderId` values (`trolly-demo-spot-0000`,
`trolly-demo-usdm-0000`, etc., or a custom `--client-order-id-prefix`) so
user-stream reconciliation can match REST acknowledgements to policy-generated
orders. Successful guarded placements print typed receipts with venue, symbol,
side, order id, client order id, and status:

```bash
export RUN_BINANCE_DEMO_ORDERS=1
export DEMO_BINANCE_KEY=...
export DEMO_BINANCE_SECRET=...
cargo run --bin depth_monitor -- execute policy-demo \
    --venue usdm \
    --client-order-id-prefix trolly-demo \
    --execute-demo-orders
```

Live demo user-stream reconciliation is an additional explicit opt-in. It still
requires the guarded demo order path (`--execute-demo-orders`,
`RUN_BINANCE_DEMO_ORDERS=1`, `DEMO_BINANCE_KEY`, and `DEMO_BINANCE_SECRET`) and
uses a bounded wait:

```bash
export RUN_BINANCE_DEMO_ORDERS=1
export DEMO_BINANCE_KEY=...
export DEMO_BINANCE_SECRET=...
cargo run --bin depth_monitor -- execute policy-demo \
    --venue spot \
    --execute-demo-orders \
    --wait-for-user-data \
    --user-data-timeout-secs 45
```

Spot connects to the Binance demo WebSocket API and sends the signed
`userDataStream.subscribe.signature` request before demo placement; USDM creates
a demo `listenKey`, connects to the private demo stream, and closes the key
after the last bounded wait. When `--continued-depth-json` produces extra
orders, the same live socket waits again after those REST placements so the
post-fill hop can reconcile without `--continued-user-data-json`.
When `--second-continued-depth-json` produces extra orders, the same live
socket waits a third time after those REST placements (WP-067).
When `--third-continued-depth-json` produces extra orders, the same live
socket waits a fourth time after those REST placements (WP-073).
When `--fourth-continued-depth-json` produces extra orders, the same live
socket waits a fifth time after those REST placements (WP-079).
When `--fifth-continued-depth-json` produces extra orders, the same live
socket waits a sixth time after those REST placements (WP-085).
When `--sixth-continued-depth-json` produces extra orders, the same live
socket waits a seventh time after those REST placements (WP-091).
When `--seventh-continued-depth-json` produces extra orders, the same live
socket waits an eighth time after those REST placements (WP-097).
When `--eighth-continued-depth-json` produces extra orders, the same live
socket waits a ninth time after those REST placements (WP-103).
`--ninth-continued-depth-json` then steps the same Env after the ninth wait
writes eighth-continued extra-symbol `FILLED` rows (WP-104).
`--tenth-continued-depth-json` then steps the same Env after the tenth wait
writes ninth-continued extra-symbol `FILLED` rows (WP-110).
When `--tenth-continued-depth-json` produces extra orders, the same live
socket waits an eleventh time after those REST placements (WP-115).
`--eleventh-continued-depth-json` then steps the same Env after the eleventh wait
writes tenth-continued extra-symbol `FILLED` rows (WP-116).
When `--eleventh-continued-depth-json` produces extra orders, the same live
socket waits a twelfth time after those REST placements (WP-121).
`--twelfth-continued-depth-json` then steps the same Env after the twelfth wait
writes eleventh-continued extra-symbol `FILLED` rows (WP-122).
When `--twelfth-continued-depth-json` produces extra orders, the same live
socket waits a thirteenth time after those REST placements (WP-127).
`--thirteenth-continued-depth-json` then steps the same Env after the thirteenth wait
writes twelfth-continued extra-symbol `FILLED` rows (WP-128).
When `--thirteenth-continued-depth-json` produces extra orders, the same live
socket waits a fourteenth time after those REST placements (WP-133).
`--fourteenth-continued-depth-json` then steps the same Env after the fourteenth wait
writes thirteenth-continued extra-symbol `FILLED` rows (WP-134).
When `--fourteenth-continued-depth-json` produces extra orders, the same live
socket waits a fifteenth time after those REST placements (WP-139).
`--fifteenth-continued-depth-json` then steps the same Env after the fifteenth wait
writes fourteenth-continued extra-symbol `FILLED` rows (WP-140).
When `--fifteenth-continued-depth-json` produces extra orders, the same live
socket waits a sixteenth time after those REST placements (WP-145).
`--sixteenth-continued-depth-json` then steps the same Env after the sixteenth wait
writes fifteenth-continued extra-symbol `FILLED` rows (WP-146).
When `--sixteenth-continued-depth-json` produces extra orders, the same live
socket waits a seventeenth time after those REST placements (WP-151).
`--seventeenth-continued-depth-json` then steps the same Env after the seventeenth wait
writes sixteenth-continued extra-symbol `FILLED` rows (WP-152).
When `--seventeenth-continued-depth-json` produces extra orders, the same live
socket waits an eighteenth time after those REST placements (WP-157).
`--eighteenth-continued-depth-json` then steps the same Env after the eighteenth wait
writes seventeenth-continued extra-symbol `FILLED` rows (WP-158).
When `--eighteenth-continued-depth-json` produces extra orders, the same live
socket waits a nineteenth time after those REST placements (WP-163).
`--nineteenth-continued-depth-json` then steps the same Env after the nineteenth wait
writes eighteenth-continued extra-symbol `FILLED` rows (WP-164).
When `--nineteenth-continued-depth-json` produces extra orders, the same live
socket waits a twentieth time after those REST placements (WP-169).
`--twentieth-continued-depth-json` then steps the same Env after the twentieth wait
writes nineteenth-continued extra-symbol `FILLED` rows (WP-170).
When `--twentieth-continued-depth-json` produces extra orders, the same live
socket waits a twenty-first time after those REST placements (WP-175).
`--twenty-first-continued-depth-json` then steps the same Env after the twenty-first wait
writes twentieth-continued extra-symbol `FILLED` rows (WP-176).
When `--twenty-first-continued-depth-json` produces extra orders, the same live
socket waits a twenty-second time after those REST placements (WP-181).
`--twenty-second-continued-depth-json` then steps the same Env after the twenty-second wait
writes twenty-first-continued extra-symbol `FILLED` rows (WP-182).
When `--twenty-second-continued-depth-json` produces extra orders, the same live
socket waits a twenty-third time after those REST placements (WP-187).
`--twenty-third-continued-depth-json` then steps the same Env after the twenty-third wait
writes twenty-second-continued extra-symbol `FILLED` rows (WP-188).
When `--twenty-third-continued-depth-json` produces extra orders, the same live
socket waits a twenty-fourth time after those REST placements (WP-193).
`--twenty-fourth-continued-depth-json` then steps the same Env after the twenty-fourth wait
writes twenty-third-continued extra-symbol `FILLED` rows (WP-194).
When `--twenty-fourth-continued-depth-json` produces extra orders, the same live
socket waits a twenty-fifth time after those REST placements (WP-199).
`--twenty-fifth-continued-depth-json` then steps the same Env after the twenty-fifth wait
writes twenty-fourth-continued extra-symbol `FILLED` rows (WP-200).
When `--twenty-fifth-continued-depth-json` produces extra orders, the same live
socket waits a twenty-sixth time after those REST placements (WP-205).
`--twenty-sixth-continued-depth-json` then steps the same Env after the twenty-sixth wait
writes twenty-fifth-continued extra-symbol `FILLED` rows (WP-206).
When `--twenty-sixth-continued-depth-json` produces extra orders, the same live
socket waits a twenty-seventh time after those REST placements (WP-211).
`--twenty-seventh-continued-depth-json` then steps the same Env after the twenty-seventh wait
writes twenty-sixth-continued extra-symbol `FILLED` rows (WP-212).
When `--twenty-seventh-continued-depth-json` produces extra orders, the same live
socket waits a twenty-eighth time after those REST placements (WP-217).
`--twenty-eighth-continued-depth-json` then steps the same Env after the twenty-eighth wait
writes twenty-seventh-continued extra-symbol `FILLED` rows (WP-218).
When `--twenty-eighth-continued-depth-json` produces extra orders, the same live
socket waits a twenty-ninth time after those REST placements (WP-223).
`--twenty-ninth-continued-depth-json` then steps the same Env after the twenty-ninth wait
writes twenty-eighth-continued extra-symbol `FILLED` rows (WP-224).
When `--twenty-ninth-continued-depth-json` produces extra orders, the same live
socket waits a thirtieth time after those REST placements (WP-229).
`--thirtieth-continued-depth-json` then steps the same Env after the thirtieth wait
writes twenty-ninth-continued extra-symbol `FILLED` rows (WP-230).
`--sixth-continued-depth-json` then steps the same Env after the sixth wait
writes fifth-continued extra-symbol `FILLED` rows (WP-086).
`--seventh-continued-depth-json` then steps the same Env after the seventh wait
writes sixth-continued extra-symbol `FILLED` rows (WP-092).
`--eighth-continued-depth-json` then steps the same Env after the eighth wait
writes seventh-continued extra-symbol `FILLED` rows (WP-098).
`--second-continued-depth-json` then steps that fill-backed Env (WP-062).
`--third-continued-depth-json` then steps the same Env after the third wait
writes second-continued extra-symbol `FILLED` rows (WP-068).
`--fourth-continued-depth-json` then steps the same Env after the fourth wait
writes third-continued extra-symbol `FILLED` rows (WP-074).
`--fifth-continued-depth-json` then steps the same Env after the fifth wait
writes fourth-continued extra-symbol `FILLED` rows (WP-080). In both
venues, raw frames are reconciled through the existing `binance-spot-exec` /
`binance-usdm-exec` ingest and bookkeeping paths; the runner only prints typed
reconciliation rows, not captured JSON.

To validate captured user-data frames against those receipts, pass an explicit
JSON file to `--reconcile-user-data-json`. The runner reads that file before
dropping the harness `Env` and writes extra-symbol `FILLED` rows into
`Env::position_for` (WP-053). Dry-run (no `--execute-demo-orders`) still
matches those frames by the deterministic `newClientOrderId` values already
assigned to queued orders (WP-054). After those fills land, `--continued-depth-json`
(same envelope as `--depth-json`) steps the same Env so the next
`PolicyProvider::act` sees that book's fill-backed `q` / `position_for`
(WP-055). `--continued-user-data-json` (same envelope as
`--reconcile-user-data-json`) then matches continued-tape receipts or assigned
ids after that hop and writes extra-symbol `FILLED` rows into the same Env
(WP-059). `--second-continued-depth-json` then steps the same Env after those
second-hop fills (WP-062). `--second-continued-user-data-json` (same envelope)
then matches third-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-065). `--third-continued-depth-json`
then steps the same Env after those third-hop fills (WP-068). `--third-continued-user-data-json`
(same envelope) then matches fourth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-071). `--fourth-continued-depth-json`
then steps the same Env after those fourth-hop fills (WP-074). `--fourth-continued-user-data-json`
(same envelope) then matches fifth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-077). `--fifth-continued-depth-json`
then steps the same Env after those fifth-hop fills (WP-080). `--fifth-continued-user-data-json`
(same envelope) then matches sixth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-083). `--sixth-continued-depth-json`
then steps the same Env after those sixth-hop fills (WP-086). `--sixth-continued-user-data-json`
(same envelope) then matches seventh-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-089). `--seventh-continued-depth-json`
then steps the same Env after those seventh-hop fills (WP-092). `--seventh-continued-user-data-json`
(same envelope) then matches eighth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-095). `--eighth-continued-depth-json`
then steps the same Env after those eighth-hop fills (WP-098). `--eighth-continued-user-data-json`
(same envelope) then matches ninth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-101). `--ninth-continued-depth-json`
then steps the same Env after those ninth-hop fills (WP-104). `--ninth-continued-user-data-json`
(same envelope) then matches tenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-107). `--tenth-continued-depth-json`
then steps the same Env after those tenth-hop fills (WP-110). `--tenth-continued-user-data-json`
(same envelope) then matches eleventh-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-113). `--eleventh-continued-depth-json`
then steps the same Env after those eleventh-hop fills (WP-116). `--eleventh-continued-user-data-json`
(same envelope) then matches twelfth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-119). `--twelfth-continued-depth-json`
then steps the same Env after those twelfth-hop fills (WP-122). `--twelfth-continued-user-data-json`
(same envelope) then matches thirteenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-125). `--thirteenth-continued-depth-json`
then steps the same Env after those thirteenth-hop fills (WP-128). `--thirteenth-continued-user-data-json`
(same envelope) then matches fourteenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-131). `--fourteenth-continued-depth-json`
then steps the same Env after those fourteenth-hop fills (WP-134). `--fourteenth-continued-user-data-json`
(same envelope) then matches fifteenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-137). `--fifteenth-continued-depth-json`
then steps the same Env after those fifteenth-hop fills (WP-140). `--fifteenth-continued-user-data-json`
(same envelope) then matches sixteenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-143). `--sixteenth-continued-depth-json`
then steps the same Env after those sixteenth-hop fills (WP-146). `--sixteenth-continued-user-data-json`
(same envelope) then matches seventeenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-149). `--seventeenth-continued-depth-json`
then steps the same Env after those seventeenth-hop fills (WP-152). `--seventeenth-continued-user-data-json`
(same envelope) then matches eighteenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-155). `--eighteenth-continued-depth-json`
then steps the same Env after those eighteenth-hop fills (WP-158). `--eighteenth-continued-user-data-json`
(same envelope) then matches nineteenth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-161). `--nineteenth-continued-depth-json`
then steps the same Env after those nineteenth-hop fills (WP-164). `--nineteenth-continued-user-data-json`
(same envelope) then matches twentieth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-167). `--twentieth-continued-depth-json`
then steps the same Env after those twentieth-hop fills (WP-170). `--twentieth-continued-user-data-json`
(same envelope) then matches twenty-first-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-173). `--twenty-first-continued-depth-json`
then steps the same Env after those twenty-first-hop fills (WP-176). `--twenty-first-continued-user-data-json`
(same envelope) then matches twenty-second-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-179). `--twenty-second-continued-depth-json`
then steps the same Env after those twenty-second-hop fills (WP-182). `--twenty-second-continued-user-data-json`
(same envelope) then matches twenty-third-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-185). `--twenty-third-continued-depth-json`
then steps the same Env after those twenty-third-hop fills (WP-188). `--twenty-third-continued-user-data-json`
(same envelope) then matches twenty-fourth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-191). `--twenty-fourth-continued-depth-json`
then steps the same Env after those twenty-fourth-hop fills (WP-194). `--twenty-fourth-continued-user-data-json`
(same envelope) then matches twenty-fifth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-197). `--twenty-fifth-continued-depth-json`
then steps the same Env after those twenty-fifth-hop fills (WP-200). `--twenty-fifth-continued-user-data-json`
(same envelope) then matches twenty-sixth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-203). `--twenty-sixth-continued-depth-json`
then steps the same Env after those twenty-sixth-hop fills (WP-206). `--twenty-sixth-continued-user-data-json`
(same envelope) then matches twenty-seventh-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-209). `--twenty-seventh-continued-depth-json`
then steps the same Env after those twenty-seventh-hop fills (WP-212). `--twenty-seventh-continued-user-data-json`
(same envelope) then matches twenty-eighth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-215). `--twenty-eighth-continued-depth-json`
then steps the same Env after those twenty-eighth-hop fills (WP-218). `--twenty-eighth-continued-user-data-json`
(same envelope) then matches twenty-ninth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-221). `--twenty-ninth-continued-depth-json`
then steps the same Env after those twenty-ninth-hop fills (WP-224). `--twenty-ninth-continued-user-data-json`
(same envelope) then matches thirtieth-hop receipts or assigned ids after that place and writes
extra-symbol `FILLED` rows into the same Env (WP-227). `--thirtieth-continued-depth-json`
then steps the same Env after those thirtieth-hop fills (WP-230). Unset keeps first-tape,
first-continue, second-continue, third-continue, fourth-continue, fifth-continue,
sixth-continue, seventh-continue, eighth-continue, ninth-continue, tenth-continue, eleventh-continue, twelfth-continue, and thirteenth-continue reconcile only. The file may contain one
JSON frame, a JSON array of frames, or newline-delimited raw frames.
Reconciliation fans the frames through the existing spot `executionReport` /
USDM `ORDER_TRADE_UPDATE` ingest and bookkeeping paths and prints typed rows
matched by order id or deterministic client order id. The ingest hub registers
every dispatched `OrderRequest` symbol (plus the primary `--symbol`) so a
WP-048 extra-pair fill is not dropped when user-data routes by instrument:

```bash
cargo run --bin depth_monitor -- execute policy-demo \
    --venue spot \
    --execute-demo-orders \
    --reconcile-user-data-json captured-demo-user-data.json \
    --continued-depth-json captured-demo-depth-after-fill.json \
    --continued-user-data-json captured-demo-user-data-after-continue.json \
    --second-continued-depth-json captured-demo-depth-after-second-fill.json \
    --second-continued-user-data-json captured-demo-user-data-after-second-continue.json \
    --third-continued-depth-json captured-demo-depth-after-third-fill.json \
    --third-continued-user-data-json captured-demo-user-data-after-third-continue.json \
    --fourth-continued-depth-json captured-demo-depth-after-fourth-fill.json \
    --fourth-continued-user-data-json captured-demo-user-data-after-fourth-continue.json \
    --fifth-continued-depth-json captured-demo-depth-after-fifth-fill.json \
    --fifth-continued-user-data-json captured-demo-user-data-after-fifth-continue.json \
    --sixth-continued-depth-json captured-demo-depth-after-sixth-fill.json \
    --sixth-continued-user-data-json captured-demo-user-data-after-sixth-continue.json \
    --seventh-continued-depth-json captured-demo-depth-after-seventh-fill.json \
    --seventh-continued-user-data-json captured-demo-user-data-after-seventh-continue.json \
    --eighth-continued-depth-json captured-demo-depth-after-eighth-fill.json \
    --eighth-continued-user-data-json captured-demo-user-data-after-eighth-continue.json \
    --ninth-continued-depth-json captured-demo-depth-after-ninth-fill.json \
    --ninth-continued-user-data-json captured-demo-user-data-after-ninth-continue.json \
    --tenth-continued-depth-json captured-demo-depth-after-tenth-fill.json \
    --tenth-continued-user-data-json captured-demo-user-data-after-tenth-continue.json \
    --eleventh-continued-depth-json captured-demo-depth-after-eleventh-fill.json \
    --eleventh-continued-user-data-json captured-demo-user-data-after-eleventh-continue.json \
    --twelfth-continued-depth-json captured-demo-depth-after-twelfth-fill.json \
    --twelfth-continued-user-data-json captured-demo-user-data-after-twelfth-continue.json \
    --thirteenth-continued-depth-json captured-demo-depth-after-thirteenth-fill.json \
    --thirteenth-continued-user-data-json captured-demo-user-data-after-thirteenth-continue.json \
    --fourteenth-continued-depth-json captured-demo-depth-after-fourteenth-fill.json \
    --fourteenth-continued-user-data-json captured-demo-user-data-after-fourteenth-continue.json \
    --fifteenth-continued-depth-json captured-demo-depth-after-fifteenth-fill.json \
    --fifteenth-continued-user-data-json captured-demo-user-data-after-fifteenth-continue.json \
    --sixteenth-continued-depth-json captured-demo-depth-after-sixteenth-fill.json \
    --sixteenth-continued-user-data-json captured-demo-user-data-after-sixteenth-continue.json \
    --seventeenth-continued-depth-json captured-demo-depth-after-seventeenth-fill.json \
    --seventeenth-continued-user-data-json captured-demo-user-data-after-seventeenth-continue.json \
    --eighteenth-continued-depth-json captured-demo-depth-after-eighteenth-fill.json \
    --eighteenth-continued-user-data-json captured-demo-user-data-after-eighteenth-continue.json \
    --nineteenth-continued-depth-json captured-demo-depth-after-nineteenth-fill.json \
    --nineteenth-continued-user-data-json captured-demo-user-data-after-nineteenth-continue.json \
    --twentieth-continued-depth-json captured-demo-depth-after-twentieth-fill.json \
    --twentieth-continued-user-data-json captured-demo-user-data-after-twentieth-continue.json \
    --twenty-first-continued-depth-json captured-demo-depth-after-twenty-first-fill.json \
    --twenty-first-continued-user-data-json captured-demo-user-data-after-twenty-first-continue.json \
    --twenty-second-continued-depth-json captured-demo-depth-after-twenty-second-fill.json \
    --twenty-second-continued-user-data-json captured-demo-user-data-after-twenty-second-continue.json \
    --twenty-third-continued-depth-json captured-demo-depth-after-twenty-third-fill.json \
    --twenty-third-continued-user-data-json captured-demo-user-data-after-twenty-third-continue.json \
    --twenty-fourth-continued-depth-json captured-demo-depth-after-twenty-fourth-fill.json \
    --twenty-fourth-continued-user-data-json captured-demo-user-data-after-twenty-fourth-continue.json \
    --twenty-fifth-continued-depth-json captured-demo-depth-after-twenty-fifth-fill.json \
    --twenty-fifth-continued-user-data-json captured-demo-user-data-after-twenty-fifth-continue.json \
    --twenty-sixth-continued-depth-json captured-demo-depth-after-twenty-sixth-fill.json \
    --twenty-sixth-continued-user-data-json captured-demo-user-data-after-twenty-sixth-continue.json \
    --twenty-seventh-continued-depth-json captured-demo-depth-after-twenty-seventh-fill.json \
    --twenty-seventh-continued-user-data-json captured-demo-user-data-after-twenty-seventh-continue.json \
    --twenty-eighth-continued-depth-json captured-demo-depth-after-twenty-eighth-fill.json \
    --twenty-eighth-continued-user-data-json captured-demo-user-data-after-twenty-eighth-continue.json \
    --twenty-ninth-continued-depth-json captured-demo-depth-after-twenty-ninth-fill.json \
    --twenty-ninth-continued-user-data-json captured-demo-user-data-after-twenty-ninth-continue.json \
    --thirtieth-continued-depth-json captured-demo-depth-after-thirtieth-fill.json
```

To feed a captured demo/live book instead of the built-in synthetic depth tape,
pass `--depth-json`. The file uses the same JSON / JSON-array / NDJSON envelope
style as `--reconcile-user-data-json`. Each frame may be a normalized
`StreamEvent` (`{"kind":"depth",...}`), a Binance combined-stream or raw
`depthUpdate` (`b`/`a` or `bids`/`asks`), or a REST snapshot
(`lastUpdateId` + `bids`/`asks`). Missing symbols fall back to `--symbol`.
`--max-steps` still caps how many frames are ingested. Policy selection
(Hold / 3-logit ONNX / recorded mean-actions / Gaussian μ) is unchanged:

```bash
export GAUSSIAN_MEAN_ACTIONS=0.8,-0.8,0.05
cargo run --bin depth_monitor -- execute policy-demo \
    --venue spot \
    --depth-json captured-demo-depth.json
```

`--depth-json` still wins over an in-process public-depth source and over
`--subscribe-public-depth`. Tests mock the connector via
`run_policy_demo_with_subscribed_public_depth_texts` / the WP-042 hook
(`run_policy_demo_with_public_depth`) using the same parser
(`policy_demo_depth_messages_from_json`). The report prints `depth=synthetic`,
`depth=captured-json`, `depth=injected`, or `depth=subscribed`.

To subscribe to Binance **demo** public depth (spot `wss://demo-stream.binance.com/ws`
or USDM `wss://fstream.binancefuture.com/stream`, matching `--venue`) and feed
frames through that hook, pass `--subscribe-public-depth` plus a bounded
`--public-depth-timeout-secs`. The live path seeds a local book from the demo
REST snapshot (`/api/v3/depth` or `/fapi/v1/depth`) then applies `@depth`
diffs (qty `0` removes a level; stale `u` is skipped) so `Env` sees a
reconstructed top of book rather than raw partial frames. Tests inject a
snapshot via `PolicyDemoConfig.public_depth_snapshot_json` (one REST object
or a JSON array, one snapshot per symbol). No keys are
required for public depth. Synthetic fixture remains the default when the
flag is unset. Do not place live orders here; demo REST placement still needs
`--execute-demo-orders` and `RUN_BINANCE_DEMO_ORDERS=1`.

```bash
export GAUSSIAN_MEAN_ACTIONS=0.8,-0.8,0.05
cargo run --bin depth_monitor -- execute policy-demo \
    --venue spot \
    --subscribe-public-depth \
    --public-depth-timeout-secs 8 \
    --max-steps 3
```

The offline regression for this bridge is `cargo test --test policy_demo_runner
--locked`; it validates spot/USDM request generation, the hold fallback,
recorded Gaussian mean-action quantization (WP-036), captured depth ingest
(WP-041), the injectable public-depth hook (WP-042), mocked public-depth
subscribe (WP-043), snapshot+diff book rebuild (WP-044), multi-symbol
joined observations (WP-045), primary-symbol Gaussian `V×5` (WP-046),
multi-symbol snapshot arrays (WP-047), per-symbol `Action::dispatch` (WP-048),
dispatched-symbol user-stream reconcile (WP-049),
per-symbol inventory on extra-pair dispatch (WP-050),
extra-symbol fill write-back into `Env::position_for` (WP-051),
per-symbol `q` on the next joined ladder observation (WP-052),
captured user-data reconcile on the live harness Env (WP-053),
dry-run captured frames matched by assigned client order ids (WP-054),
post-fill continued depth using fill-backed extra-symbol `q` (WP-055),
continued-tape `Action::dispatch` drained onto the report (WP-056),
mock wait-for-user-data fills applied before the continued tape (WP-057),
guarded placement of continued-tape orders (WP-058),
continued-tape receipt reconcile via `--continued-user-data-json` (WP-059),
mock wait-for-user-data after continued-tape placement (WP-060),
live-socket wait after continued-tape demo placement (WP-061),
Env step after continued-tape live/mock fills using second-hop `q` (WP-062),
second-continued-tape `Action::dispatch` drained onto the report (WP-063),
guarded placement of second-continued-tape orders (WP-064),
second-continued-tape receipt reconcile via `--second-continued-user-data-json` (WP-065),
mock wait-for-user-data after second-continued-tape placement (WP-066),
live-socket wait after second-continued-tape demo placement (WP-067),
Env step after second-continued-tape live/mock fills using third-hop `q` (WP-068),
third-continued-tape `Action::dispatch` drained onto the report (WP-069),
guarded placement of third-continued-tape orders (WP-070),
third-continued-tape receipt reconcile via `--third-continued-user-data-json` (WP-071),
mock wait-for-user-data after third-continued-tape placement (WP-072),
live-socket wait after third-continued-tape demo placement (WP-073),
Env step after third-continued-tape live/mock fills using fourth-hop `q` (WP-074),
fourth-continued-tape `Action::dispatch` drained onto the report (WP-075),
guarded placement of fourth-continued-tape orders (WP-076),
fourth-continued-tape receipt reconcile via `--fourth-continued-user-data-json` (WP-077),
mock wait-for-user-data after fourth-continued-tape placement (WP-078),
live-socket wait after fourth-continued-tape demo placement (WP-079),
Env step after fourth-continued-tape live/mock fills using fifth-hop `q` (WP-080),
fifth-continued-tape `Action::dispatch` drained onto the report (WP-081),
guarded placement of fifth-continued-tape orders (WP-082),
fifth-continued-tape receipt reconcile via `--fifth-continued-user-data-json` (WP-083),
mock wait-for-user-data after fifth-continued-tape placement (WP-084),
live-socket wait after fifth-continued-tape demo placement (WP-085),
Env step after fifth-continued-tape live/mock fills using sixth-hop `q` (WP-086),
sixth-continued-tape `Action::dispatch` drained onto the report (WP-087),
guarded placement of sixth-continued-tape orders (WP-088),
sixth-continued-tape receipt reconcile via `--sixth-continued-user-data-json` (WP-089),
mock wait-for-user-data after sixth-continued-tape placement (WP-090),
live-socket wait after sixth-continued-tape demo placement (WP-091),
Env step after sixth-continued-tape live/mock fills using seventh-hop `q` (WP-092),
seventh-continued-tape `Action::dispatch` drained onto the report (WP-093),
guarded placement of seventh-continued-tape orders (WP-094),
seventh-continued-tape receipt reconcile via `--seventh-continued-user-data-json` (WP-095),
mock wait-for-user-data after seventh-continued-tape placement (WP-096),
live-socket wait after seventh-continued-tape demo placement (WP-097),
Env step after seventh-continued-tape live/mock fills using eighth-hop `q` (WP-098),
eighth-continued-tape `Action::dispatch` drained onto the report (WP-099),
guarded placement of eighth-continued-tape orders (WP-100),
eighth-continued-tape receipt reconcile via `--eighth-continued-user-data-json` (WP-101),
mock wait-for-user-data after eighth-continued-tape placement (WP-102),
live-socket wait after eighth-continued-tape demo placement (WP-103),
Env step after eighth-continued-tape live/mock fills using ninth-hop `q` (WP-104),
ninth-continued-tape `Action::dispatch` drained onto the report (WP-105),
guarded placement of ninth-continued-tape orders (WP-106),
ninth-continued-tape receipt reconcile via `--ninth-continued-user-data-json` (WP-107),
mock wait-for-user-data after ninth-continued-tape placement (WP-108),
live-socket wait after ninth-continued-tape demo placement (WP-109),
Env step after ninth-continued-tape live/mock fills using tenth-hop `q` (WP-110),
tenth-continued-tape `Action::dispatch` drained onto the report (WP-111),
guarded placement of tenth-continued-tape orders (WP-112),
tenth-continued-tape receipt reconcile via `--tenth-continued-user-data-json` (WP-113),
mock wait-for-user-data after tenth-continued-tape placement (WP-114),
live-socket wait after tenth-continued-tape demo placement (WP-115),
Env step after tenth-continued-tape live/mock fills using eleventh-hop `q` (WP-116),
eleventh-continued-tape `Action::dispatch` drained onto the report (WP-117),
guarded placement of eleventh-continued-tape orders (WP-118),
eleventh-continued-tape receipt reconcile via `--eleventh-continued-user-data-json` (WP-119),
mock wait-for-user-data after eleventh-continued-tape placement (WP-120),
live-socket wait after eleventh-continued-tape demo placement (WP-121),
Env step after eleventh-continued-tape live/mock fills using twelfth-hop `q` (WP-122),
twelfth-continued-tape `Action::dispatch` drained onto the report (WP-123),
guarded placement of twelfth-continued-tape orders (WP-124),
twelfth-continued-tape receipt reconcile via `--twelfth-continued-user-data-json` (WP-125),
mock wait-for-user-data after twelfth-continued-tape placement (WP-126),
live-socket wait after twelfth-continued-tape demo placement (WP-127),
Env step after twelfth-continued-tape live/mock fills using thirteenth-hop `q` (WP-128),
thirteenth-continued-tape `Action::dispatch` drained onto the report (WP-129),
guarded placement of thirteenth-continued-tape orders (WP-130),
thirteenth-continued-tape receipt reconcile via `--thirteenth-continued-user-data-json` (WP-131),
mock wait-for-user-data after thirteenth-continued-tape placement (WP-132),
live-socket wait after thirteenth-continued-tape demo placement (WP-133),
Env step after thirteenth-continued-tape live/mock fills using fourteenth-hop `q` (WP-134),
fourteenth-continued-tape `Action::dispatch` drained onto the report (WP-135),
guarded placement of fourteenth-continued-tape orders (WP-136),
fourteenth-continued-tape receipt reconcile via `--fourteenth-continued-user-data-json` (WP-137),
mock wait-for-user-data after fourteenth-continued-tape placement (WP-138),
live-socket wait after fourteenth-continued-tape demo placement (WP-139),
Env step after fourteenth-continued-tape live/mock fills using fifteenth-hop `q` (WP-140),
fifteenth-continued-tape `Action::dispatch` drained onto the report (WP-141),
guarded placement of fifteenth-continued-tape orders (WP-142),
fifteenth-continued-tape receipt reconcile via `--fifteenth-continued-user-data-json` (WP-143),
mock wait-for-user-data after fifteenth-continued-tape placement (WP-144),
live-socket wait after fifteenth-continued-tape demo placement (WP-145),
Env step after fifteenth-continued-tape live/mock fills using sixteenth-hop `q` (WP-146),
sixteenth-continued-tape `Action::dispatch` drained onto the report (WP-147),
guarded placement of sixteenth-continued-tape orders (WP-148),
sixteenth-continued-tape receipt reconcile via `--sixteenth-continued-user-data-json` (WP-149),
mock wait-for-user-data after sixteenth-continued-tape placement (WP-150),
live-socket wait after sixteenth-continued-tape demo placement (WP-151),
Env step after sixteenth-continued-tape live/mock fills using seventeenth-hop `q` (WP-152),
seventeenth-continued-tape `Action::dispatch` drained onto the report (WP-153),
guarded placement of seventeenth-continued-tape orders (WP-154),
seventeenth-continued-tape receipt reconcile via `--seventeenth-continued-user-data-json` (WP-155),
mock wait-for-user-data after seventeenth-continued-tape placement (WP-156),
live-socket wait after seventeenth-continued-tape demo placement (WP-157),
Env step after seventeenth-continued-tape live/mock fills using eighteenth-hop `q` (WP-158),
eighteenth-continued-tape `Action::dispatch` drained onto the report (WP-159),
guarded placement of eighteenth-continued-tape orders (WP-160),
eighteenth-continued-tape receipt reconcile via `--eighteenth-continued-user-data-json` (WP-161),
mock wait-for-user-data after eighteenth-continued-tape placement (WP-162),
live-socket wait after eighteenth-continued-tape demo placement (WP-163),
Env step after eighteenth-continued-tape live/mock fills using nineteenth-hop `q` (WP-164),
nineteenth-continued-tape `Action::dispatch` drained onto the report (WP-165),
guarded placement of nineteenth-continued-tape orders (WP-166),
nineteenth-continued-tape receipt reconcile via `--nineteenth-continued-user-data-json` (WP-167),
mock wait-for-user-data after nineteenth-continued-tape placement (WP-168),
live-socket wait after nineteenth-continued-tape demo placement (WP-169),
Env step after nineteenth-continued-tape live/mock fills using twentieth-hop `q` (WP-170),
twentieth-continued-tape `Action::dispatch` drained onto the report (WP-171),
guarded placement of twentieth-continued-tape orders (WP-172),
twentieth-continued-tape receipt reconcile via `--twentieth-continued-user-data-json` (WP-173),
mock wait-for-user-data after twentieth-continued-tape placement (WP-174),
live-socket wait after twentieth-continued-tape demo placement (WP-175),
Env step after twentieth-continued-tape live/mock fills using twenty-first-hop `q` (WP-176),
twenty-first-continued-tape `Action::dispatch` drained onto the report (WP-177),
guarded placement of twenty-first-continued-tape orders (WP-178),
twenty-first-continued-tape receipt reconcile via `--twenty-first-continued-user-data-json` (WP-179),
mock wait-for-user-data after twenty-first-continued-tape placement (WP-180),
live-socket wait after twenty-first-continued-tape demo placement (WP-181),
Env step after twenty-first-continued-tape live/mock fills using twenty-second-hop `q` (WP-182),
twenty-second-continued-tape `Action::dispatch` drained onto the report (WP-183),
guarded placement of twenty-second-continued-tape orders (WP-184),
twenty-second-continued-tape receipt reconcile via `--twenty-second-continued-user-data-json` (WP-185),
mock wait-for-user-data after twenty-second-continued-tape placement (WP-186),
live-socket wait after twenty-second-continued-tape demo placement (WP-187),
Env step after twenty-second-continued-tape live/mock fills using twenty-third-hop `q` (WP-188),
twenty-third-continued-tape `Action::dispatch` drained onto the report (WP-189),
guarded placement of twenty-third-continued-tape orders (WP-190),
twenty-third-continued-tape receipt reconcile via `--twenty-third-continued-user-data-json` (WP-191),
mock wait-for-user-data after twenty-third-continued-tape placement (WP-192),
live-socket wait after twenty-third-continued-tape demo placement (WP-193),
Env step after twenty-third-continued-tape live/mock fills using twenty-fourth-hop `q` (WP-194),
twenty-fourth-continued-tape `Action::dispatch` drained onto the report (WP-195),
guarded placement of twenty-fourth-continued-tape orders (WP-196),
twenty-fourth-continued-tape receipt reconcile via `--twenty-fourth-continued-user-data-json` (WP-197),
mock wait-for-user-data after twenty-fourth-continued-tape placement (WP-198),
live-socket wait after twenty-fourth-continued-tape demo placement (WP-199),
Env step after twenty-fourth-continued-tape live/mock fills using twenty-fifth-hop `q` (WP-200),
twenty-fifth-continued-tape `Action::dispatch` drained onto the report (WP-201),
guarded placement of twenty-fifth-continued-tape orders (WP-202),
twenty-fifth-continued-tape receipt reconcile via `--twenty-fifth-continued-user-data-json` (WP-203),
mock wait-for-user-data after twenty-fifth-continued-tape placement (WP-204),
live-socket wait after twenty-fifth-continued-tape demo placement (WP-205),
Env step after twenty-fifth-continued-tape live/mock fills using twenty-sixth-hop `q` (WP-206),
twenty-sixth-continued-tape `Action::dispatch` drained onto the report (WP-207),
guarded placement of twenty-sixth-continued-tape orders (WP-208),
twenty-sixth-continued-tape receipt reconcile via `--twenty-sixth-continued-user-data-json` (WP-209),
mock wait-for-user-data after twenty-sixth-continued-tape placement (WP-210),
live-socket wait after twenty-sixth-continued-tape demo placement (WP-211),
Env step after twenty-sixth-continued-tape live/mock fills using twenty-seventh-hop `q` (WP-212),
twenty-seventh-continued-tape `Action::dispatch` drained onto the report (WP-213),
guarded placement of twenty-seventh-continued-tape orders (WP-214),
twenty-seventh-continued-tape receipt reconcile via `--twenty-seventh-continued-user-data-json` (WP-215),
mock wait-for-user-data after twenty-seventh-continued-tape placement (WP-216),
live-socket wait after twenty-seventh-continued-tape demo placement (WP-217),
Env step after twenty-seventh-continued-tape live/mock fills using twenty-eighth-hop `q` (WP-218),
twenty-eighth-continued-tape `Action::dispatch` drained onto the report (WP-219),
guarded placement of twenty-eighth-continued-tape orders (WP-220),
twenty-eighth-continued-tape receipt reconcile via `--twenty-eighth-continued-user-data-json` (WP-221),
mock wait-for-user-data after twenty-eighth-continued-tape placement (WP-222),
live-socket wait after twenty-eighth-continued-tape demo placement (WP-223),
Env step after twenty-eighth-continued-tape live/mock fills using twenty-ninth-hop `q` (WP-224),
twenty-ninth-continued-tape `Action::dispatch` drained onto the report (WP-225),
guarded placement of twenty-ninth-continued-tape orders (WP-226),
twenty-ninth-continued-tape receipt reconcile via `--twenty-ninth-continued-user-data-json` (WP-227),
mock wait-for-user-data after twenty-ninth-continued-tape placement (WP-228),
live-socket wait after twenty-ninth-continued-tape demo placement (WP-229),
Env step after twenty-ninth-continued-tape live/mock fills using thirtieth-hop `q` (WP-230),
thirtieth-continued-tape `Action::dispatch` drained onto the report (WP-231),
guarded placement of thirtieth-continued-tape orders (WP-232),
the guard refusal, live wait option guards,
mock placement receipts, mocked frame-source reconciliation, and captured
receipt-to-user-stream reconciliation without live network or keys.

See the **WP-020 training loop** section below for rollout collection, the
`WolfPpoTrainDriver`, and checkpoint save/load.

## WoLF-PPO training loop and checkpoints (WP-020)

### Modules (`trolly_gym::train`, requires `--features torch`)

| Module | Contents |
|--------|---------|
| `train::rollout` | `OnPolicyTransition`, `RolloutCollector`, `compute_gae` |
| `train::driver` | `WolfPpoTrainDriver`, `TrainMetrics`, `TrainDriverConfig` |
| `train::checkpoint` | `save_checkpoint`, `load_checkpoint` |

### Rollout collection

[`RolloutCollector`](src/train/rollout.rs) steps a caller-supplied closure for
`horizon` timesteps, recording observations, sampled actions, log-probabilities,
and critic values.  After collection, `into_batch(bootstrap_value)` computes
GAE(γ, λ) returns and advantages and wraps everything into a [`RolloutBatch`]
compatible with `PpoTrainer`/`WolfPpoTrainer`.

```rust
use trolly_gym::train::rollout::{RolloutCollector, StepOutput};
use trolly_gym::ppo::{ActorCritic, PpoConfig};
use tch::nn;

let vs = nn::VarStore::new(tch::Device::Cpu);
let ac = ActorCritic::new(&vs, 4, 3, &PpoConfig::default());

let mut collector = RolloutCollector::new(/*horizon=*/64, /*gamma=*/0.99, /*lambda=*/0.95);
collector.collect(&ac, vec![0.0_f32; 4], |obs, _action| StepOutput {
    next_observation: obs,   // advance your env here
    reward: 0.0,
    done: false,
});
let batch = collector.into_batch(0.0);
```

The env-step closure receives the **current observation** and the **sampled
action index** and must return a `StepOutput` (next observation, reward, done).
In CI/tests a mock closure is used; in production wrap `Env::step`.

### Training driver

[`WolfPpoTrainDriver`](src/train/driver.rs) wraps `WolfPpoTrainer` with a
single `train_step` entry point that collects, computes GAE, and runs the
multi-epoch PPO/WoLF-PPO update:

```rust
use trolly_gym::train::{WolfPpoTrainDriver, TrainDriverConfig, StepOutput};
use trolly_gym::ppo::WolfPpoConfig;

let cfg = TrainDriverConfig {
    obs_dim: 4,
    num_actions: 3,
    horizon: 64,
    gamma: 0.99,
    gae_lambda: 0.95,
};
let mut driver = WolfPpoTrainDriver::new(cfg, WolfPpoConfig::default());

for _step in 0..100 {
    let metrics = driver.train_step(
        vec![0.0_f32; 4],               // initial observation
        |obs, _action| StepOutput {     // env closure
            next_observation: obs,
            reward: 0.0,
            done: false,
        },
        0.0,                            // bootstrap value
        None,                           // optional NES target for distance logging
    );
    println!(
        "policy_loss={:.4}  value_loss={:.4}  entropy={:.4}  lr={}",
        metrics.policy_loss, metrics.value_loss, metrics.entropy, metrics.active_lr
    );
}
```

#### `TrainMetrics` fields

| Field | Type | Description |
|-------|------|-------------|
| `policy_loss` | `f64` | Mean combined PPO loss (L^CLIP − c1·L^VF + c2·S) |
| `value_loss` | `f64` | Diagnostic value-MSE loss (same gradient; separate readout) |
| `entropy` | `f64` | Mean per-sample policy entropy H[π] over the rollout |
| `nes_distance` | `Option<f64>` | Euclidean distance to the provided NES target |
| `active_lr` | `f64` | WoLF learning rate used (α_WIN or α_LOSE) |
| `steps_collected` | `usize` | Env steps in this training step |

### Checkpoint save / load

Checkpoints are written with `tch::nn::VarStore::save`.  The recommended
extension is `.safetensors` (cross-language, readable from Python with the
[`safetensors`](https://github.com/huggingface/safetensors) library).  All
named parameters are stored; the network architecture must match on load.

```rust
use trolly_gym::train::checkpoint::{save_checkpoint, load_checkpoint};
use trolly_gym::ppo::{PpoTrainer, PpoConfig};

let mut trainer = PpoTrainer::new(4, 3, PpoConfig::default());
// … train …
save_checkpoint(&trainer.vs, "/tmp/actor_critic.safetensors").unwrap();

// ── Restore into a fresh network with the same architecture ───────
let mut trainer2 = PpoTrainer::new(4, 3, PpoConfig::default());
load_checkpoint(&mut trainer2.vs, "/tmp/actor_critic.safetensors").unwrap();
// trainer2.actor_critic now has the same weights as trainer.actor_critic
```

**Format notes:**

| Extension | Format | Notes |
|-----------|--------|-------|
| `.safetensors` | [SafeTensors](https://github.com/huggingface/safetensors) | **Recommended.** Cross-language; readable from Python via `safetensors.torch.load_file`. |
| `.ckpt` (or any non-`.pt`/`.bin`) | libtorch C++ module format | tch-native binary; not directly readable from Python. |

> **Warning:** do **not** use `.pt` or `.bin` extensions with `VarStore::save` /
> `VarStore::load`.  tch uses the libtorch C++ module format when *saving*
> (regardless of extension), but routes `.pt`/`.bin` to a pickle-based loader
> when *loading* — causing a format mismatch and a runtime error.

- Architecture must match: variable names and tensor shapes are fixed at
  network construction time and must align with the checkpoint. For LNN
  checkpoints, recreate the model with `ActorCriticArchitecture::Liquid`, the
  same `hidden_sizes`, and the same `liquid_steps` before loading.
- Device: saved/loaded on CPU in the current implementation.

### Short training runs with checkpoints

For development smoke tests, use [`smoke_train_loop`](src/train/smoke.rs) (generic
env-step hook) or [`run_wolf_ppo_self_play_with_checkpoints`](src/games/trainer.rs)
(matrix-game harness). Both write one checkpoint file per step/update:

```rust
use trolly_gym::games::{
    matching_pennies::{matching_pennies_weighted, WEIGHTED_NES},
    run_wolf_ppo_self_play_with_checkpoints, SelfPlayConfig,
};
use trolly_gym::ppo::WolfPpoConfig;
use trolly_gym::train::{smoke_train_loop, SmokeTrainConfig};

// Matrix-game correctness benchmark — 3 updates, checkpoints in /tmp/mp_ckpt/
let (result, paths) = run_wolf_ppo_self_play_with_checkpoints(
    &matching_pennies_weighted(),
    &WEIGHTED_NES,
    SelfPlayConfig { num_updates: 3, batch_size: 8, ..Default::default() },
    WolfPpoConfig::default(),
    "/tmp/mp_ckpt",
);

// Generic driver smoke — synthetic rewards, checkpoints in temp dir
let (metrics, paths) = smoke_train_loop(SmokeTrainConfig {
    num_steps: 3,
    checkpoint_dir: Some("/tmp/driver_ckpt".into()),
    ..Default::default()
});
```

Run the integration tests:

```bash
export LIBTORCH=/path/to/libtorch
export LD_LIBRARY_PATH=$LIBTORCH/lib:$LD_LIBRARY_PATH
cargo test -p trolly-gym --features torch --test train_loop
```

### Env integration hook

`RolloutCollector::collect` accepts any `FnMut(Vec<f32>, i64) -> StepOutput`
closure, making it straightforward to wrap `Env::step`:

```rust
// Pseudocode
let mut gym_env = Env::new(EnvConfig::new("BTCUSDT"), egress);
collector.collect(&ac, gym_env.observation_window().flattened(), |_obs, action_i| {
    let a = Action::from_index(action_i);  // adapt index → Action
    let step_result = gym_env.step(a).unwrap();
    StepOutput {
        next_observation: step_result.observation,
        reward: step_result.reward as f32,
        done: step_result.done,
    }
});
```

No live Binance connection is needed in CI — mock the closure with synthetic
observations and rewards (see unit tests in `src/train/`).

### Running the train tests

```bash
export LIBTORCH_USE_PYTORCH=1
export LIBTORCH_BYPASS_VERSION_CHECK=1
export RUSTFLAGS="-L /usr/lib/gcc/x86_64-linux-gnu/13"

cargo test -p trolly-gym                        # no libtorch (env, replay, games NES)
cargo test -p trolly-gym --features torch       # all tests including train + checkpoint
```

---

## Matrix-game validation harness (WP-019)

Validates WoLF-PPO on offline two-player zero-sum matrix games before any
live-stream integration. Games and NES targets are taken from the payoff tables
in Ratcliffe et al. (2019).

### Games

| Variant | Payoff matrix (row player) | Known NES |
|---------|---------------------------|-----------|
| Matching Pennies — standard | `[[1,−1],[−1,1]]` | P(H) = 0.5, P(T) = 0.5 |
| Matching Pennies — weighted (Table IIa) | `[[2,−1],[−1,1]]` | **P(H) = 0.4**, P(T) = 0.6 |
| Rock–Paper–Scissors — standard | skew-symmetric, ±1 | P(R)=P(P)=P(S) = 1/3 |
| Rock–Paper–Scissors — weighted (Table IIb) | `[[0,−2,2],[2,0,−1],[−2,1,0]]` | **P(R)=0.2, P(P)=0.4, P(S)=0.4** |

### Metric (paper Table I)

After a training run of N update steps, the metric is:

```
max_distance = max{ d(πₖ, NES) : k ∈ {N−9, …, N} }
```

where `d` is the Euclidean distance and πₖ are the row player's policy
probabilities extracted from the softmax of the actor logits.

### Self-play training loop

Both players are initialised with independent networks. At each update step:

1. A batch of `batch_size` interactions is sampled from the current joint policy.
2. Advantages are centred: `adv_t = r_t − mean(r)`.
3. PPO (or WoLF-PPO) gradient steps are applied to each player independently.
4. The row player's policy probabilities are recorded and compared to the NES.

The actor-critic backend is selected through `PpoConfig::architecture`. The
default is `ActorCriticArchitecture::Mlp`; use
`ActorCriticArchitecture::Liquid` to run the LNN policy/value backend.

The column player's payoff is `−row_payoff` (zero-sum); WoLF-PPO's episode
return is the mean batch payoff for that player.

### MLP vs LNN policy heads (WP-021)

The MLP actor-critic remains the default and is the baseline for reproducing
the WP-019 matrix-game results. `ActorCriticArchitecture::Liquid` selects a
fixed-step liquid neural network (LNN) backend with the same categorical
policy/value heads and the same PPO/WoLF-PPO update API.

| Backend | Strengths | Trade-offs |
|---------|-----------|------------|
| `Mlp` | Small, deterministic baseline; fastest checkpoint and matrix-game smoke path. | Less temporal inductive bias; stream history must be encoded in the observation window. |
| `Liquid` | Recurrent-style state update inside each forward pass; useful for testing adaptive dynamics before stream-backed policies. | More parameters and liquid-step hyperparameters; convergence trend is exploratory until extended benchmarks are run locally. |

Run MLP and LNN as independent experiment configs over the same game suite:

```rust
use trolly_gym::games::{
    matching_pennies::{matching_pennies_weighted, WEIGHTED_NES},
    run_wolf_ppo_self_play, SelfPlayConfig,
};
use trolly_gym::ppo::{ActorCriticArchitecture, PpoConfig, WolfPpoConfig};

let game = matching_pennies_weighted();

let mlp = run_wolf_ppo_self_play(
    &game,
    &WEIGHTED_NES,
    SelfPlayConfig::default(),
    WolfPpoConfig::default(),
);

let lnn_cfg = WolfPpoConfig {
    ppo: PpoConfig {
        architecture: ActorCriticArchitecture::Liquid,
        ..Default::default()
    },
    ..Default::default()
};
let lnn = run_wolf_ppo_self_play(&game, &WEIGHTED_NES, SelfPlayConfig::default(), lnn_cfg);

println!("MLP max NES distance: {:.4}", mlp.max_distance_last_10);
println!("LNN max NES distance: {:.4}", lnn.max_distance_last_10);
```

These runs are parallel in the experiment sense: separate model initialisation,
optimizer state, configs, and seeds. They can be executed concurrently by a
caller or benchmark harness, but the crate does not require multi-GPU or a
shared parallel-training runtime.

### Public API

All types live in `trolly_gym::games` (requires `--features torch`):

```rust
use trolly_gym::games::{
    matching_pennies::{matching_pennies_weighted, WEIGHTED_NES},
    run_wolf_ppo_self_play, run_ppo_self_play, SelfPlayConfig,
};
use trolly_gym::ppo::{ActorCriticArchitecture, PpoConfig, WolfPpoConfig};

let game = matching_pennies_weighted();

// WoLF-PPO
let result = run_wolf_ppo_self_play(
    &game,
    &WEIGHTED_NES,
    SelfPlayConfig::default(),        // 200 updates, batch 64
    WolfPpoConfig::default().with_alpha_lose(0.1),
);
println!("max NES distance (last 10): {:.4}", result.max_distance_last_10);

// WoLF-PPO with the liquid neural network actor-critic
let lnn_cfg = WolfPpoConfig {
    ppo: PpoConfig {
        architecture: ActorCriticArchitecture::Liquid,
        ..Default::default()
    },
    ..Default::default()
};
let _lnn_result = run_wolf_ppo_self_play(
    &game,
    &WEIGHTED_NES,
    SelfPlayConfig::default(),
    lnn_cfg,
);

// Standard PPO
let ppo_result = run_ppo_self_play(&game, &WEIGHTED_NES, SelfPlayConfig::default());
```

### Default test (always offline)

```bash
cargo test -p trolly-gym                        # no libtorch needed
cargo test -p trolly-gym --features torch       # includes torch-gated smoke tests
```

The always-run tests verify NES arithmetic and the distance metric with no
libtorch dependency. The torch-gated smoke tests prove a WoLF-PPO training
step completes and returns a finite NES distance.

---

## Synthetic microstructure benchmark (WP-022)

Offline training benchmark with **stream-shaped observations** and **real
mark-to-market rewards** — bridges matrix-game WoLF-PPO validation (WP-019) and
the live stream [`Env`](src/env.rs).

| Role | Matrix games (WP-019) | Microstructure (WP-022) |
|------|----------------------|-------------------------|
| WoLF-PPO / NES correctness | ✅ primary | ❌ single-agent |
| Rollout + GAE + checkpoints | partial | ✅ full episodic MDP |
| Observation layout | constant scalar | depth features (7/frame); WP-032 adds a parallel ladder frame |
| Reward | in-game payoff | `q_new × Δmid − Δcost` (ladder integral; mid is mark-only) |

### Public API

Sim types are always available (no libtorch):

```rust
use trolly_gym::sim::{MicrostructureConfig, MicrostructureSim};
use trolly_gym::action::Action;

let mut sim = MicrostructureSim::new(MicrostructureConfig::default());
let obs = sim.reset();
let step = sim.step(Action::Buy);
```

Training driver (`--features torch`):

```rust
use trolly_gym::train::{run_microstructure_train_with_checkpoints, MicrostructureTrainConfig};

let (metrics, stats, paths) = run_microstructure_train_with_checkpoints(
    MicrostructureTrainConfig::default(),
);
```

### Tests and timed runs

```bash
cargo test -p trolly-gym                              # includes sim unit tests
cargo test -p trolly-gym --features torch --test microstructure_train

export LIBTORCH=/path/to/libtorch
export LD_LIBRARY_PATH=$LIBTORCH/lib:$LD_LIBRARY_PATH
cargo run -p trolly-gym --features torch --example microstructure_train_snapshots
```

---

## Depth-ladder microstructure (WP-032)

WP-022's unit-lot MDP charged a **flat** `trade_cost` on `{Hold,Buy,Sell}` snaps
to `q ∈ {-1,0,1}`. That fee did not depend on depth, so the weekday trainer had
nothing learnable in `(δ, λ)`. WP-032 replaces the fee with a linear bid/ask
**depth ladder**:

```
α(v) = δ + λ v
```

`v` is cumulative size already taken on that side (inventory depth), not mid
and not wall-clock. Walking inventory `q_from → q_to` pays the integral
`∫ α(v) dv` (or the matching discrete rung sum) on the consumed side. Crossing
zero splits at the origin; paid cost is not refunded. Mid `s` is used only to
mark inventory:

```
r = q_new · Δs − Δcost
```

`δ` keeps the WP-022 name `trade_cost`. Default `λ = 0.25`. Set
`MicrostructureConfig::unit_lot_compat()` (`λ = 0`, fixed seed) to recover the
old flat-fee snap for regression.

### Parallel ladder observations

The stream [`Env`](src/env.rs) **7-D** depth extractor
(`best_bid, bid_qty, best_ask, ask_qty, spread, mid, update_id`) is unchanged.
Live `Action::{Hold,Buy,Sell}` / `PolicyProvider` / ONNX stay on that layout.

The sim exposes a **parallel** ladder frame (`sim.ladder_observation()`):

| per rung | meaning |
|----------|---------|
| `v_k` | depth coordinate `k · Δv` |
| `α_ask`, `α_bid` | `δ + λ v_k` on each side |
| `Δα` | level-indexed `λ Δv` (not a time difference) |
| `q` | current inventory |

Flattened size is `V × 5` (`ladder_obs_dim`). WP-033's Gaussian MLP will read
this frame; do not concatenate it into the 7-D stream window.

## Gaussian inventory policy (WP-033)

The weekday microstructure job now trains a **tanh-Gaussian MLP** on the
flattened ladder (`V × 5`), not the old 3-logit unit-lot snap.

- Actor: `z ~ N(μ, σ)`, target inventory `a = tanh(z) ∈ (-1, 1)`
- Env: `MicrostructureSim::step_target(a)` walks `q → a` and pays `∫ α(v) dv`
- Rollouts store `action: f32`; matrix self-play stays categorical 3-logit
- Checkpoints: `checkpoints/gpu_train_orchestrator/microstructure/gaussian_mlp/`
- Do **not** resume `_retired_unit_lot_microstructure/` (shape mismatch)
- Eval: held-out **mean-action** `tanh(μ)` vs Hold `a = 0`, plus mean `|q|`
  (planted `λ > 0` should mean-revert inventory). Do not log last in-episode
  reward as the job metric.
- Live `PolicyProvider` / ONNX / Binance stay on discrete `{Hold,Buy,Sell}`

```bash
cargo test -p trolly-gym --features torch --lib gaussian
```

## Liquid-on-rungs (WP-034)

The Liquid FA for the ladder MDP consumes rungs as `[batch, V, F]`:
`x_k = [v_k, α_ask, α_bid, Δα, q]`. The cell is driven with **`x_k` each
step** (`liquid_steps = V`); it does not repeat one flattened `x`, and `h`
does not persist across env steps. The input gate is scaled by rung width
`Δv` so the unroll tracks `∫ α(v) dv`. Readout is the same tanh-Gaussian
`(μ, logσ, V)` as WP-033. Matrix-game Liquid stays categorical on a flat
vector. Checkpoints: `microstructure/gaussian_liquid/`.

### Seed resampling

Train episodes **resample mid-path seeds** (`resample_episode_seeds`, default
on). `ingest_sim_ticks` / `generate_resampled_tick_rows` split a requested
length across several Hold episodes so a single 64-tick Hold tape is not the
only mid path. Discrete unit-lot tests that need a frozen seed should set
`resample_episode_seeds: false`.

---

### Extended benchmark (`#[ignore]`)

Reproduce the paper trend: WoLF-PPO converges closer to the NES than standard
PPO on weighted Matching Pennies with `α_LOSE ∈ {0.1, 0.01}`.

```bash
export LIBTORCH_USE_PYTORCH=1
export LIBTORCH_BYPASS_VERSION_CHECK=1
export RUSTFLAGS="-L /usr/lib/gcc/x86_64-linux-gnu/13"
cargo test -p trolly-gym --features torch -- --include-ignored \
    benchmark_wolf_ppo_closer_to_nes_weighted_matching_pennies
```

Expected output: `WoLF-PPO (0.1)` and/or `WoLF-PPO (0.01)` mean max-distance
≤ PPO mean max-distance over 10 seeds × 200 updates.

The LNN exploratory trend check uses the same setup with
`ActorCriticArchitecture::Liquid`:

```bash
cargo test -p trolly-gym --features torch -- --include-ignored \
    benchmark_lnn_wolf_ppo_closer_to_nes_weighted_matching_pennies
```

If the LNN trend differs from the MLP baseline, keep the run output with the
experiment notes; the LNN head is intentionally additive and does not replace
the validated MLP path.

---

## WoLF-PPO (WP-018)

### Rationale

Market-making is a multi-agent game; vanilla PPO can cycle or fail to converge
near Nash equilibria because a fixed learning rate cannot distinguish between
"already at equilibrium" and "need to adapt". **WoLF-PPO** (Win-or-Learn-Fast
Policy Proximal Optimization, [Ratcliffe et al., IEEE CoG 2019][paper_176])
adds a simple dual-rate mechanism that provably drives convergence to
Nash-Equilibrium Seeking (NES) strategies in matrix games, and generalises to
multi-agent trading environments.

### Algorithm overview

1. **PPO clipped surrogate** (Schulman et al., 2017):

   ```
   L^CLIP(θ) = E[min(r_t(θ)·Â_t, clip(r_t(θ), 1−ε, 1+ε)·Â_t)]
   L^VF(θ)  = MSE(V_θ(s_t), R_t)
   L(θ)     = L^CLIP − c1·L^VF + c2·H[π_θ(·|s_t)]
   ```

2. **WoLF dual learning rates** — rolling average payoff as NES payoff proxy:

   | Condition | Learning rate |
   |-----------|---------------|
   | `V > V̄` (winning — above rolling average) | `α_WIN = α_LOSE / 4` |
   | `V ≤ V̄` (losing — at or below rolling average) | `α_LOSE` |

   Smaller `α_WIN` prevents overshooting at equilibrium; larger `α_LOSE`
   allows fast recovery when losing.

3. **Selectable actor-critic** — the default remains the shared MLP trunk with
   tanh activations, categorical policy head (softmax over discrete actions),
   and scalar value head. `ActorCriticArchitecture::Liquid` selects an LNN
   backend: a fixed-step liquid state update followed by the same policy/value
   heads. Default hidden sizes `[20, 20]` match the matrix-game experiments in
   Ratcliffe et al.; for the LNN, the first hidden size is the liquid state
   width and remaining sizes are readout layers.

### Hyperparameters

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `clip_epsilon` (ε) | `f64` | `0.2` | PPO clipping range |
| `entropy_coef` (c2) | `f64` | `0.01` | Entropy bonus weight |
| `value_coef` (c1) | `f64` | `0.5` | Value loss weight |
| `ppo_epochs` | `usize` | `4` | Gradient epochs per rollout |
| `architecture` | `ActorCriticArchitecture` | `Mlp` | Selects MLP or liquid actor-critic |
| `hidden_sizes` | `Vec<i64>` | `[20, 20]` | MLP layers, or LNN state width plus readout layers |
| `liquid_steps` | `usize` | `4` | Fixed liquid update steps when using `Liquid` |
| `lr` | `f64` | `0.01` | Base learning rate (PPO-only mode) |
| `use_adam` | `bool` | `false` | Adam optimizer; default is SGD |
| `alpha_lose` | `f64` | `0.01` | WoLF losing-regime learning rate |
| `alpha_win` | `f64` | `0.0025` | WoLF winning-regime rate (`= alpha_lose / 4`) |
| `payoff_window` | `usize` | `100` | Rolling average window for NES payoff estimate |

### Public API

All types live in `trolly_gym::ppo` (requires `--features torch`):

```rust
use trolly_gym::ppo::{PpoConfig, WolfPpoConfig, PpoTrainer, WolfPpoTrainer, RolloutBatch};

// Pure PPO
let mut trainer = PpoTrainer::new(obs_dim, num_actions, PpoConfig::default());
let loss = trainer.policy_update(&batch);

// WoLF-PPO
let cfg = WolfPpoConfig::default().with_alpha_lose(0.02);
let mut wolf = WolfPpoTrainer::new(obs_dim, num_actions, cfg);
let loss = wolf.policy_update(&batch, episode_return);
let winning = wolf.is_winning();   // true when V > rolling_avg
let lr = wolf.active_lr();         // α_WIN or α_LOSE
```

Collecting a `RolloutBatch`:

```rust
// Collect observations, actions, log_probs, returns, advantages
// then wrap in RolloutBatch (tch Tensors, CPU, Kind::Float / Int64)
let batch = RolloutBatch {
    observations: Tensor::randn(&[T, obs_dim], (Kind::Float, Device::Cpu)),
    actions: action_tensor,          // Kind::Int64 [T]
    old_log_probs: log_prob_tensor,  // Kind::Float [T]
    returns: returns_tensor,         // Kind::Float [T]
    advantages: advantage_tensor,    // Kind::Float [T]
};
```

### Optimizer note

SGD is the default per the paper's matrix-game experiments. Adam can be
selected via `PpoConfig { use_adam: true, .. }`. When using WoLF-PPO, the
dual LR selection overrides whatever base `lr` is set; `alpha_lose` and
`alpha_win` are the effective rates.

### Running the torch tests

```bash
export LIBTORCH_USE_PYTORCH=1
export LIBTORCH_BYPASS_VERSION_CHECK=1
export LD_LIBRARY_PATH="$(python3 -c 'import torch, os; print(os.path.dirname(torch.__file__))')/lib:$LD_LIBRARY_PATH"
export RUSTFLAGS="-L /usr/lib/gcc/x86_64-linux-gnu/13"

cargo test -p trolly-gym --features torch
```

### Citation

Ratcliffe, A., Byde, A., Sherlock, A. (2019).
**WoLF-PPO: A Novel Multi-agent Reinforcement Learning Approach to Algorithmic Trading**.
*IEEE Conference on Games (CoG) 2019.*
[paper_176](https://ieee-cog.org/2019/papers/paper_176.pdf)

---

## RL toolchain analysis (WP-016)

Stack comparison, integration mapping, and train vs inference recommendations:

- **[RL training and inference toolchain analysis](docs/rl-toolchain-analysis.md)** — ADR covering `tch`/libtorch, Candle, Burn, ONNX Runtime, and Python/PyTorch sidecar options; primary decision is Python/offline training with ONNX Runtime inference (`ort` feature), existing `torch` feature retained for research.
