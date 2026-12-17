# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Shared deterministic fixtures for the devtool unit and parity tests.

Every test builds an isolated temporary repository (never the real working
tree), puts fake tool executables first on PATH and captures every invocation
into a log file. No network, no Docker daemon, no database and no real
Flutter/Android toolchain is needed.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from typing import Mapping, Sequence

TESTS_DIR = Path(__file__).resolve().parent
PACKAGE_DIR = TESTS_DIR.parent
SCRIPTS_DIR = PACKAGE_DIR.parent
REPO_ROOT = SCRIPTS_DIR.parent
FIXTURE_BIN = TESTS_DIR / "fixtures" / "bin"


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


def write_executable(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    path.chmod(0o755)


class IsolatedRepo:
    """A throwaway repository root containing a copy of the devtool package."""

    def __init__(self, prefix: str = "breakdown-devtool-") -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix=prefix)
        self.root = Path(self._tmp.name).resolve()
        self.scripts = self.root / "scripts"
        self.scripts.mkdir(parents=True, exist_ok=True)
        shutil.copytree(SCRIPTS_DIR / "devtool", self.scripts / "devtool")
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        self.log = self.root / "fake-tool.log"

    def close(self) -> None:
        self._tmp.cleanup()

    def __enter__(self) -> "IsolatedRepo":
        return self

    def __exit__(self, *exc_info: object) -> None:
        self.close()

    def base_env(self, extra: Mapping[str, str] | None = None) -> dict[str, str]:
        env = {
            "PATH": f"{self.bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
            "HOME": str(self.root / "home"),
            "DEVTOOL_FAKE_LOG": str(self.log),
            "LANG": "C",
        }
        (self.root / "home").mkdir(exist_ok=True)
        if extra:
            env.update(extra)
        return env

    def log_entries(self) -> list[dict[str, object]]:
        if not self.log.exists():
            return []
        entries: list[dict[str, object]] = []
        for line in self.log.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            try:
                entries.append(json.loads(line))
            except json.JSONDecodeError:
                entries.append({"raw": line})
        return entries

    def calls(self, tool: str | None = None) -> list[dict[str, object]]:
        return [
            entry
            for entry in self.log_entries()
            if tool is None or entry.get("tool") == tool
        ]

    def run(
        self,
        argv: Sequence[str],
        extra_env: Mapping[str, str] | None = None,
        cwd: Path | None = None,
        stdin_text: str | None = None,
        timeout: int = 120,
    ) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            list(argv),
            cwd=str(cwd or self.scripts),
            env=self.base_env(extra_env),
            input=stdin_text,
            text=True,
            capture_output=True,
            timeout=timeout,
        )

    def run_devtool(
        self,
        args: Sequence[str],
        extra_env: Mapping[str, str] | None = None,
        cwd: Path | None = None,
        stdin_text: str | None = None,
        timeout: int = 120,
    ) -> subprocess.CompletedProcess[str]:
        return self.run(
            [sys.executable, "-m", "devtool", *args],
            extra_env=extra_env,
            cwd=cwd or self.scripts,
            stdin_text=stdin_text,
            timeout=timeout,
        )


def populate_flutter_fixture(repo: IsolatedRepo) -> Path:
    """Create the minimal frontend-flutter tree the APK command reads."""
    ff = repo.root / "frontend-flutter"
    (ff / "lib").mkdir(parents=True, exist_ok=True)
    (ff / "assets" / "certs" / "dev").mkdir(parents=True, exist_ok=True)
    (ff / "pubspec.yaml").write_text(
        "name: frontend_flutter\nversion: 0.4.0+21\n", encoding="utf-8"
    )
    (ff / "lib" / "main.dart").write_text("void main() {}\n", encoding="utf-8")
    make_cert(ff / "assets" / "certs" / "dev" / "ca.pem", "breakdown-lan-test-ca")
    write_fake_flutter(repo)
    return ff


FAKE_FLUTTER = r'''#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

log_path = Path(os.environ["DEVTOOL_FAKE_LOG"])
entry = {
    "tool": "flutter",
    "cwd": os.getcwd(),
    "args": sys.argv[1:],
    "env": {
        "PUB_CACHE": os.environ.get("PUB_CACHE", ""),
    },
}
with log_path.open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(entry) + "\n")
print("fake-flutter stdout")
print("fake-flutter stderr", file=sys.stderr)
status = int(os.environ.get("FAKE_FLUTTER_EXIT", "0"))
if (
    status == 0
    and len(sys.argv) >= 3
    and sys.argv[1] == "build"
    and sys.argv[2] == "apk"
    and os.environ.get("FAKE_FLUTTER_NO_APK", "0") != "1"
):
    out = Path("build/app/outputs/flutter-apk")
    out.mkdir(parents=True, exist_ok=True)
    (out / "app-dev-release.apk").write_text("fake-apk-bytes\n", encoding="utf-8")
sys.exit(status)
'''


def write_fake_flutter(repo: IsolatedRepo) -> None:
    write_executable(repo.bin_dir / "flutter", FAKE_FLUTTER)


def install_fixture_tools(
    repo: IsolatedRepo,
    *names: str,
) -> None:
    """Copy the moved deterministic fake tools into the isolated ``bin/``."""
    selected = names or ("cargo", "docker", "flutter", "reset-dev-data")
    for name in selected:
        destination = repo.bin_dir / name
        shutil.copy2(FIXTURE_BIN / name, destination)
        destination.chmod(0o755)


def populate_task_fixture(repo: IsolatedRepo) -> Path:
    """Create the minimal monorepo tree for the Task contract tests.

    Taskfile.yml and tasks/*.yml are copied by the test itself; this helper
    provides the source tree those targets reference plus the deterministic
    fake tools (cargo, docker, flutter, reset-dev-data).
    """
    ff = populate_flutter_fixture(repo)
    (ff / "test").mkdir(parents=True, exist_ok=True)
    (ff / "test" / "widget_test.dart").write_text(
        "void main() {}\n", encoding="utf-8"
    )
    backend = repo.root / "backend"
    (backend / "crates" / "core" / "src").mkdir(parents=True, exist_ok=True)
    (backend / "Cargo.toml").write_text(
        "[workspace]\nmembers = [\"crates/core\"]\n", encoding="utf-8"
    )
    (backend / "Cargo.lock").write_text("# fake lock\n", encoding="utf-8")
    (backend / "crates" / "core" / "Cargo.toml").write_text(
        "[package]\nname = \"breakdown_core\"\nversion = \"0.1.0\"\n",
        encoding="utf-8",
    )
    (backend / "crates" / "core" / "src" / "lib.rs").write_text(
        "pub fn answer() -> u32 { 42 }\n", encoding="utf-8"
    )
    (backend / "Dockerfile").write_text("FROM scratch\n", encoding="utf-8")
    (backend / "scripts").mkdir(parents=True, exist_ok=True)
    install_fixture_tools(repo)
    return ff


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class TcpListener:
    """Accept-and-close TCP listener so reset readiness probes succeed."""

    def __init__(self) -> None:
        self._server = socket.socket()
        self._server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._server.bind(("127.0.0.1", 0))
        self._server.listen(64)
        self._server.settimeout(0.2)
        self.port = self._server.getsockname()[1]
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        while not self._stop.is_set():
            try:
                connection, _ = self._server.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                connection.close()
            except OSError:
                pass

    def close(self) -> None:
        self._stop.set()
        try:
            self._server.close()
        except OSError:
            pass
        self._thread.join(timeout=2)
