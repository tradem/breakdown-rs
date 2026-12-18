# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""AI-import workflow steps moved behind Task targets (issue #1116)."""

from __future__ import annotations

import os
import sys
from pathlib import Path

from .ci_common import append_summary, run_cmd, run_tee


def _env(name: str, default: str = "") -> str:
    return os.environ.get(name, default)


def _val(name: str, default: str) -> str:
    value = os.environ.get(name, "")
    return value if value else default


def pull_images(repo_root: Path) -> int:
    """Pull whitespace-separated DOCKER_PULL_IMAGES with three attempts."""
    raw = _env("DOCKER_PULL_IMAGES")
    images = raw.split()
    for image in images:
        max_attempts = 3
        attempt = 1
        pulled = False
        while attempt <= max_attempts:
            print(f"Pulling {image} (attempt {attempt}/{max_attempts})...")
            code = run_cmd(["docker", "pull", image], cwd=repo_root).returncode
            if code == 0:
                print(f"Successfully pulled {image}")
                pulled = True
                break
            print("Pull failed, retrying in 5s...")
            run_cmd(["sleep", "5"], cwd=repo_root)
            attempt += 1
        if not pulled:
            print(
                f"ERROR: Failed to pull {image} after 3 attempts",
                file=sys.stderr,
            )
            return 1
    return 0


def ai_corpus_round_trip(repo_root: Path) -> int:
    backend = repo_root / "backend"
    if not _env("GDRIVE_CLIENT_ID"):
        print(
            "skipped: GDRIVE_CLIENT_ID is not configured "
            "(the corpus is confidential IP)"
        )
        return 0
    if not _env("AI_LLM_API_KEY"):
        print(
            "skipped: AI_LLM_API_KEY is not configured "
            "(the round trip needs the real provider)"
        )
        return 0
    print(
        "corpus round trip: "
        f"provider={_val('AI_LLM_PROVIDER', '<unset>')} "
        f"model={_val('AI_LLM_MODEL', '<unset>')} "
        f"decision={_val('AI_LLM_DECISION_MODEL', '<unset>')} "
        f"limit={_val('AI_EVAL_CORPUS_LIMIT', '<whole manifest>')}"
    )
    rc = run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_gdrive_corpus_materialize", "--", "--nocapture",
        ],
        cwd=backend,
    ).returncode
    if rc != 0:
        return rc
    temp_root = Path(_env("RUNNER_TEMP", "/tmp"))
    corpus_log = temp_root / "corpus-live.log"
    status = run_tee(
        [
            "cargo", "test", "-p", "api", "--test", "ai_import_corpus_live",
        ],
        corpus_log,
        backend,
        os.environ,
    )
    lines: list[str] = []
    if corpus_log.exists():
        lines = [
            line for line in corpus_log.read_text(encoding="utf-8", errors="replace").splitlines()
            if "end-parameter row" in line
        ]
    provider = _val("AI_LLM_PROVIDER", "<unset>")
    model = _val("AI_LLM_MODEL", "<unset>")
    decision = _val("AI_LLM_DECISION_MODEL", "<unset>")
    summary = [
        "## Golden Corpus gate — read-model row",
        "",
        f"Extraction pair {provider}/{model}, decision model {decision}, run {_env('GITHUB_RUN_ID')}.",
        "Band and column meanings: backend/docs/ai/model-parity-band.md",
        "",
    ]
    if lines:
        summary.extend(lines)
    else:
        summary.append("no end-parameter row was printed")
    append_summary("\n".join(summary) + "\n")
    return status


def ai_model_probe_chunk(repo_root: Path) -> int:
    if not _env("AI_LLM_PROBE_API_KEY"):
        print("AI_LLM_PROBE_API_KEY not configured — the probe SKIPPED (asserted nothing).")
        return 0
    if not _env("GDRIVE_CLIENT_ID"):
        print(
            "GDRIVE_CLIENT_ID not configured — the chunk probe SKIPPED "
            "(the corpus is confidential IP)."
        )
        return 0
    print(
        "chunk probe: "
        f"models={_env('AI_LLM_PROBE_MODELS')} "
        f"effort={_env('AI_LLM_PROBE_EFFORTS')} "
        f"document={_env('AI_LLM_PROBE_DOCUMENT')}"
    )
    return run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_llm_smoke_test",
            "reasoning_effort_trades_output_tokens_for_wall_clock",
            "--", "--nocapture", "--test-threads=1",
        ],
        cwd=repo_root / "backend",
    ).returncode


def _rows_for_model(matrix_file: Path, model: str) -> int:
    if not matrix_file.is_file():
        return 0
    count = 0
    for index, line in enumerate(matrix_file.read_text(encoding="utf-8").splitlines()):
        if index == 0:
            continue
        fields = line.split("\t")
        if len(fields) >= 4 and fields[3] == model:
            count += 1
    return count


def ai_model_probe_matrix(repo_root: Path) -> int:
    if not _env("AI_LLM_PROBE_API_KEY"):
        print("AI_LLM_PROBE_API_KEY not configured — the matrix SKIPPED (asserted nothing).")
        return 0
    if not _env("GDRIVE_CLIENT_ID"):
        print(
            "GDRIVE_CLIENT_ID not configured — the matrix SKIPPED "
            "(the corpus is confidential IP)."
        )
        return 0
    child_env = dict(os.environ)
    if _env("MATRIX_ENFORCE_BAND") == "true":
        child_env["AI_LLM_PROBE_ENFORCE_BAND"] = "1"
        print("band gaps are FATAL for this run")
    else:
        print("band gaps are REPORTED for this run (enforce_band=false)")
    matrix_file = Path(_env("MATRIX_FILE", "ai_model_parity.tsv"))
    matrix_log = Path(_env("MATRIX_LOG", "matrix_probe.log"))
    models = [part for part in _env("MATRIX_MODELS").replace(",", " ").split() if part]
    failures = 0
    for model in models:
        print(
            f"=== document pass: model={model} effort={_env('MATRIX_EFFORT')} "
            f"chunks={_env('MATRIX_CHUNKS')} ==="
        )
        model_env = dict(child_env)
        model_env["AI_LLM_PROBE_MODELS"] = model
        model_env["AI_LLM_PROBE_DOC_MODEL"] = model
        rc = run_tee(
            [
                "cargo", "test", "-p", "integration-tests",
                "--test", "ai_llm_smoke_test",
                "reasoning_effort_document_quality_and_cost",
                "--", "--nocapture", "--test-threads=1",
            ],
            matrix_log,
            repo_root / "backend",
            model_env,
            append=True,
        )
        if rc != 0:
            print(
                f"model {model} FAILED — the probe reported a failure; "
                "matrix rows for it:"
            )
            print(
                f"  {_rows_for_model(matrix_file, model)} written "
                "(a band gap or a failed chunk still"
            )
            print("  writes its row; a failure before the write leaves none)")
            failures += 1
    if matrix_file.is_file():
        lines = matrix_file.read_text(encoding="utf-8").splitlines()
        print(f"matrix rows written: {max(0, len(lines) - 1)}")
    else:
        print("no matrix file was written")
    return failures


def ai_model_matrix_summary(repo_root: Path) -> int:
    matrix_file = Path(_env("MATRIX_FILE", "ai_model_parity.tsv"))
    matrix_log = Path(_env("MATRIX_LOG", "matrix_probe.log"))
    summary = [
        "## Cross-model extraction matrix",
        "",
        f"Document {_env('MATRIX_DOCUMENT')}, effort {_env('MATRIX_EFFORT')}, "
        f"chunks {_env('MATRIX_CHUNKS')},",
        f"prices {_val('MATRIX_PRICE_IN', '?')} in / "
        f"{_val('MATRIX_PRICE_OUT', '?')} out USD per Mtok.",
        "The band these rows are held to: backend/docs/ai/model-parity-band.md",
        "",
    ]
    append_summary("\n".join(summary) + "\n")
    if not matrix_file.is_file():
        append_summary(
            "_No matrix row was written — the probe skipped or every model failed; "
            "read the step log._\n"
        )
        return 0
    rows = matrix_file.read_text(encoding="utf-8").splitlines()
    table: list[str] = []
    if rows:
        header = rows[0].split("\t")
        table.append("|" + "".join(f" {cell} |" for cell in header))
        table.append("|" + "".join(" --- |" for _ in header))
        for row in rows[1:]:
            cells = row.split("\t")
            table.append("|" + "".join(f" {cell} |" for cell in cells))
    append_summary("\n".join(table) + "\n")
    verdicts: list[str] = []
    if matrix_log.is_file():
        for line in matrix_log.read_text(encoding="utf-8", errors="replace").splitlines():
            if "band verdict" in line:
                verdicts.append("- " + line.split("band verdict", 1)[1].lstrip())
    verdict_lines = [
        "",
        "### Band verdict",
        "",
    ]
    if verdicts:
        verdict_lines.extend(verdicts)
    else:
        verdict_lines.append("_No verdict line was printed — read the step log._")
    verdict_lines.extend(
        [
            "",
            "A gap means the row is outside the band, not that the run is red:",
            "report-only is the default and enforce_band=true makes it fatal.",
            "The bounds and their derivation: backend/docs/ai/model-parity-band.md",
            "",
            f"rows written: {max(0, len(rows) - 1)}",
            f"run {_env('GITHUB_RUN_ID')}, attempt {_env('GITHUB_RUN_ATTEMPT')}",
        ]
    )
    append_summary("\n".join(verdict_lines) + "\n")
    return 0


def ai_gdrive_fixture_smoke(repo_root: Path) -> int:
    print(
        "GDRIVE lengths: "
        f"client_id={len(_env('GDRIVE_CLIENT_ID'))} "
        f"secret={len(_env('GDRIVE_CLIENT_SECRET'))} "
        f"refresh={len(_env('GDRIVE_REFRESH_TOKEN'))} "
        f"root={len(_env('GDRIVE_ROOT'))}"
    )
    return run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_gdrive_fixture_test", "--", "--nocapture",
        ],
        cwd=repo_root / "backend",
    ).returncode


def ai_live_llm_smoke(repo_root: Path) -> int:
    backend = repo_root / "backend"
    if not _env("AI_LLM_API_KEY"):
        print("AI_LLM_API_KEY not configured — live LLM smoke will skip (asserts nothing).")
    else:
        print(
            f"AI_LLM_PROVIDER={_val('AI_LLM_PROVIDER', 'eurouter')} "
            f"AI_LLM_MODEL={_val('AI_LLM_MODEL', 'mistral-large-4')}"
        )
        if not _env("GDRIVE_CLIENT_ID"):
            print(
                "GDRIVE_CLIENT_ID not configured — the real-document half "
                "will skip (asserts nothing)."
            )
        else:
            print("Required fixtures: 292.pdf 293.pdf 294.pdf Drehbuch_1.pdf Drehbuch_2.pdf")
            print("Required schedule fixture (vision smoke): Drehplan_1.pdf")
    return run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_llm_smoke_test", "--", "--nocapture",
        ],
        cwd=backend,
    ).returncode


def ai_reasoning_effort_probe(repo_root: Path) -> int:
    if not _env("AI_LLM_PROBE_API_KEY"):
        print(
            "AI_LLM_PROBE_API_KEY not configured — reasoning-effort probe "
            "will skip (asserts nothing)."
        )
    else:
        print(f"probe provider={_val('AI_LLM_PROBE_PROVIDER', 'neuralwatt')}")
        print(
            f"probe models={_val('AI_LLM_PROBE_MODELS', 'glm-5.3-flash,deepseek-v4.1-flash')} "
            f"efforts={_val('AI_LLM_PROBE_EFFORTS', 'default,low')}"
        )
        print(
            f"probe document={_val('AI_LLM_PROBE_DOCUMENT', '292.pdf')} "
            f"model={_val('AI_LLM_PROBE_DOC_MODEL', '<first>')} "
            f"variants={_val('AI_LLM_PROBE_DOC_VARIANTS', 'low')} "
            f"chunks={_val('AI_LLM_PROBE_DOC_CHUNKS', 'all')}"
        )
    return run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_llm_smoke_test", "reasoning_effort",
            "--", "--nocapture", "--test-threads=1",
        ],
        cwd=repo_root / "backend",
    ).returncode


def ai_vision_catalogue_preflight(repo_root: Path) -> int:
    print(
        f"vision required={_val('AI_VISION_REQUIRED_PROVIDERS', 'ovhcloud')} "
        f"advisory={_val('AI_VISION_ADVISORY_PROVIDERS', 'scaleway')}"
    )
    print(
        "vision key lengths: "
        f"ovhcloud={len(_env('AI_VISION_KEY_OVHCLOUD'))} "
        f"scaleway={len(_env('AI_VISION_KEY_SCALEWAY'))} "
        f"eurouter={len(_env('AI_VISION_KEY_EUROUTER'))}"
    )
    return run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_llm_smoke_test", "vision_smoke_catalog_preflight",
            "--", "--exact", "--nocapture",
        ],
        cwd=repo_root / "backend",
    ).returncode


def ai_live_vision_smoke(repo_root: Path) -> int:
    print(
        f"vision required={_val('AI_VISION_REQUIRED_PROVIDERS', 'ovhcloud')} "
        f"advisory={_val('AI_VISION_ADVISORY_PROVIDERS', 'scaleway')} "
        f"page={_val('AI_VISION_SMOKE_PAGE', '2')}"
    )
    print(
        "vision key lengths: "
        f"ovhcloud={len(_env('AI_VISION_KEY_OVHCLOUD'))} "
        f"scaleway={len(_env('AI_VISION_KEY_SCALEWAY'))} "
        f"eurouter={len(_env('AI_VISION_KEY_EUROUTER'))}"
    )
    if not _env("AI_VISION_KEY_OVHCLOUD") and not _env("AI_VISION_KEY_SCALEWAY"):
        print(
            "no AI_VISION_KEY_* credential configured — the live vision smoke "
            "will skip (asserts nothing)."
        )
    if not _env("GDRIVE_CLIENT_ID"):
        print(
            "GDRIVE_CLIENT_ID not configured — the live vision smoke will skip "
            "(asserts nothing)."
        )
    return run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_llm_smoke_test",
            "vision_smoke_reads_a_schedule_page",
            "--", "--exact", "--nocapture", "--test-threads=1",
        ],
        cwd=repo_root / "backend",
    ).returncode


def ai_live_decision_smoke(repo_root: Path) -> int:
    if not _env("DECISION_LIVE_KEY"):
        print("DECISION_LIVE_KEY not configured — the live System One smoke will skip.")
    else:
        print(
            f"DECISION_LIVE_PROVIDER={_val('DECISION_LIVE_PROVIDER', 'eurouter')} "
            f"DECISION_LIVE_MODEL={_val('DECISION_LIVE_MODEL', 'clef-flash')}"
        )
    return run_cmd(
        [
            "cargo", "test", "-p", "infra", "--lib",
            "ai::decision_client::decision_client_tests::live_systemone",
            "--", "--ignored", "--nocapture",
        ],
        cwd=repo_root / "backend",
    ).returncode


def ai_golden_corpus(repo_root: Path) -> int:
    backend = repo_root / "backend"
    if not _env("GDRIVE_CLIENT_ID"):
        print("skipped: GDRIVE_CLIENT_ID is not configured (private Golden Corpus)")
        return 0
    rc = run_cmd(
        [
            "cargo", "test", "-p", "integration-tests",
            "--test", "ai_gdrive_corpus_materialize", "--", "--nocapture",
        ],
        cwd=backend,
    ).returncode
    if rc != 0:
        return rc
    return run_cmd(
        [
            "cargo", "test", "-p", "infra",
            "--test", "ai_document_eval_corpus", "--", "--nocapture",
        ],
        cwd=backend,
    ).returncode
