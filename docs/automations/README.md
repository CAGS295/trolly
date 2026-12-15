# Cursor automations (repo-owned instructions)

Paste each **bootstrap one-liner** into the automation **description** and **prompt** once in [cursor.com/automations](https://cursor.com/automations). After that, edit only the linked `.md` file in git — not the Cursor UI.

| Automation | Bootstrap (description **and** prompt) | Canonical instructions (edit in repo) |
| --- | --- | --- |
| **Daily workplan orchestrator** | [`daily-workplan-orchestrator.bootstrap.txt`](daily-workplan-orchestrator.bootstrap.txt) | [`daily-workplan-orchestrator.md`](daily-workplan-orchestrator.md) |
| **Training script maintainer** | [`training-script-maintainer.bootstrap.txt`](training-script-maintainer.bootstrap.txt) | [`training-script-maintainer.md`](training-script-maintainer.md) |
| **Local GPU trainer** (pop-os only) | [`local-gpu-trainer.bootstrap.txt`](local-gpu-trainer.bootstrap.txt) | [`../trainer-local-gpu-loop.md`](../trainer-local-gpu-loop.md) |

## Copy-paste (same text for Description + Prompt)

**Daily workplan orchestrator**

```
Instructions live in `docs/automations/daily-workplan-orchestrator.md` — read and follow that file this run.
```

**Training script maintainer** (repurpose “Continue training locally”)

```
Instructions live in `docs/automations/training-script-maintainer.md` — read and follow that file this run.
```

**Local GPU trainer** (only if you use `agent -p` with an automation; timer usually calls the script directly)

```
Instructions live in `docs/trainer-local-gpu-loop.md` — read and follow that file this run.
```

The agent must `git fetch` / open the repo on the branch you configure for the automation (typically `integrate/orchestrator-branches` for orchestrator + script maintainer).

## Do not train on Cursor Cloud

GPU slices run on **pop-os** (`trolly-gpu-train.timer` → `continue-training-locally.sh`). Cloud automations steer via `trainer/metrics` + commits only.

Loop: [`../gpu-train-orchestration-flow.md`](../gpu-train-orchestration-flow.md).