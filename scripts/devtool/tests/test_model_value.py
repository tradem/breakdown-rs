# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit tests for ``devtool model-value``.

Builds a synthetic pi model catalog under an isolated ``HOME`` so the ranking
(cost model, tier cliffs, free detection, classifier exclusion, staleness) is
exercised without touching the real catalog or the network.
"""

from __future__ import annotations

import datetime
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo  # noqa: E402


def model(
    model_id: str,
    price_in: float,
    price_out: float,
    cache_read: float = 0.0,
    context: int = 1_000_000,
    max_tokens: int = 128_000,
    kind: str = "chat",
    modalities: tuple[str, ...] = ("text", "image"),
    tiers: list[dict[str, object]] | None = None,
    name: str | None = None,
) -> dict[str, object]:
    cost: dict[str, object] = {
        "input": price_in,
        "output": price_out,
        "cacheRead": cache_read,
        "cacheWrite": 0,
    }
    if tiers:
        cost["tiers"] = tiers
    return {
        "id": model_id,
        "name": name or model_id,
        "type": kind,
        "input": list(modalities),
        "cost": cost,
        "contextWindow": context,
        "maxTokens": max_tokens,
    }


def provider(models: list[dict[str, object]], days_old: float = 0.0) -> dict[str, object]:
    checked = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(days=days_old)
    return {"models": models, "checkedAt": int(checked.timestamp() * 1000)}


class ModelValueTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-model-value-")
        self.addCleanup(self.repo.close)
        self.store = self.repo.root / "home" / ".pi" / "agent" / "models-store.json"
        self.store.parent.mkdir(parents=True, exist_ok=True)

    # -- helpers -----------------------------------------------------------
    def _write_store(self, payload: dict[str, object]) -> None:
        self.store.write_text(json.dumps(payload, indent=1), encoding="utf-8")

    def _run(self, *args: str, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["model-value", *args], extra_env=extra, cwd=self.repo.root
        )

    # -- ranking -----------------------------------------------------------
    def test_ranks_paid_models_cheapest_first(self) -> None:
        self._write_store(
            {
                "opencode-go": provider(
                    [
                        model("expensive", 2.0, 10.0, 0.2),
                        model("cheap", 0.1, 0.5, 0.01),
                        model("mid", 0.5, 2.0, 0.05),
                    ]
                )
            }
        )
        result = self._run("--provider", "opencode-go")
        self.assertEqual(result.returncode, 0, result.stderr)
        order = [
            line.split()[-1]
            for line in result.stdout.splitlines()
            if line.strip().startswith("$")
        ]
        self.assertEqual(order, ["cheap", "mid", "expensive"])

    def test_reference_session_cost_matches_price_model(self) -> None:
        self._write_store(
            {"opencode-go": provider([model("solo", 0.5, 2.0, 0.1)])}
        )
        # 200k prompt at 50% cache-read, 200k*0.5*0.5 + 200k*0.5*0.1
        # + 20k*2.0, all per 1M tokens => 0.05 + 0.01 + 0.04 = 0.10
        result = self._run("--provider", "opencode-go")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("$0.100", result.stdout)

    def test_all_cache_read_session_is_cheaper_than_uncached(self) -> None:
        self._write_store(
            {"opencode-go": provider([model("solo", 1.0, 1.0, 0.1)])}
        )
        cached = self._run("--provider", "opencode-go", "--cached-fraction", "1")
        uncached = self._run("--provider", "opencode-go", "--cached-fraction", "0")
        self.assertEqual(cached.returncode, 0, cached.stderr)
        self.assertEqual(uncached.returncode, 0, uncached.stderr)
        self.assertIn("$0.040", cached.stdout)
        self.assertIn("$0.220", uncached.stdout)

    def test_tier_price_applies_above_threshold(self) -> None:
        tiers = [
            {
                "inputTokensAbove": 100_000,
                "input": 4.0,
                "output": 8.0,
                "cacheRead": 1.0,
                "cacheWrite": 0,
            }
        ]
        self._write_store(
            {"opencode-go": provider([model("tiered", 1.0, 2.0, 0.5, tiers=tiers)])}
        )
        small = self._run("--provider", "opencode-go", "--session", "50000:10000")
        large = self._run("--provider", "opencode-go", "--session", "200000:10000")
        self.assertEqual(small.returncode, 0, small.stderr)
        self.assertEqual(large.returncode, 0, large.stderr)
        self.assertNotIn("[tier]", small.stdout)
        self.assertIn("[tier]", large.stdout)
        # 100k fresh*4.0/1e6 + 100k cached*1.0/1e6 + 10k*8.0/1e6 = 0.4+0.1+0.08
        self.assertIn("$0.580", large.stdout)

    # -- free models / classifiers -----------------------------------------
    def test_free_models_are_listed_separately(self) -> None:
        self._write_store(
            {
                "opencode-go": provider(
                    [
                        model("paid", 0.1, 0.5, 0.01),
                        model("beam-contributor", 0.0, 0.0, 0.0, modalities=("text",)),
                    ]
                )
            }
        )
        result = self._run("--provider", "opencode-go")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("free ($0 input and output)", result.stdout)
        self.assertIn("beam-contributor", result.stdout)
        ranked = [
            line.split()[-1]
            for line in result.stdout.splitlines()
            if line.strip().startswith("$")
        ]
        self.assertEqual(ranked, ["paid"])

    def test_classifiers_are_excluded_by_default(self) -> None:
        self._write_store(
            {
                "opencode-go": provider(
                    [
                        model("chat-model", 0.5, 2.0),
                        model("route-1", 0.01, 0.0, kind="classifier"),
                    ]
                )
            }
        )
        default = self._run("--provider", "opencode-go")
        self.assertEqual(default.returncode, 0, default.stderr)
        self.assertNotIn("route-1", default.stdout.split("excluded classifiers")[0])
        self.assertIn("excluded classifiers (not chat): route-1", default.stdout)
        included = self._run("--provider", "opencode-go", "--include-classifiers")
        self.assertEqual(included.returncode, 0, included.stderr)
        self.assertIn("route-1", included.stdout.split("excluded classifiers")[0])

    def test_include_classifiers_does_not_still_call_them_excluded(self) -> None:
        self._write_store(
            {
                "opencode-go": provider(
                    [
                        model("chat-model", 0.5, 2.0),
                        model("route-1", 0.01, 0.0, kind="classifier"),
                    ]
                )
            }
        )
        result = self._run("--provider", "opencode-go", "--include-classifiers")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("excluded classifiers", result.stdout)
        self.assertIn("[classifier]", result.stdout)

    # -- price validation --------------------------------------------------
    def test_missing_or_non_numeric_prices_exit_2_without_ranking(self) -> None:
        cases = {
            "no cost object": {"id": "bare", "type": "chat"},
            "null input": {
                "id": "null-in",
                "type": "chat",
                "cost": {"input": None, "output": 0.5},
            },
            "string output": {
                "id": "str-out",
                "type": "chat",
                "cost": {"input": 0.1, "output": "cheap"},
            },
            "missing output": {
                "id": "no-out",
                "type": "chat",
                "cost": {"input": 0.1},
            },
            "null cacheRead": {
                "id": "null-cache",
                "type": "chat",
                "cost": {"input": 0.1, "output": 0.5, "cacheRead": None},
            },
            "null tier price": {
                "id": "null-tier",
                "type": "chat",
                "cost": {
                    "input": 0.1,
                    "output": 0.5,
                    "tiers": [{"inputTokensAbove": 0, "input": None}],
                },
            },
        }
        for label, broken in cases.items():
            with self.subTest(label=label):
                self._write_store(
                    {"opencode-go": provider([model("ok", 0.1, 0.5), broken])}
                )
                result = self._run("--provider", "opencode-go")
                self.assertEqual(result.returncode, 2, result.stdout)
                self.assertIn("invalid catalog", result.stderr)
                self.assertIn(broken["id"], result.stderr)
                # Nothing may be ranked before the diagnostic: a half-printed
                # table would read as a complete answer.
                self.assertEqual(result.stdout, "")

    def test_invalid_tier_price_exits_2_at_every_session_size(self) -> None:
        tiers = [{"inputTokensAbove": 100_000, "input": "nope", "output": 8.0}]
        self._write_store(
            {"opencode-go": provider([model("tiered", 1.0, 2.0, tiers=tiers)])}
        )
        # The prompt never reaches the tier, but the catalog data is invalid
        # regardless — validation is eager, not session-size dependent.
        for session in ("50000:10000", "200000:10000"):
            with self.subTest(session=session):
                result = self._run("--provider", "opencode-go", "--session", session)
                self.assertEqual(result.returncode, 2, result.stdout)
                self.assertIn("invalid catalog", result.stderr)
                self.assertEqual(result.stdout, "")

    def test_absent_cache_read_price_still_falls_back_to_zero(self) -> None:
        entry = {
            "id": "no-cache-field",
            "type": "chat",
            "input": ["text"],
            "cost": {"input": 0.5, "output": 2.0},
            "contextWindow": 100_000,
            "maxTokens": 8_000,
        }
        self._write_store({"opencode-go": provider([entry])})
        result = self._run("--provider", "opencode-go")
        self.assertEqual(result.returncode, 0, result.stderr)
        # 100k fresh * 0.5 + 100k cached * 0 + 20k * 2.0, per 1M
        self.assertIn("$0.090", result.stdout)

    def test_explicit_zero_prices_stay_valid_free_entries(self) -> None:
        self._write_store(
            {
                "opencode-go": provider(
                    [model("paid", 0.1, 0.5), model("freebie", 0.0, 0.0, 0.0)]
                )
            }
        )
        result = self._run("--provider", "opencode-go")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("freebie", result.stdout.split("free ($0 input and output)")[1])

    # -- catalog / argument failures ---------------------------------------
    def test_missing_catalog_exits_2(self) -> None:
        result = self._run("--provider", "opencode-go")
        self.assertEqual(result.returncode, 2)
        self.assertIn("cannot read catalog", result.stderr)

    def test_unknown_provider_exits_2(self) -> None:
        self._write_store({"opencode-go": provider([model("a", 0.1, 0.5)])})
        result = self._run("--provider", "nope")
        self.assertEqual(result.returncode, 2)
        self.assertIn("provider(s) not in catalog: nope", result.stderr)

    def test_unknown_argument_exits_64(self) -> None:
        self._write_store({"opencode-go": provider([model("a", 0.1, 0.5)])})
        result = self._run("--nope")
        self.assertEqual(result.returncode, 64)
        self.assertIn("unknown argument: --nope", result.stderr)

    def test_bad_session_value_exits_64_and_never_reads_the_catalog(self) -> None:
        # No catalog written at all: a usage error must not be reported as the
        # catalog error (2), and --json after the bad value must not be reached.
        for bad in ("garbage", "-1:5", "200000", "a:b"):
            with self.subTest(bad=bad):
                result = self._run(
                    "--provider", "opencode-go", "--session", bad, "--json"
                )
                self.assertEqual(result.returncode, 64, result.stdout)
                self.assertEqual(result.stdout, "")
                self.assertIn("--session", result.stderr)

    def test_help_exits_0_without_reading_catalog(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool model-value", result.stdout)

    # -- freshness / json / store override ---------------------------------
    def test_stale_snapshot_warns_on_stderr(self) -> None:
        self._write_store({"opencode-go": provider([model("a", 0.1, 0.5)], days_old=40)})
        result = self._run("--provider", "opencode-go")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("pi update --models", result.stderr)
        relaxed = self._run("--provider", "opencode-go", "--max-age-days", "90")
        self.assertEqual(relaxed.returncode, 0, relaxed.stderr)
        self.assertNotIn("pi update --models", relaxed.stderr)

    def test_json_output_is_the_only_stdout(self) -> None:
        self._write_store({"opencode-go": provider([model("a", 0.1, 0.5, 0.01)])})
        result = self._run("--provider", "opencode-go", "--json")
        self.assertEqual(result.returncode, 0, result.stderr)
        payload = json.loads(result.stdout)
        self.assertEqual(len(payload["rows"]), 1)
        row = payload["rows"][0]
        self.assertEqual(row["model"], "a")
        self.assertEqual(row["provider"], "opencode-go")
        self.assertFalse(row["free"])
        self.assertAlmostEqual(row["session_cost_usd"], 0.021, places=6)
        self.assertRegex(payload["snapshots"]["opencode-go"], r"^\d{4}-\d\d-\d\dT")

    def test_stale_snapshot_warns_in_json_mode_without_breaking_the_json(self) -> None:
        self._write_store({"opencode-go": provider([model("a", 0.1, 0.5)], days_old=40)})
        result = self._run("--provider", "opencode-go", "--json")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("pi update --models", result.stderr)
        payload = json.loads(result.stdout)
        self.assertEqual(payload["max_age_days"], 10.0)
        self.assertIn("opencode-go", payload["snapshots"])

    def test_store_override_and_top_limit(self) -> None:
        other = self.repo.root / "other-store.json"
        other.write_text(
            json.dumps(
                {"opencode-go": provider([model(f"m{i}", 0.1 * i, 0.5) for i in range(1, 5)])}
            ),
            encoding="utf-8",
        )
        result = self._run("--provider", "opencode-go", "--top", "2", "--store", str(other))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("and 2 more", result.stdout)
        self.assertNotIn("m4", result.stdout)

    def test_all_providers_flag_ranks_every_block(self) -> None:
        self._write_store(
            {
                "opencode-go": provider([model("a", 0.1, 0.5)]),
                "neuralwatt": provider([model("b", 0.05, 0.3)]),
            }
        )
        result = self._run("--all-providers")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("=== opencode-go", result.stdout)
        self.assertIn("=== neuralwatt", result.stdout)


if __name__ == "__main__":
    unittest.main()
