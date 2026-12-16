# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Parity tests for ``devtool reset`` (issue #1116).

Ports the wrapper-level regression test of ``backend/scripts/reset-dev-data.sh``
(issue #810) and the safety guards of that script to Python. The real devtool
package is driven against an isolated temporary repository with fake docker,
curl and ``reset-dev-data`` executables plus a throwaway TCP listener standing
in for SierraDB; no database, daemon or event store is touched.
"""

from __future__ import annotations

import os
import shlex
import signal
import subprocess
import sys
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import (  # noqa: E402
    REPO_ROOT,
    IsolatedRepo,
    TcpListener,
    write_executable,
)

FAKE_DOCKER = r'''#!/usr/bin/env python3
import os
import sys
from pathlib import Path

args = sys.argv[1:]
log = os.environ.get("DOCKER_LOG")
if log:
    with Path(log).open("a", encoding="utf-8") as handle:
        handle.write(" ".join(args) + "\n")

if args and args[0] == "context":
    if len(args) >= 2 and args[1] == "show":
        print(os.environ.get("FAKE_DOCKER_CONTEXT", "default"))
        sys.exit(0)
    if len(args) >= 2 and args[1] == "inspect":
        if os.environ.get("FAKE_DOCKER_INSPECT_FAIL", "0") == "1":
            sys.exit(1)
        print(os.environ.get("FAKE_DOCKER_ENDPOINT", "unix:///var/run/docker.sock"))
        sys.exit(0)
    sys.exit(1)

if args and args[0] == "compose":
    if "pg_dump" in args:
        print("fake-pg-dump")
    elif "ps" in args and "-q" in args:
        print("fake-container")
    sys.exit(0)

if args and args[0] == "inspect":
    print("fake-volume")
    sys.exit(0)

if args and args[0] == "ps":
    users = os.environ.get("FAKE_VOLUME_USERS", "")
    if users:
        print(users)
    sys.exit(0)

if args and args[0] == "volume":
    if len(args) >= 2 and args[1] == "rm":
        required = os.environ.get("FAKE_ARCHIVE_REQUIRED", "")
        if required and not Path(required).is_file():
            print(
                f"fake docker: archive {required} missing before volume removal",
                file=sys.stderr,
            )
            sys.exit(1)
        wipe_pid_file = os.environ.get("FAKE_WIPE_PID_FILE", "")
        if wipe_pid_file and Path(wipe_pid_file).is_file():
            try:
                wipe_pid = int(
                    Path(wipe_pid_file).read_text(encoding="utf-8").strip()
                )
                os.kill(wipe_pid, 0)
            except ProcessLookupError:
                pass
            except PermissionError:
                print(
                    "fake docker: wipe child still alive at volume removal",
                    file=sys.stderr,
                )
                sys.exit(1)
            except (OSError, ValueError):
                pass
            else:
                print(
                    "fake docker: wipe child still alive at volume removal",
                    file=sys.stderr,
                )
                sys.exit(1)
    sys.exit(0)

if args and args[0] == "run":
    mounts = {}
    for index, arg in enumerate(args):
        if arg == "-v" and index + 1 < len(args):
            spec = args[index + 1]
            if ":" in spec:
                host, rest = spec.split(":", 1)
                destination = rest.split(":", 1)[0]
                mounts[destination] = host
    tar_target = ""
    for index, arg in enumerate(args):
        if arg == "czf" and index + 1 < len(args):
            tar_target = args[index + 1]
    if tar_target.startswith("/backup/"):
        host_backup = mounts.get("/backup")
        if not host_backup:
            print("fake docker: missing /backup mount", file=sys.stderr)
            sys.exit(1)
        host_dir = Path(host_backup)
        try:
            host_dir.mkdir(parents=True, exist_ok=True)
            (host_dir / Path(tar_target).name).write_text(
                "fake-sierradb-archive-sentinel\n", encoding="utf-8"
            )
        except OSError as exc:
            print(f"fake docker: cannot write archive: {exc}", file=sys.stderr)
            sys.exit(1)
    sys.exit(0)

sys.exit(0)
'''

FAKE_CURL = r'''#!/usr/bin/env python3
import os
import sys
from pathlib import Path

args = sys.argv[1:]

if "-fsS" in args:
    sys.exit(0 if os.environ.get("FAKE_CURL_RUNNING", "0") == "1" else 1)

out_path = None
for index, arg in enumerate(args):
    if arg == "-o" and index + 1 < len(args):
        out_path = args[index + 1]

url = args[-1]
if "projector-health" in url:
    code = os.environ.get("FAKE_PROJECTOR_CODE", "200")
    body = os.environ.get(
        "FAKE_PROJECTOR_BODY",
        '{"dead_letter_count":0,"checkpoints":[{"x":1}]}',
    )
else:
    code = os.environ.get("FAKE_HEALTH_CODE", "200")
    body = os.environ.get("FAKE_HEALTH_BODY", '{"status":"Healthy"}')

if out_path and out_path != "/dev/null":
    Path(out_path).write_text(body, encoding="utf-8")

print(code)
exit_code = int(os.environ.get("FAKE_CURL_EXIT", "0"))
sys.exit(exit_code)
'''

FAKE_RESET_BINARY = r'''#!/usr/bin/env python3
import os
import signal
import sys
import time
from pathlib import Path

args = sys.argv[1:]
log = os.environ.get("BIN_LOG")
if log:
    with Path(log).open("a", encoding="utf-8") as handle:
        handle.write(" ".join(args) + "\n")
env_log = os.environ.get("FAKE_ENV_LOG")
if env_log:
    with Path(env_log).open("a", encoding="utf-8") as handle:
        handle.write("DATABASE_URL=" + os.environ.get("DATABASE_URL", "") + "\n")

phase = ""
backup_dir = ""
previous = ""
for arg in args:
    if previous == "--phase":
        phase = arg
    elif previous == "--backup-dir":
        backup_dir = arg
    previous = arg

KEEP_LIST = """{
  "format_version": 1,
  "created_at": "2026-11-03T05:00:54.548801015Z",
  "database_target": "localhost/breakdown",
  "streams": [
    {
      "stream_id": "ai_config-01a02b40-1000-7000-8000-000000000001",
      "category": "ai_config",
      "events": []
    },
    {
      "stream_id": "settings-01a02b40-1000-7000-8000-000000000002",
      "category": "settings",
      "events": []
    }
  ]
}
"""

dry_run = "--dry-run" in args
if phase == "export" and not dry_run:
    Path(backup_dir).mkdir(parents=True, exist_ok=True)
    (Path(backup_dir) / "keep-list.json").write_text(KEEP_LIST, encoding="utf-8")
elif phase in ("all", "wipe", "replay", "verify"):
    pass
elif phase == "export" and dry_run:
    pass
else:
    print(f"fake reset-dev-data: unexpected --phase {phase}", file=sys.stderr)
    sys.exit(1)

if os.environ.get("FAKE_SLEEP_PHASE", "") == phase:
    if os.environ.get("FAKE_IGNORE_TERM", "0") == "1":
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
    ready = os.environ.get("FAKE_READY_FILE", "")
    if ready:
        Path(ready).write_text(str(os.getpid()), encoding="utf-8")
    release = os.environ.get("FAKE_RELEASE_FILE", "")
    if release:
        while not Path(release).exists():
            time.sleep(0.05)
    else:
        while True:
            time.sleep(0.1)

if os.environ.get("FAKE_FAIL_PHASE", "") == phase:
    print(f"fake reset-dev-data: injected failure at phase {phase}", file=sys.stderr)
    sys.exit(1)

if os.environ.get("FAKE_SIGNAL_PHASE", "") == phase:
    os.kill(os.getpid(), int(os.environ.get("FAKE_SIGNAL", "15")))
    time.sleep(1)

print("== reset-dev-data (fake): " + " ".join(args))
sys.exit(int(os.environ.get("FAKE_BIN_EXIT", "0")))
'''


class ResetParityTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-reset-")
        self.addCleanup(self.repo.close)
        self.backend = self.repo.root / "backend"
        (self.backend / "backups").mkdir(parents=True, exist_ok=True)
        compose_source = REPO_ROOT / "backend" / "docker-compose.dev.yml"
        if compose_source.is_file():
            (self.backend / "docker-compose.dev.yml").write_text(
                compose_source.read_text(encoding="utf-8"), encoding="utf-8"
            )
        self.listener = TcpListener()
        self.addCleanup(self.listener.close)
        write_executable(self.repo.bin_dir / "docker", FAKE_DOCKER)
        write_executable(self.repo.bin_dir / "curl", FAKE_CURL)
        self.fake_binary = self.repo.bin_dir / "reset-dev-data"
        write_executable(self.fake_binary, FAKE_RESET_BINARY)
        self.logs = self.repo.root / "logs"
        self.logs.mkdir()

    # -- helpers -----------------------------------------------------------
    def _paths(self, name: str) -> tuple[Path, Path]:
        docker_log = self.logs / f"{name}.docker.log"
        bin_log = self.logs / f"{name}.bin.log"
        for path in (docker_log, bin_log):
            if path.exists():
                path.unlink()
        return docker_log, bin_log

    def _base_env(self, name: str, extra: dict[str, str] | None = None) -> dict[str, str]:
        docker_log, bin_log = self._paths(name)
        env = {
            "DATABASE_URL": "postgres://postgres:postgres@127.0.0.1:5432/breakdown",
            "SIERRADB_URL": (
                f"redis://127.0.0.1:{self.listener.port}/0?protocol=resp3"
            ),
            "RESET_DEV_DATA_BIN": str(self.fake_binary),
            "DOCKER_LOG": str(docker_log),
            "BIN_LOG": str(bin_log),
            "FAKE_FAIL_PHASE": "",
            "FAKE_SLEEP_PHASE": "",
        }
        if extra:
            env.update(extra)
        return env

    def _run(
        self,
        name: str,
        args: list[str],
        extra: dict[str, str] | None = None,
        stdin_text: str | None = None,
        include_env: bool = True,
    ) -> subprocess.CompletedProcess[str]:
        env = self._base_env(name, extra)
        if not include_env:
            for key in ("DATABASE_URL", "SIERRADB_URL"):
                env.pop(key, None)
        return self.repo.run_devtool(
            ["reset", *args],
            extra_env=env,
            cwd=self.repo.scripts,
            stdin_text=stdin_text,
        )

    def _business_args(self, name: str, no_backup: bool = True) -> list[str]:
        args = ["business", "--yes"]
        if no_backup:
            args.append("--no-backup")
        args.extend(["--backup-dir", str(self.logs / f"{name}-backup")])
        return args

    @staticmethod
    def _count(path: Path, needle: str) -> int:
        if not path.exists():
            return 0
        return sum(1 for line in path.read_text(encoding="utf-8").splitlines() if needle in line)

    def _last_bin_line(self, name: str) -> str:
        bin_log = self.logs / f"{name}.bin.log"
        if not bin_log.exists():
            return ""
        lines = bin_log.read_text(encoding="utf-8").splitlines()
        return lines[-1] if lines else ""

    # -- help / usage / forwarding ----------------------------------------
    def test_help_prints_usage_and_never_runs_binary(self) -> None:
        result = self._run("help", ["--help"], include_env=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool reset", result.stdout)
        self.assertIn("business", result.stdout)
        self.assertEqual(
            self._count(self.logs / "help.bin.log", "--phase"), 0
        )

    def test_no_args_prints_usage(self) -> None:
        result = self._run("noargs", [], include_env=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool reset", result.stdout)

    def test_unknown_command_fails(self) -> None:
        result = self._run("unknown", ["nope"], include_env=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unknown command 'nope'", result.stderr)

    def test_plan_forwards_business_level_and_never_touches_docker(self) -> None:
        result = self._run("plan-business", ["plan", "--level", "business"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self._last_bin_line("plan-business"),
            "--level business --phase export --dry-run --env dev",
        )
        docker_log = self.logs / "plan-business.docker.log"
        self.assertFalse(docker_log.exists() and docker_log.read_text().strip())

    def test_plan_defaults_to_imports(self) -> None:
        result = self._run("plan-imports", ["plan"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self._last_bin_line("plan-imports"),
            "--level imports --phase all --dry-run --env dev",
        )

    def test_plan_unknown_argument_fails(self) -> None:
        result = self._run("plan-bad", ["plan", "--bogus"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unknown argument for plan", result.stderr)

    # -- env loading / required values ------------------------------------
    def test_missing_required_env_fails(self) -> None:
        result = self._run("noenv", ["plan"], include_env=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DATABASE_URL is required", result.stderr)
        self.assertIn("bin.log", str(self.logs / "noenv.bin.log"))
        self.assertEqual(
            self._count(self.logs / "noenv.bin.log", "--phase"), 0
        )

    def test_env_local_provides_required_values(self) -> None:
        (self.backend / ".env.local").write_text(
            "DATABASE_URL=postgres://postgres@127.0.0.1:5432/fromfile\n"
            f"SIERRADB_URL=redis://127.0.0.1:{self.listener.port}/0?protocol=resp3\n",
            encoding="utf-8",
        )
        result = self._run("envfile", ["plan"], include_env=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--dry-run", self._last_bin_line("envfile"))

    def test_env_local_decodes_single_quotes_and_last_duplicate_wins(self) -> None:
        (self.backend / ".env.local").write_text(
            "DATABASE_URL='postgres://first@127.0.0.1:5432/breakdown'\n"
            "DATABASE_URL='postgres://second@127.0.0.1:5432/breakdown'\n"
            f"SIERRADB_URL='redis://127.0.0.1:{self.listener.port}/0?protocol=resp3'\n",
            encoding="utf-8",
        )
        env_log = self.logs / "env-quoted.env.log"
        result = self._run(
            "env-quoted",
            ["plan"],
            {"FAKE_ENV_LOG": str(env_log)},
            include_env=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        logged = env_log.read_text(encoding="utf-8").splitlines()
        self.assertEqual(
            logged[-1],
            "DATABASE_URL=postgres://second@127.0.0.1:5432/breakdown",
        )

    @unittest.skipIf(
        hasattr(os, "geteuid") and os.geteuid() == 0,
        "root can read mode-000 files",
    )
    def test_unreadable_env_local_aborts_even_with_exported_urls(self) -> None:
        env_file = self.backend / ".env.local"
        env_file.write_text("IGNORED=value\n", encoding="utf-8")
        env_file.chmod(0)
        self.addCleanup(env_file.chmod, 0o644)
        result = self._run("env-unreadable", ["plan"])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("could not read", result.stderr)
        self.assertIn(".env.local", result.stderr)
        self.assertEqual(
            self._count(self.logs / "env-unreadable.bin.log", "--phase"), 0
        )

    # -- destructive-window restore (ported from shell wrapper test) -------
    def test_failed_wipe_restores_keep_list_and_exits_non_zero(self) -> None:
        result = self._run(
            "wipe-failure",
            self._business_args("wipe-failure"),
            {"FAKE_FAIL_PHASE": "wipe"},
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("keep ai_config", output)
        self.assertIn("keep settings", output)
        self.assertIn("this export carries NO events", output)
        self.assertIn("the destructive window failed", output)
        self.assertIn("--phase replay", self._last_bin_line("wipe-failure"))
        self.assertEqual(
            self._count(self.logs / "wipe-failure.docker.log", "volume rm"), 2
        )
        self.assertIn("the keep-list was replayed into a fresh event store", output)
        self.assertNotIn("next steps", output)

    def test_failed_export_never_touches_volume_or_replays(self) -> None:
        result = self._run(
            "export-failure",
            self._business_args("export-failure"),
            {"FAKE_FAIL_PHASE": "export"},
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(
            self._count(self.logs / "export-failure.docker.log", "volume rm"), 0
        )
        self.assertEqual(
            self._count(self.logs / "export-failure.bin.log", "--phase replay"), 0
        )
        self.assertNotIn("restoring the keep-list", output)

    def test_clean_run_succeeds_and_prints_next_steps(self) -> None:
        result = self._run("success", self._business_args("success"))
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self._count(self.logs / "success.docker.log", "volume rm"), 1
        )
        self.assertEqual(
            self._count(self.logs / "success.bin.log", "--phase replay"), 1
        )
        self.assertIn("next steps", output)
        self.assertIn(
            "task dev:reset -- verify --backup-dir", output
        )
        self.assertNotIn("devtool reset verify", output)
        self.assertNotIn("destructive window failed", output)

    def test_next_steps_quote_backup_dir_with_spaces(self) -> None:
        backup_dir = self.logs / "backup with space"
        args = [
            "business",
            "--yes",
            "--no-backup",
            "--backup-dir",
            str(backup_dir),
        ]
        result = self._run("next-steps-space", args)
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "task dev:reset -- verify --backup-dir "
            f"{shlex.quote(str(backup_dir))}",
            output,
        )

    @staticmethod
    def _release_wipe(release: Path) -> None:
        release.write_text("release\n", encoding="utf-8")

    def _cleanup_signal_process(
        self, proc: subprocess.Popen[str], release: Path
    ) -> None:
        # Release the fake wipe before stopping the wrapper and collecting
        # output so neither an orphaned child nor an open stdout handle can
        # block test cleanup.
        self._release_wipe(release)
        if proc.poll() is None:
            proc.kill()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass

    def _run_with_signal(
        self,
        name: str,
        sig: int,
        *,
        ignore_term: bool = False,
        second_signal_after: float | None = None,
    ) -> subprocess.CompletedProcess[str]:
        ready = self.logs / f"{name}.ready"
        release = self.logs / f"{name}.release"
        self.addCleanup(self._release_wipe, release)
        extra = {
            "FAKE_SLEEP_PHASE": "wipe",
            "FAKE_READY_FILE": str(ready),
            "FAKE_RELEASE_FILE": str(release),
            "FAKE_WIPE_PID_FILE": str(ready),
        }
        if ignore_term:
            extra["FAKE_IGNORE_TERM"] = "1"
        env = self.repo.base_env(self._base_env(name, extra))
        output_file = self.logs / f"{name}.output"
        output_handle = output_file.open("w", encoding="utf-8")
        try:
            proc = subprocess.Popen(
                [
                    sys.executable,
                    "-m",
                    "devtool",
                    "reset",
                    *self._business_args(name),
                ],
                cwd=str(self.repo.scripts),
                env=env,
                stdout=output_handle,
                stderr=subprocess.STDOUT,
                text=True,
            )
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if ready.is_file():
                    break
                if proc.poll() is not None:
                    break
                time.sleep(0.02)
            if not ready.is_file():
                self._cleanup_signal_process(proc, release)
                output_handle.flush()
                output = output_file.read_text(
                    encoding="utf-8", errors="replace"
                )
                self.fail(f"fake wipe never signaled readiness for {name}: {output}")
            proc.send_signal(sig)
            if second_signal_after is not None:
                time.sleep(second_signal_after)
                if proc.poll() is None:
                    proc.send_signal(sig)
            try:
                proc.wait(timeout=30)
            except subprocess.TimeoutExpired:
                self._cleanup_signal_process(proc, release)
                output_handle.flush()
                output = output_file.read_text(
                    encoding="utf-8", errors="replace"
                )
                self.fail("devtool did not stop after signal")
        finally:
            output_handle.close()
        output = output_file.read_text(encoding="utf-8", errors="replace")
        return subprocess.CompletedProcess(proc.args, proc.returncode, output, "")

    def test_sigterm_in_destructive_window_restores(self) -> None:
        result = self._run_with_signal("signal-term", signal.SIGTERM)
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the destructive window failed", output)
        self.assertIn("--phase replay", self._last_bin_line("signal-term"))
        self.assertEqual(
            self._count(self.logs / "signal-term.docker.log", "volume rm"), 2
        )
        self.assertIn("the keep-list was replayed into a fresh event store", output)

    def test_sighup_in_destructive_window_restores(self) -> None:
        result = self._run_with_signal("signal-hup", signal.SIGHUP)
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the destructive window failed", output)
        self.assertIn("--phase replay", self._last_bin_line("signal-hup"))
        self.assertEqual(
            self._count(self.logs / "signal-hup.docker.log", "volume rm"), 2
        )
        self.assertIn("the keep-list was replayed into a fresh event store", output)

    def test_sigterm_ignored_by_wipe_escalates_before_restore(self) -> None:
        result = self._run_with_signal(
            "signal-ignore-term", signal.SIGTERM, ignore_term=True
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the destructive window failed", output)
        self.assertIn("--phase replay", self._last_bin_line("signal-ignore-term"))
        self.assertEqual(
            self._count(self.logs / "signal-ignore-term.docker.log", "volume rm"), 2
        )
        self.assertIn("the keep-list was replayed into a fresh event store", output)

    def test_repeated_signal_during_cleanup_does_not_start_restore(self) -> None:
        result = self._run_with_signal(
            "signal-repeat",
            signal.SIGTERM,
            ignore_term=True,
            second_signal_after=0.5,
        )
        output = result.stdout + result.stderr
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("automatic restore cannot start", output)
        self.assertIn("the event store may be EMPTY", output)
        self.assertNotIn("the keep-list was replayed into a fresh event store", output)
        self.assertEqual(
            self._count(self.logs / "signal-repeat.docker.log", "volume rm"), 1
        )

    def test_child_terminated_by_signal_uses_shell_exit_status(self) -> None:
        result = self._run(
            "signal-status",
            ["plan"],
            {"FAKE_SIGNAL_PHASE": "all", "FAKE_SIGNAL": str(int(signal.SIGTERM))},
        )
        self.assertEqual(result.returncode, 143, result.stderr)

    def test_exec_normalizes_signal_status_for_both_return_paths(self) -> None:
        sys.path.insert(0, str(REPO_ROOT / "scripts"))
        from devtool.reset import ResetRunner  # noqa: PLC0415

        self_signal = self.repo.bin_dir / "self-signal"
        write_executable(
            self_signal,
            "#!/usr/bin/env python3\n"
            "import os, signal\n"
            "os.kill(os.getpid(), signal.SIGTERM)\n",
        )
        runner = ResetRunner(self.repo.root)
        self.assertEqual(runner._exec([str(self_signal)]), (143, ""))
        self.assertEqual(
            runner._exec([str(self_signal)], capture_stdout=True), (143, "")
        )

    # -- confirmation ------------------------------------------------------
    def test_business_empty_phrase_proceeds_and_forwards_flag(self) -> None:
        args = [
            "business",
            "--allow-empty-keep-list",
            "--no-backup",
            "--backup-dir",
            str(self.logs / "empty-accepted-backup"),
        ]
        result = self._run("empty-accepted", args, stdin_text="business-empty\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        bin_log = self.logs / "empty-accepted.bin.log"
        export_lines = [
            line
            for line in bin_log.read_text(encoding="utf-8").splitlines()
            if "--phase export" in line
        ]
        self.assertTrue(export_lines)
        self.assertIn("--allow-empty-keep-list", export_lines[0])

    def test_plain_business_phrase_aborts_allow_empty_run(self) -> None:
        args = [
            "business",
            "--allow-empty-keep-list",
            "--no-backup",
            "--backup-dir",
            str(self.logs / "empty-rejected-backup"),
        ]
        result = self._run("empty-rejected", args, stdin_text="business\n")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("aborted", result.stderr)
        self.assertEqual(
            self._count(self.logs / "empty-rejected.bin.log", "--phase"), 0
        )
        self.assertEqual(
            self._count(self.logs / "empty-rejected.docker.log", "volume rm"), 0
        )

    # -- safety guards -----------------------------------------------------
    def test_remote_docker_context_is_refused(self) -> None:
        result = self._run(
            "remote-context",
            self._business_args("remote-context"),
            {"FAKE_DOCKER_CONTEXT": "remote-ctx"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("is not a local context", result.stderr)
        self.assertEqual(
            self._count(self.logs / "remote-context.bin.log", "--phase"), 0
        )

    def test_remote_docker_host_is_refused(self) -> None:
        result = self._run(
            "remote-host",
            self._business_args("remote-host"),
            {"DOCKER_HOST": "tcp://10.0.0.5:2375"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("DOCKER_HOST='tcp://10.0.0.5:2375'", result.stderr)
        self.assertIn("not a local unix socket", result.stderr)

    def test_remote_docker_endpoint_is_refused(self) -> None:
        result = self._run(
            "remote-endpoint",
            self._business_args("remote-endpoint"),
            {"FAKE_DOCKER_ENDPOINT": "tcp://10.0.0.5:2375"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("docker endpoint 'tcp://10.0.0.5:2375'", result.stderr)
        self.assertIn("not a local unix socket", result.stderr)

    def test_unresolvable_docker_endpoint_is_refused(self) -> None:
        result = self._run(
            "no-endpoint",
            self._business_args("no-endpoint"),
            {"FAKE_DOCKER_INSPECT_FAIL": "1"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("could not resolve the docker endpoint", result.stderr)

    def test_running_api_is_refused(self) -> None:
        result = self._run(
            "api-running",
            self._business_args("api-running"),
            {"FAKE_CURL_RUNNING": "1"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the API is still running", result.stderr)
        self.assertEqual(
            self._count(self.logs / "api-running.bin.log", "--phase"), 0
        )

    def test_backup_runs_pg_dump_and_volume_tarball(self) -> None:
        backup_dir = self.logs / "with-backup-backup"
        archive = backup_dir / "sierradb-data.tgz"
        args = [
            "business",
            "--yes",
            "--backup-dir",
            str(backup_dir),
        ]
        result = self._run(
            "with-backup",
            args,
            {"FAKE_ARCHIVE_REQUIRED": str(archive)},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        docker_log = self.logs / "with-backup.docker.log"
        self.assertEqual(self._count(docker_log, "pg_dump"), 1)
        self.assertEqual(self._count(docker_log, "sierradb-data.tgz"), 1)
        self.assertTrue((backup_dir / "postgres.dump").is_file())
        self.assertEqual(
            archive.read_text(encoding="utf-8"),
            "fake-sierradb-archive-sentinel\n",
        )

    def test_no_backup_skips_pg_dump_and_volume_tarball(self) -> None:
        result = self._run("no-backup", self._business_args("no-backup"))
        self.assertEqual(result.returncode, 0, result.stderr)
        docker_log = self.logs / "no-backup.docker.log"
        self.assertEqual(self._count(docker_log, "pg_dump"), 0)
        self.assertEqual(self._count(docker_log, "sierradb-data.tgz"), 0)
        self.assertIn("--no-backup: skipping pg_dump", result.stdout)

    def test_skip_volume_reset_keeps_event_store(self) -> None:
        args = [
            "business",
            "--yes",
            "--no-backup",
            "--skip-volume-reset",
            "--backup-dir",
            str(self.logs / "skip-volume-backup"),
        ]
        result = self._run("skip-volume", args)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self._count(self.logs / "skip-volume.docker.log", "volume rm"), 0
        )
        self.assertEqual(
            self._count(self.logs / "skip-volume.bin.log", "--phase replay"), 1
        )
        self.assertIn("--skip-volume-reset: keeping the existing event store", result.stdout)

    def test_skip_payload_purge_is_forwarded_to_wipe(self) -> None:
        args = [
            "business",
            "--yes",
            "--no-backup",
            "--skip-volume-reset",
            "--skip-payload-purge",
            "--backup-dir",
            str(self.logs / "skip-purge-backup"),
        ]
        result = self._run("skip-purge", args)
        self.assertEqual(result.returncode, 0, result.stderr)
        bin_log = self.logs / "skip-purge.bin.log"
        wipe_lines = [
            line
            for line in bin_log.read_text(encoding="utf-8").splitlines()
            if "--phase wipe" in line
        ]
        self.assertTrue(wipe_lines)
        self.assertIn("--skip-payload-purge", wipe_lines[0])

    # -- verify post-conditions -------------------------------------------
    def test_verify_passes_when_health_and_projectors_are_green(self) -> None:
        result = self._run(
            "verify-ok",
            ["verify"],
            {"FAKE_CURL_RUNNING": "1"},
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('"checkpoints"', result.stdout)
        self.assertIn(
            "--level business --phase verify --env dev --yes",
            self._last_bin_line("verify-ok"),
        )

    def test_verify_rejects_dead_lettered_events(self) -> None:
        result = self._run(
            "verify-dead",
            ["verify"],
            {
                "FAKE_CURL_RUNNING": "1",
                "FAKE_PROJECTOR_BODY": '{"dead_letter_count":2,"checkpoints":[{"x":1}]}',
            },
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("reports 2 dead-lettered event(s)", result.stderr)

    def test_verify_rejects_missing_checkpoints(self) -> None:
        result = self._run(
            "verify-checkpoints",
            ["verify"],
            {
                "FAKE_CURL_RUNNING": "1",
                "FAKE_PROJECTOR_BODY": '{"dead_letter_count":0,"checkpoints":[]}',
            },
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no checkpoint progress", result.stderr)

    def test_verify_explains_authz_gated_projector_health(self) -> None:
        result = self._run(
            "verify-403",
            ["verify"],
            {"FAKE_CURL_RUNNING": "1", "FAKE_PROJECTOR_CODE": "403"},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("authz-gated for this user (403)", result.stderr)

    def test_verify_rejects_unhealthy_api(self) -> None:
        result = self._run(
            "verify-unhealthy",
            ["verify"],
            {
                "FAKE_CURL_RUNNING": "1",
                "FAKE_HEALTH_BODY": '{"status":"Unhealthy"}',
            },
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("health is not green", result.stderr)


if __name__ == "__main__":
    unittest.main()
