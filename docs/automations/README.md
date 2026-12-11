# Cursor automations (canonical prompts)

Copy the **prompt** from the linked file into each automation at [cursor.com/automations](https://cursor.com/automations). Set the **description** (UI subtitle) from the one-liner below.

| Automation | Runtime | Description (UI) | Prompt file |
| --- | --- | --- | --- |
| **Daily workplan orchestrator** (`9ac21594-…`) | Cloud | Schedule feature WPs from `WORKPLAN.md` and fresh **Trainer guidance**. Does **not** train models or run ClickHouse. | [`daily-workplan-orchestrator.md`](daily-workplan-orchestrator.md) |
| **Training script maintainer** (repurpose old “GPU training” automation) | Cloud | Read `trainer/metrics` + Trainer guidance; commit `train.env`/scripts so the **next pop-os timer run** trains with better knobs. Does **not** run GPU on cloud. | [`training-script-maintainer.md`](training-script-maintainer.md) |
| **Local GPU trainer** | **pop-os only** (`trolly-gpu-train.timer`) | Train WoLF-PPO slices; ship **Trainer guidance** on ship branch. | [`../trainer-local-gpu-loop.md`](../trainer-local-gpu-loop.md) |

## Do not run training on Cursor Cloud

GPU training belongs on **pop-os** only:

- `systemctl --user start trolly-gpu-train.service`
- `crates/trolly-gym/scripts/continue-training-locally.sh`

If a cloud automation still says “train loop (do not skip)” or runs on schedule without `worker=trolly-gpu`, **disable that schedule** or replace the prompt with [`training-script-maintainer.md`](training-script-maintainer.md).

Loop diagram: [`../gpu-train-orchestration-flow.md`](../gpu-train-orchestration-flow.md).