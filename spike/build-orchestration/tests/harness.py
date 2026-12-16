# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Shared deterministic fixtures for the issue #1010 build-orchestration spike.

Every contract test builds an isolated temporary repository (never the real
working tree), puts the fake tool executables first on PATH and captures every
invocation into a log file. No network, no Docker daemon, no database, no wall
clock thresholds.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import Mapping, Sequence

TESTS_DIR = Path(__file__).resolve().parent
SPIKE_DIR = TESTS_DIR.parent
REPO_ROOT = SPIKE_DIR.parents[1]
FIXTURE_BIN = SPIKE_DIR / "fixtures" / "bin"


def make_cert(path: Path, common_name: str) -> None:
    """Create a self-signed X.509 certificate with the given CN (real openssl)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    key = path.with_suffix(".key")
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-keyout",
            str(key),
            "-out",
            str(path),
            "-days",
            "1",
            "-subj",
            f"/CN={common_name}",
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    key.unlink()


class IsolatedRepo:
    """A throwaway repository root populated from the real spike artifacts."""

    def __init__(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="breakdown-spike-")
        self.root = Path(self._tmp.name).resolve()
        self.log = self.root / "fake-tool.log"

    def close(self) -> None:
        self._tmp.cleanup()

    def __enter__(self) -> "IsolatedRepo":
        return self

    def __exit__(self, *exc_info: object) -> None:
        self.close()

    # -- shared skeleton ----------------------------------------------------
    def base_env(self, extra: Mapping[str, str] | None = None) -> dict[str, str]:
        env = {
            "PATH": f"{FIXTURE_BIN}{os.pathsep}{os.environ.get('PATH', '')}",
            "HOME": str(self.root / "home"),
            "SPIKE_FAKE_LOG": str(self.log),
            "LANG": "C",
        }
        if extra:
            env.update(extra)
        return env

    def log_lines(self) -> list[str]:
        if not self.log.exists():
            return []
        return [
            line for line in self.log.read_text(encoding="utf-8").splitlines() if line
        ]

    def calls(self, tool: str | None = None) -> list[dict[str, object]]:
        parsed = []
        for line in self.log_lines():
            fields = line.split("|")
            entry: dict[str, object] = {
                "tool": fields[0],
                "cwd": "",
                "args": [],
                "env": {},
            }
            for field in fields[1:]:
                key, _, value = field.partition("=")
                if key == "cwd":
                    entry["cwd"] = value
                elif key == "arg":
                    entry["args"].append(value)  # type: ignore[union-attr]
                elif key.startswith("env_"):
                    entry["env"][key[4:]] = value  # type: ignore[index]
            if tool is None or entry["tool"] == tool:
                parsed.append(entry)
        return parsed

    def clear_log(self) -> None:
        if self.log.exists():
            self.log.unlink()

    def run(
        self,
        argv: Sequence[str],
        extra_env: Mapping[str, str] | None = None,
        cwd: Path | None = None,
        timeout: int = 120,
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            list(argv),
            cwd=str(cwd or self.root),
            env=self.base_env(extra_env),
            text=True,
            capture_output=True,
            timeout=timeout,
        )


def populate_minimal_sources(repo: IsolatedRepo) -> None:
    """Minimal source tree the candidate definitions actually reference."""
    ff = repo.root / "frontend-flutter"
    (ff / "lib").mkdir(parents=True, exist_ok=True)
    (ff / "test").mkdir(parents=True, exist_ok=True)
    (ff / "assets" / "certs" / "dev").mkdir(parents=True, exist_ok=True)
    (ff / "pubspec.yaml").write_text(
        "name: frontend_flutter\nversion: 0.4.0+21\n", encoding="utf-8"
    )
    (ff / "lib" / "main.dart").write_text("void main() {}\n", encoding="utf-8")
    (ff / "test" / "widget_test.dart").write_text(
        "void main() {}\n", encoding="utf-8"
    )
    make_cert(ff / "assets" / "certs" / "dev" / "ca.pem", "breakdown-lan-test-ca")

    backend = repo.root / "backend"
    (backend / "crates" / "core" / "src").mkdir(parents=True, exist_ok=True)
    (backend / "Cargo.toml").write_text(
        "[workspace]\nmembers = [\"crates/core\"]\n", encoding="utf-8"
    )
    (backend / "Cargo.lock").write_text("# fake lock\n", encoding="utf-8")
    (backend / "crates" / "core" / "Cargo.toml").write_text(
        "[package]\nname = \"breakdown_core\"\nversion = \"0.1.0\"\n", encoding="utf-8"
    )
    (backend / "crates" / "core" / "src" / "lib.rs").write_text(
        "pub fn answer() -> u32 { 42 }\n", encoding="utf-8"
    )
    (backend / "Dockerfile").write_text("FROM scratch\n", encoding="utf-8")
    (backend / "scripts").mkdir(parents=True, exist_ok=True)
    scripts_dst = repo.root / "scripts" / "devtool"
    if scripts_dst.exists():
        shutil.rmtree(scripts_dst)
    shutil.copytree(REPO_ROOT / "scripts" / "devtool", scripts_dst)
    (repo.root / "home").mkdir(exist_ok=True)


def populate_please_fixture(repo: IsolatedRepo) -> None:
    """Copy the real Please candidate files into the isolated repository.

    The temp copy of `.plzconfig` additionally passes the fixture control
    variables (SPIKE_FAKE_*) so the fake tools can record invocations through
    the sandbox; the production config stays clean.
    """
    shutil.copy2(REPO_ROOT / "BUILD", repo.root / "BUILD")
    defs_dst = (
        repo.root
        / "spike"
        / "build-orchestration"
        / "please"
        / "build_defs"
        / "defs.build_defs"
    )
    defs_dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(
        REPO_ROOT
        / "spike"
        / "build-orchestration"
        / "please"
        / "build_defs"
        / "defs.build_defs",
        defs_dst,
    )
    config = (REPO_ROOT / ".plzconfig").read_text(encoding="utf-8")
    extra_pass_env = [
        "SPIKE_FAKE_LOG",
        "SPIKE_FAKE_CARGO_EXIT",
        "SPIKE_FAKE_FLUTTER_EXIT",
        "SPIKE_FAKE_FLUTTER_FAIL_SUBCOMMAND",
        "SPIKE_FAKE_FLUTTER_NO_APK",
        "SPIKE_FAKE_DOCKER_EXIT",
        "SPIKE_FAKE_RESET_EXIT",
        "SPIKE_FAKE_FLUTTER_ARGS",
    ]
    extra_lines = "\n".join(f"PassEnv = {name}" for name in extra_pass_env)
    config = config.replace("PassEnv = HOME", f"PassEnv = HOME\n{extra_lines}")
    (repo.root / ".plzconfig").write_text(config, encoding="utf-8")
