#!/usr/bin/env python3
"""Offline proof for WP-251/WP-260 trainer-metrics diagnostics. No extra deps, no git fetch."""

from __future__ import annotations

import json
import os
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

from read_train_metrics_diagnostics import (
    collect_arch_flags,
    collect_holdout_rows,
    cosine_completeness,
    format_run_summary,
    holdout_covers_synth_regimes,
    parse_arch_ckpts,
    run_level_flags,
)

TESTDATA = os.path.join(HERE, "testdata")


def _load_fixture(name: str) -> dict:
    with open(os.path.join(TESTDATA, name), encoding="utf-8") as fh:
        return json.load(fh)


def _diag_line(fixture: dict) -> str:
    text = format_run_summary(
        fixture.get("run") or {},
        fixture["progress"],
        fixture.get("metrics_log") or "",
        "integrate/orchestrator-branches",
        fixture.get("sim") or {},
    )
    for line in text.splitlines():
        if line.startswith("diagnostics["):
            return line
    raise AssertionError(f"no diagnostics[...] line in:\n{text}")


class FixtureALiveOnly(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.fix = _load_fixture("wp251_fixture_a_live_only.json")
        cls.diag = _diag_line(cls.fix)

    def test_missing_synth_holdouts_and_cosine_incomplete(self) -> None:
        self.assertIn("HOLDOUT_MISSING_SYNTH_SHOCKS", self.diag)
        self.assertIn("COSINE_INCOMPLETE", self.diag)

    def test_collapse_keeps_peak_worst_last_lr(self) -> None:
        self.assertIn("POST_PEAK_COLLAPSE", self.diag)
        self.assertIn("peak=15.0 @ upd=7664", self.diag)
        self.assertIn("worst=-706.2 @ upd=8465", self.diag)
        self.assertIn("last=-706.2 @ upd=8465", self.diag)
        self.assertIn("last_lr=2.49e-4", self.diag)

    def test_existing_score_flags_still_fire(self) -> None:
        self.assertIn("NEGATIVE_BENCH_SCORE", self.diag)
        self.assertIn("BELOW_SIM_INCUMBENT", self.diag)
        self.assertNotIn("ALL_WEATHER_PASS", self.diag)


class FixtureBSynthCosineComplete(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.fix = _load_fixture("wp251_fixture_b_synth_cosine_complete.json")
        cls.diag = _diag_line(cls.fix)

    def test_no_missing_holdout_and_cosine_complete(self) -> None:
        self.assertNotIn("HOLDOUT_MISSING_SYNTH_SHOCKS", self.diag)
        collapse = [part for part in self.diag.split("; ") if "POST_PEAK_COLLAPSE" in part]
        self.assertEqual(len(collapse), 1, self.diag)
        self.assertIn("COSINE_COMPLETE", collapse[0])
        self.assertIn("last_lr=3.75e-5", collapse[0])
        self.assertNotIn("COSINE_INCOMPLETE", collapse[0])


class HoldoutFallbackAndHelpers(unittest.TestCase):
    def test_infer_from_benchmark_holdout_tags(self) -> None:
        progress = {}
        rows = [
            {
                "slice_id": "live-ethbtc",
                "tags": ["benchmark", "benchmark-holdout", "live"],
                "excess_reward": -1.0,
            },
            {
                "slice_id": "bench-black-swan-flash-crash-SYNTHUSDT",
                "tags": ["benchmark", "benchmark-evolve", "flash-crash"],
                "excess_reward": 10.0,
            },
        ]
        holdout = collect_holdout_rows(progress, "gaussian_liquid", rows, "")
        self.assertEqual([r["slice_id"] for r in holdout], ["live-ethbtc"])
        self.assertFalse(holdout_covers_synth_regimes(holdout))

    def test_infer_from_published_metrics_log_slice_ids(self) -> None:
        progress = {}
        rows = [
            {"slice_id": "auto-bs-PEPEUSDT-1", "tags": ["benchmark", "live"], "excess_reward": -1.0},
            {
                "slice_id": "recent:ETHBTC:feed-1",
                "tags": ["benchmark", "live"],
                "excess_reward": -0.3,
            },
            {
                "slice_id": "bench-normal-baseline-SYNTHUSDT",
                "tags": ["benchmark", "normal"],
                "excess_reward": -3.0,
            },
        ]
        log = (
            "  benchmark arch=gaussian_liquid partition=holdout slice=auto-bs-PEPEUSDT-1 tags=[live]\n"
            "  benchmark arch=gaussian_liquid partition=holdout slice=recent:ETHBTC:feed-1 tags=[live]\n"
        )
        holdout = collect_holdout_rows(progress, "gaussian_liquid", rows, log)
        self.assertEqual(
            [r["slice_id"] for r in holdout],
            ["auto-bs-PEPEUSDT-1", "recent:ETHBTC:feed-1"],
        )
        self.assertFalse(holdout_covers_synth_regimes(holdout))

    def test_published_holdout_id_markers_cover_four_regimes(self) -> None:
        progress = {}
        rows = [
            {"slice_id": "bench-normal-baseline-holdout-SYNTHUSDT", "tags": ["benchmark"]},
            {"slice_id": "bench-black-swan-flash-crash-holdout-SYNTHUSDT", "tags": ["benchmark"]},
            {
                "slice_id": "bench-black-swan-liquidity-freeze-holdout-SYNTHUSDT",
                "tags": ["benchmark"],
            },
            {
                "slice_id": "bench-black-swan-melt-up-squeeze-holdout-SYNTHUSDT",
                "tags": ["benchmark"],
            },
        ]
        holdout = collect_holdout_rows(progress, "gaussian_liquid", rows, "")
        self.assertTrue(holdout_covers_synth_regimes(holdout))

    def test_cosine_threshold(self) -> None:
        self.assertEqual(cosine_completeness("2.49e-4"), "COSINE_INCOMPLETE")
        self.assertEqual(cosine_completeness("3.75e-5"), "COSINE_COMPLETE")
        self.assertEqual(cosine_completeness(5e-5), "COSINE_COMPLETE")
        self.assertEqual(cosine_completeness("5.01e-5"), "COSINE_INCOMPLETE")

    def test_one_sided_sign_lock_still_fires(self) -> None:
        valid = [
            {
                "slice_id": "melt",
                "tags": ["melt-up-squeeze"],
                "excess_reward": 400.0,
                "mean_abs_inventory": 0.95,
            },
            {
                "slice_id": "crash",
                "tags": ["flash-crash"],
                "excess_reward": -250.0,
                "mean_abs_inventory": 0.90,
            },
        ]
        flags = collect_arch_flags(
            "gaussian_liquid",
            valid,
            score=-50.0,
            min_ex=-250.0,
            max_ex=400.0,
            ckpts=[],
            holdout_rows=valid,
            sim=None,
        )
        self.assertTrue(any(f.startswith("ONE-SIDED_SIGN_LOCK") for f in flags), flags)

    def test_shock_paralysis_and_calm_churn_still_fire(self) -> None:
        valid = [
            {
                "slice_id": "bench-black-swan-flash-crash-SYNTHUSDT",
                "tags": ["black-swan", "flash-crash"],
                "excess_reward": -10.0,
                "mean_abs_inventory": 0.05,
            },
            {
                "slice_id": "bench-normal-baseline-SYNTHUSDT",
                "tags": ["normal"],
                "excess_reward": -8.0,
                "mean_abs_inventory": 0.40,
            },
        ]
        flags = collect_arch_flags(
            "gaussian_liquid",
            valid,
            score=-20.0,
            min_ex=-10.0,
            max_ex=-8.0,
            ckpts=[],
            holdout_rows=valid,
            sim=None,
        )
        joined = "; ".join(flags)
        self.assertIn("SHOCK_PARALYSIS", joined)
        self.assertIn("CALM_MARKET_CHURN", joined)
        self.assertIn("HOLDOUT_MISSING_SYNTH_SHOCKS", joined)
        self.assertIn("NEGATIVE_BENCH_SCORE", joined)

    def test_build_failed_and_stale_binary_flags(self) -> None:
        stale_log = (
            "error[E0308]: mismatched types\n"
            "   --> crates/trolly-gym/src/train/gaussian.rs:782:40\n"
            "error: could not compile `trolly-gym` (lib) due to 1 previous error\n"
            "warn: release build of gpu_train_orchestrator failed; falling back to existing binary\n"
        )
        self.assertEqual(run_level_flags(stale_log), ["BUILD_FAILED", "STALE_BINARY"])
        fail_fast_log = (
            "error[E0308]: mismatched types\n"
            "error: release build of gpu_train_orchestrator failed; refusing stale binary\n"
        )
        self.assertEqual(run_level_flags(fail_fast_log), ["BUILD_FAILED"])
        text = format_run_summary(
            {"exit_code": 0, "mode": "--once", "git_branch": "integrate/orchestrator-branches"},
            {},
            stale_log,
            "integrate/orchestrator-branches",
            {},
        )
        self.assertIn("diagnostics[host]: BUILD_FAILED; STALE_BINARY", text)
        self.assertIn("do not backfill a pending SIM attempt", text)

    def test_parse_ckpts_does_not_need_git(self) -> None:
        log = (
            "=== microstructure gaussian_liquid ===\n"
            "  checkpoint updates=1 lr=1e-4 bench_score=1.0 elapsed=1s\n"
            "  checkpoint updates=2 lr=1e-4 bench_score=2.0 elapsed=2s\n"
        )
        ckpts = parse_arch_ckpts(log)
        self.assertEqual(ckpts["gaussian_liquid"][0], (1, 1.0, "1e-4"))

    def test_missing_mean_inventory_skips_regime_sign_mismatch(self) -> None:
        valid = [
            {
                "slice_id": "bench-black-swan-melt-up-squeeze-SYNTHUSDT",
                "tags": ["melt-up-squeeze"],
                "excess_reward": 522.6,
                "mean_abs_inventory": 0.587,
            },
            {
                "slice_id": "bench-black-swan-liquidity-freeze-SYNTHUSDT",
                "tags": ["liquidity-freeze"],
                "excess_reward": -471.8,
                "mean_abs_inventory": 0.588,
            },
        ]
        flags = collect_arch_flags(
            "gaussian_liquid",
            valid,
            score=-300.0,
            min_ex=-471.8,
            max_ex=522.6,
            ckpts=[],
            holdout_rows=valid,
            sim=None,
        )
        joined = "; ".join(flags)
        self.assertIn("FREEZE_TAIL_DOMINATES", joined)
        self.assertNotIn("REGIME_SIGN_MISMATCH", joined)


class FixtureP1A4SameSignFreeze(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.fix = _load_fixture("wp260_fixture_p1a4_same_sign_freeze.json")
        cls.diag = _diag_line(cls.fix)

    def test_freeze_tail_and_regime_sign_mismatch_fire(self) -> None:
        self.assertIn("FREEZE_TAIL_DOMINATES", self.diag)
        self.assertIn("liquidity-freeze excess=-471.8 is min_excess", self.diag)
        self.assertIn("REGIME_SIGN_MISMATCH", self.diag)
        self.assertIn("mean_q=+0.587", self.diag)
        self.assertIn("mean_q=+0.588", self.diag)
        self.assertIn("excess=+522.6", self.diag)
        self.assertIn("excess=-471.8", self.diag)


class FixtureP1A4OppositeSignFreeze(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.fix = _load_fixture("wp260_fixture_p1a4_opposite_sign_freeze.json")
        cls.diag = _diag_line(cls.fix)

    def test_freeze_tail_without_regime_sign_mismatch(self) -> None:
        self.assertIn("FREEZE_TAIL_DOMINATES", self.diag)
        self.assertIn("liquidity-freeze excess=-471.8 is min_excess", self.diag)
        self.assertNotIn("REGIME_SIGN_MISMATCH", self.diag)


if __name__ == "__main__":
    unittest.main()
