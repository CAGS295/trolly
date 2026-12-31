"""Offline-testable trainer-metrics diagnostics used by read-train-metrics.sh.

WP-251: flag missing synthetic-shock holdouts and cosine completeness on
POST_PEAK_COLLAPSE. Keep existing pathology flags unchanged.

WP-260: FREEZE_TAIL_DOMINATES + REGIME_SIGN_MISMATCH after ONE-SIDED_SIGN_LOCK
so long-on-freeze (same-sign melt-up vs freeze, freeze is min excess) is not
misread as always-short.
"""

from __future__ import annotations

import json
import re
from typing import Any, Iterable, Mapping, Optional, Sequence

SYNTH_REGIMES = (
    "melt-up-squeeze",
    "flash-crash",
    "liquidity-freeze",
    "normal",
)
COSINE_LR_THRESHOLD = 5e-5
HOLDOUT_TAG = "benchmark-holdout"

# Canonical WP-248 frozen holdout slice-id prefixes (published seeder ids).
PUBLISHED_HOLDOUT_SLICE_MARKERS = (
    "bench-normal-baseline-holdout-",
    "bench-black-swan-flash-crash-holdout-",
    "bench-black-swan-liquidity-freeze-holdout-",
    "bench-black-swan-melt-up-squeeze-holdout-",
)

HEADER_RE = re.compile(r"^===\s+microstructure\s+(\S+)")
CKPT_RE = re.compile(
    r"^\s*checkpoint\s+updates=(\d+)\s+lr=([^\s]+).*?bench_score=([+-]?\d+(?:\.\d+)?)"
)
HOLDOUT_SLICE_RE = re.compile(
    r"benchmark\s+arch=(\S+)\s+partition=holdout\s+slice=(\S+)"
)


def load_sim(path: str = "docs/training-sim.json") -> dict[str, Any]:
    try:
        with open(path, "r", encoding="utf-8") as fh:
            data = json.load(fh)
        return data if isinstance(data, dict) else {}
    except OSError:
        return {}


def parse_arch_ckpts(metrics_log: str) -> dict[str, list[tuple[int, float, str]]]:
    """Parse per-arch checkpoint trajectories from metrics.log."""
    arch_ckpts: dict[str, list[tuple[int, float, str]]] = {}
    cur_arch: Optional[str] = None
    for raw_line in (metrics_log or "").splitlines():
        mh = HEADER_RE.match(raw_line)
        if mh:
            cur_arch = mh.group(1)
            arch_ckpts[cur_arch] = []
            continue
        if cur_arch:
            mc = CKPT_RE.match(raw_line)
            if mc:
                arch_ckpts[cur_arch].append(
                    (int(mc.group(1)), float(mc.group(3)), mc.group(2))
                )
    return arch_ckpts


def parse_holdout_slice_ids_from_metrics(
    metrics_log: str, arch: Optional[str] = None
) -> list[str]:
    """Published holdout slice ids from metrics.log `partition=holdout` lines."""
    ids: list[str] = []
    seen: set[str] = set()
    for mh in HOLDOUT_SLICE_RE.finditer(metrics_log or ""):
        row_arch, slice_id = mh.group(1), mh.group(2)
        if arch is not None and row_arch != arch:
            continue
        if slice_id not in seen:
            seen.add(slice_id)
            ids.append(slice_id)
    return ids


def _as_dict_rows(value: Any) -> list[dict[str, Any]]:
    if not isinstance(value, list):
        return []
    return [row for row in value if isinstance(row, dict)]


def row_matches_regime(row: Mapping[str, Any], regime: str) -> bool:
    tags = row.get("tags") or []
    sid = str(row.get("slice_id", ""))
    if regime in tags or regime in sid:
        return True
    # Match Rust synthetic_regime_key: slice_id.contains("melt-up").
    if regime == "melt-up-squeeze" and "melt-up" in sid:
        return True
    return False


def _row_excess(row: Mapping[str, Any]) -> float:
    return float(row.get("excess_reward", 0.0))


def _signed_mean_q(row: Mapping[str, Any]) -> Optional[float]:
    """Signed mean_inventory, or None when the field is missing/unparseable."""
    sq = row.get("mean_inventory")
    if sq is None:
        return None
    try:
        return float(sq)
    except (TypeError, ValueError):
        return None


def freeze_tail_dominates_flag(
    valid: Sequence[Mapping[str, Any]], min_ex: float
) -> Optional[str]:
    """Flag when a liquidity-freeze slice is the min-excess driver below -200."""
    for row in valid:
        if not row_matches_regime(row, "liquidity-freeze"):
            continue
        ex = _row_excess(row)
        if ex < -200.0 and ex == min_ex:
            return (
                f"FREEZE_TAIL_DOMINATES (liquidity-freeze excess={ex:.1f} is min_excess)"
            )
    return None


def regime_sign_mismatch_flag(valid: Sequence[Mapping[str, Any]]) -> Optional[str]:
    """Same-sign mean_q on melt-up vs freeze with opposite excess signs.

    Skip rows that lack mean_inventory (do not crash).
    """
    melt_rows = [r for r in valid if row_matches_regime(r, "melt-up-squeeze")]
    freeze_rows = [r for r in valid if row_matches_regime(r, "liquidity-freeze")]
    for melt in melt_rows:
        mq = _signed_mean_q(melt)
        if mq is None:
            continue
        melt_ex = _row_excess(melt)
        for freeze in freeze_rows:
            fq = _signed_mean_q(freeze)
            if fq is None:
                continue
            same_side = (mq > 0.2 and fq > 0.2) or (mq < -0.2 and fq < -0.2)
            freeze_ex = _row_excess(freeze)
            opposite = (melt_ex > 0.0 and freeze_ex < 0.0) or (
                melt_ex < 0.0 and freeze_ex > 0.0
            )
            if same_side and opposite:
                return (
                    f"REGIME_SIGN_MISMATCH (melt-up mean_q={mq:+.3f} excess={melt_ex:+.1f} "
                    f"vs freeze mean_q={fq:+.3f} excess={freeze_ex:+.1f})"
                )
    return None


def covered_synth_regimes(rows: Iterable[Mapping[str, Any]]) -> set[str]:
    covered: set[str] = set()
    for row in rows:
        for regime in SYNTH_REGIMES:
            if row_matches_regime(row, regime):
                covered.add(regime)
    return covered


def holdout_covers_synth_regimes(rows: Iterable[Mapping[str, Any]]) -> bool:
    return covered_synth_regimes(rows) == set(SYNTH_REGIMES)


BUILD_FAILED_MARKERS = (
    "release build of gpu_train_orchestrator failed",
    "refusing stale binary",
    "could not compile `trolly-gym`",
)
STALE_BINARY_MARKER = "falling back to existing binary"
RUSTC_ERROR_RE = re.compile(r"error\[E\d+\]")


def run_level_flags(metrics_log: str) -> list[str]:
    """Host-run flags that apply even when progress.json is stale."""
    log = metrics_log or ""
    flags: list[str] = []
    if any(marker in log for marker in BUILD_FAILED_MARKERS) or RUSTC_ERROR_RE.search(log):
        flags.append("BUILD_FAILED")
    if STALE_BINARY_MARKER in log:
        flags.append("STALE_BINARY")
    return flags


def cosine_completeness(last_lr: Any) -> str:
    """COSINE_INCOMPLETE if last_lr > 5e-5 else COSINE_COMPLETE."""
    try:
        lr = float(last_lr)
    except (TypeError, ValueError):
        return "COSINE_INCOMPLETE"
    if lr > COSINE_LR_THRESHOLD:
        return "COSINE_INCOMPLETE"
    return "COSINE_COMPLETE"


def collect_holdout_rows(
    progress: Mapping[str, Any],
    arch: str,
    bench_rows: Sequence[Mapping[str, Any]],
    metrics_log: str = "",
) -> list[dict[str, Any]]:
    """Holdout rows: progress key, else `benchmark-holdout` tags, else published ids."""
    ho_map = progress.get("holdout_benchmark_results") or {}
    if isinstance(ho_map, dict):
        rows = _as_dict_rows(ho_map.get(arch))
        if rows:
            return rows

    tagged = [
        dict(row)
        for row in bench_rows
        if HOLDOUT_TAG in (row.get("tags") or [])
    ]
    if tagged:
        return tagged

    published_ids = parse_holdout_slice_ids_from_metrics(metrics_log, arch)
    if published_ids:
        want = set(published_ids)
        matched = [dict(row) for row in bench_rows if row.get("slice_id") in want]
        if matched:
            return matched
        # Slice ids were published even if they are absent from benchmark_results.
        return [{"slice_id": sid, "tags": [HOLDOUT_TAG]} for sid in published_ids]

    marker_rows = [
        dict(row)
        for row in bench_rows
        if any(m in str(row.get("slice_id", "")) for m in PUBLISHED_HOLDOUT_SLICE_MARKERS)
    ]
    return marker_rows


def collect_arch_flags(
    arch: str,
    valid: Sequence[Mapping[str, Any]],
    score: float,
    min_ex: float,
    max_ex: float,
    ckpts: Sequence[tuple[int, float, str]],
    holdout_rows: Sequence[Mapping[str, Any]],
    sim: Optional[Mapping[str, Any]] = None,
) -> list[str]:
    """Pathology + coverage flags for one architecture (order matches historic output)."""
    flags: list[str] = []
    if len(ckpts) >= 2:
        peak_upd, peak_sc, _ = max(ckpts, key=lambda x: x[1])
        after = [c for c in ckpts if c[0] > peak_upd]
        if after:
            last_upd, last_sc, last_lr = after[-1]
            worst_upd, worst_sc, _ = min(after, key=lambda x: x[1])
            if (peak_sc - last_sc) >= 150.0 or (
                (peak_sc - worst_sc) >= 250.0 and (peak_sc - last_sc) >= 100.0
            ):
                cosine = cosine_completeness(last_lr)
                flags.append(
                    f"POST_PEAK_COLLAPSE (peak={peak_sc:.1f} @ upd={peak_upd} -> "
                    f"worst={worst_sc:.1f} @ upd={worst_upd}, last={last_sc:.1f} @ upd={last_upd}, "
                    f"last_lr={last_lr}, {cosine})"
                )
    high_q = [float(r.get("mean_abs_inventory", 0.0)) > 0.85 for r in valid]
    if any(high_q) and max_ex > 200.0 and min_ex < -200.0:
        flags.append("ONE-SIDED_SIGN_LOCK (high |q| + opposite tails >+200 / <-200)")
    freeze_flag = freeze_tail_dominates_flag(valid, min_ex)
    if freeze_flag:
        flags.append(freeze_flag)
    mismatch_flag = regime_sign_mismatch_flag(valid)
    if mismatch_flag:
        flags.append(mismatch_flag)
    shock_rows = [
        r
        for r in valid
        if "black-swan" in (r.get("tags") or []) or "black-swan" in str(r.get("slice_id", ""))
    ]
    if shock_rows and all(
        float(r.get("mean_abs_inventory", 0.0)) < 0.15
        and float(r.get("excess_reward", 0.0)) < 0.0
        for r in shock_rows
    ):
        max_shock_q = max(float(r.get("mean_abs_inventory", 0.0)) for r in shock_rows)
        flags.append(
            f"SHOCK_PARALYSIS (all shock slices mean_|q|<={max_shock_q:.3f} & negative excess)"
        )
    for row in valid:
        tags = row.get("tags") or []
        if "normal" in tags:
            if float(row.get("excess_reward", 0.0)) < -5.0 or float(
                row.get("mean_abs_inventory", 0.0)
            ) > 0.25:
                flags.append(
                    f"CALM_MARKET_CHURN (normal excess={float(row['excess_reward']):+.1f}, "
                    f"mean_|q|={float(row.get('mean_abs_inventory', 0.0)):.3f})"
                )
    if not holdout_covers_synth_regimes(holdout_rows):
        flags.append("HOLDOUT_MISSING_SYNTH_SHOCKS")
    if score <= 0.0:
        flags.append(f"NEGATIVE_BENCH_SCORE ({score:.1f})")
    elif not flags and min_ex > -5.0:
        flags.append("ALL_WEATHER_PASS")
    if sim:
        inc = sim.get("incumbent_best") or {}
        inc_score = inc.get("bench_score")
        if inc_score is not None and score < float(inc_score):
            flags.append(
                f"BELOW_SIM_INCUMBENT ({score:.1f} < {float(inc_score):.1f} @ {inc.get('git_head', '?')})"
            )
    return flags


def format_run_summary(
    run: Mapping[str, Any],
    progress: Mapping[str, Any],
    metrics_log: str,
    expected_train_branch: str,
    sim: Optional[Mapping[str, Any]] = None,
) -> str:
    """Build the `host_branch=...` / `bench_summary` / `diagnostics[...]` block."""
    arch_ckpts = parse_arch_ckpts(metrics_log)
    extra = progress if isinstance(progress, Mapping) else {}
    r = run if isinstance(run, Mapping) else {}
    dev = r.get("device") or "?"
    branch = r.get("git_branch") or "?"
    exit_code = r.get("exit_code", "?")
    mode = r.get("mode", "?")
    dm = extra.get("data_mode", "?")
    ticks = extra.get("ticks_written", "?")
    micro = extra.get("microstructure_mean_action_vs_hold", "?")
    lines = [
        f"host_branch={branch} exit={exit_code} {mode} device={dev} "
        f"data_mode={dm} ticks={ticks} micro={micro}"
    ]
    if branch not in ("?", expected_train_branch):
        lines.append(
            f"warn: host_branch={branch} != {expected_train_branch} — cloud train.env on ship "
            "branch may not apply until pop-os checks out with upstream set"
        )
    if str(exit_code) == "1" and "plateau" in str(mode):
        lines.append(
            "note: exit=1 with plateau mode often means loss-plateau early stop "
            "(progress.json written) — verify metrics.log for ClickHouse/GPU errors"
        )
    host_flags = run_level_flags(metrics_log)
    if host_flags:
        lines.append("diagnostics[host]: " + "; ".join(host_flags))
        if "BUILD_FAILED" in host_flags or "STALE_BINARY" in host_flags:
            lines.append(
                "note: --features torch build failed or a stale binary ran; "
                "do not backfill a pending SIM attempt from this row"
            )
    bench = extra.get("benchmark_results") or {}
    if isinstance(bench, dict) and bench:
        for arch, rows in sorted(bench.items()):
            if not isinstance(rows, list) or not rows:
                continue
            valid = [row for row in rows if isinstance(row, dict) and "excess_reward" in row]
            if not valid:
                continue
            excess = [float(row["excess_reward"]) for row in valid]
            mean_ex = sum(excess) / len(excess)
            min_ex = min(excess)
            max_ex = max(excess)
            score = mean_ex + 0.5 * min(0.0, min_ex)
            ev_map = extra.get("evolve_bench_score") or {}
            ho_map = extra.get("holdout_bench_score") or {}
            split_note = ""
            if arch in ev_map or arch in ho_map:
                ev_s = f"{float(ev_map[arch]):.1f}" if arch in ev_map else "n/a"
                ho_s = f"{float(ho_map[arch]):.1f}" if arch in ho_map else "n/a"
                split_note = f" evolve_bench_score={ev_s} holdout_bench_score={ho_s}"
            lines.append(
                f"bench_summary[{arch}]: score={score:.1f}{split_note} mean_excess={mean_ex:.1f} "
                f"min_excess={min_ex:.1f} (primary KPI; note hold=0.000 is q=0 Hold, not reward_stub)"
            )
            for row in valid:
                sid = row.get("slice_id", "?")
                ex = float(row.get("excess_reward", 0.0))
                mq = float(row.get("mean_abs_inventory", 0.0))
                sq = row.get("mean_inventory")
                sq_s = f" mean_q={float(sq):+.3f}" if sq is not None else ""
                tr = row.get("trades", "?")
                dd = float(row.get("max_drawdown", 0.0))
                lines.append(
                    f"  slice[{arch}] {sid}: excess={ex:+.1f} mean_|q|={mq:.3f}{sq_s} trades={tr} max_dd={dd:.1f}"
                )
            holdout_rows = collect_holdout_rows(extra, arch, valid, metrics_log)
            flags = collect_arch_flags(
                arch,
                valid,
                score,
                min_ex,
                max_ex,
                arch_ckpts.get(arch) or [],
                holdout_rows,
                sim,
            )
            if sim:
                pending = [
                    f"{p['id']}/{a['attempt_id']}"
                    for p in (sim.get("problems") or [])
                    for a in (p.get("attempts") or [])
                    if a.get("verdict") == "pending"
                ]
                if pending:
                    lines.append(
                        f"sim_pending: {', '.join(pending)} (see docs/training-sim.json)"
                    )
            if flags:
                lines.append(f"diagnostics[{arch}]: " + "; ".join(flags))
    return "\n".join(lines)
