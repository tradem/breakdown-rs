# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool reset`` — Python replacement for ``backend/scripts/reset-dev-data.sh``.

The maintenance binary (``cargo run -p api --bin reset-dev-data``) does the
database/event-store work. This module owns the three things a process cannot
do for itself:

* stop/start the SierraDB container and drop its data volume (SierraDB 0.3.1
  has no delete command at all — the volume is the only way to empty it),
* take the ``pg_dump`` and the event-store volume tarball,
* check the API-level post-conditions (health, projector health).

It keeps the shell wrapper's safety guards unchanged: local-Docker context and
endpoint checks, backup/restore behavior, the interactive confirmation, the
``RESET_DEV_DATA_BIN`` test seam and the self-restore of the destructive
window (issue #810).
"""

from __future__ import annotations

import glob
import os
import re
import shlex
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import NoReturn, Sequence

from .envfile import apply_env_values, parse_env_file

SIERRADB_SERVICE = "sierradb"
SIERRADB_DATA_DIR = "/app/data"
SIERRADB_VOLUME_FALLBACK = "backend_sierradb_dev_data"
POSTGRES_SERVICE = "postgres"
DEFAULT_HEALTH_URL = "http://127.0.0.1:3000/v1/health"
DEFAULT_PROJECTOR_HEALTH_URL = "http://127.0.0.1:3000/v1/ops/projector-health"

USAGE = """Usage: devtool reset <command> [options]

Dev data reset (issue #770/#810) — wrapper around the `reset-dev-data`
maintenance binary. See docs/operations/runbooks.md → "Dev data reset".

  devtool reset plan [--level imports|business]
  devtool reset imports [--dry-run] [--yes] [--no-backup]
  devtool reset business [--yes] [--no-backup] [--skip-volume-reset]
  devtool reset business --allow-empty-keep-list
  devtool reset verify

The binary does the database/event-store work; this command owns the three
things a process cannot do for itself: stop/start the SierraDB container and
drop its data volume (SierraDB 0.3.1 has no delete command at all — the
volume is the only way to empty it), take the pg_dump and the volume tarball,
and check the API-level post-conditions (health, projector health).

Never run this against anything but a local dev stack: the binary refuses
non-loopback targets, non-development APP_ENV and REQUIRE_IN_TRANSIT_TLS, and
this command refuses to touch a remote docker context.
"""


class ResetDie(Exception):
    """A user-facing failure that maps to exit code 1 and the ``die`` prefix."""

    def __init__(self, message: str) -> None:
        super().__init__(message)
        self.message = message


class ExitStatus(Exception):
    """Propagate an external command's non-zero exit status."""

    def __init__(self, status: int) -> None:
        super().__init__(status)
        self.status = status


class SignalExit(Exception):
    """Translate a signal into the shell convention 128 + signo."""

    def __init__(self, signum: int) -> None:
        super().__init__(signum)
        self.signum = signum


class ResetRunner:
    def __init__(self, repo_root: Path) -> None:
        self.repo_root = repo_root.resolve()
        self.backend_dir = self.repo_root / "backend"
        self.compose_file = self.backend_dir / "docker-compose.dev.yml"
        self.env = dict(os.environ)
        # Mirror the shell script's top-level assignments, which become shell
        # variables and are still overridable by a sourced env file.
        if not self.env.get("HEALTH_URL"):
            self.env["HEALTH_URL"] = DEFAULT_HEALTH_URL
        if not self.env.get("API_HEALTH_URL"):
            self.env["API_HEALTH_URL"] = self.env["HEALTH_URL"]
        if not self.env.get("PROJECTOR_HEALTH_URL"):
            self.env["PROJECTOR_HEALTH_URL"] = DEFAULT_PROJECTOR_HEALTH_URL
        if not self.env.get("POSTGRES_USER"):
            self.env["POSTGRES_USER"] = "postgres"
        if not self.env.get("POSTGRES_DB"):
            self.env["POSTGRES_DB"] = "breakdown"
        self.tmpdir = ""
        self.restore_armed = False
        self.restore_volume = ""
        self.restore_backup_dir = ""
        self._active_proc: subprocess.Popen[bytes] | None = None
        self._restore_blocked = False

    # -- environment / error helpers --------------------------------------
    @property
    def health_url(self) -> str:
        return self.env["HEALTH_URL"]

    @property
    def api_health_url(self) -> str:
        return self.env["API_HEALTH_URL"]

    @property
    def projector_health_url(self) -> str:
        return self.env["PROJECTOR_HEALTH_URL"]

    @property
    def postgres_user(self) -> str:
        return self.env["POSTGRES_USER"]

    @property
    def postgres_db(self) -> str:
        return self.env["POSTGRES_DB"]

    def _cleanup_tmpdir(self) -> None:
        if self.tmpdir:
            try:
                subprocess.run(
                    ["rm", "-rf", self.tmpdir],
                    check=False,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
            except OSError:
                pass
            self.tmpdir = ""

    def die(self, message: str) -> NoReturn:
        self._cleanup_tmpdir()
        raise ResetDie(message)

    def log(self, message: str) -> None:
        print(f"==> {message}")

    # -- subprocesses ------------------------------------------------------
    def _exec(
        self,
        argv: Sequence[str],
        *,
        cwd: Path | None = None,
        capture_stdout: bool = False,
        stdout_target: object | None = None,
        stderr_null: bool = False,
    ) -> tuple[int, str]:
        sys.stdout.flush()
        sys.stderr.flush()
        stdout = subprocess.PIPE if capture_stdout else stdout_target
        stderr = subprocess.DEVNULL if stderr_null else None
        try:
            proc = subprocess.Popen(
                [str(arg) for arg in argv],
                cwd=str(cwd or self.backend_dir),
                env=self.env,
                stdout=stdout,
                stderr=stderr,
            )
        except FileNotFoundError:
            return 127, ""
        except OSError:
            return 127, ""
        self._active_proc = proc
        try:
            if capture_stdout:
                out, _ = proc.communicate()
                text = out.decode("utf-8", errors="replace") if out else ""
                return self._normalize_returncode(proc.returncode), text
            proc.wait()
            return self._normalize_returncode(proc.returncode), ""
        except BaseException:
            # Block recovery up front: a repeated signal interrupting the
            # cleanup below must not leave a live child behind while the
            # self-restore resets its volume.
            self._restore_blocked = True
            if self._stop_canceled_child(proc):
                self._restore_blocked = False
            raise
        finally:
            self._active_proc = None

    @staticmethod
    def _normalize_returncode(code: int) -> int:
        """Map POSIX negative signal return codes to 128 + signo."""
        if code < 0:
            return 128 + (-code)
        return code

    @staticmethod
    def _stop_canceled_child(proc: subprocess.Popen[bytes]) -> bool:
        """Terminate, escalate and reap a child canceled by a signal."""
        if proc.poll() is not None:
            return True
        try:
            proc.terminate()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
            return True
        except subprocess.TimeoutExpired:
            pass
        try:
            proc.kill()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
            return True
        except subprocess.TimeoutExpired:
            return proc.poll() is not None

    def _compose_argv(self, args: Sequence[str]) -> list[str]:
        return ["docker", "compose", "-f", str(self.compose_file), *args]

    def _run_binary(self, args: Sequence[str]) -> int:
        seam = self.env.get("RESET_DEV_DATA_BIN", "")
        if seam:
            try:
                prefix = shlex.split(seam)
            except ValueError:
                prefix = [seam]
            argv = [*prefix, *args]
        else:
            argv = [
                "cargo",
                "run",
                "--quiet",
                "-p",
                "api",
                "--bin",
                "reset-dev-data",
                "--",
                *args,
            ]
        status, _ = self._exec(argv, cwd=self.backend_dir)
        return status

    # -- environment files -------------------------------------------------
    def _load_env(self) -> None:
        for name in (".env.local", ".env.dev-ai.local", ".env.dev-vault.local"):
            env_file = self.backend_dir / name
            if not env_file.is_file():
                continue
            try:
                values = parse_env_file(
                    env_file,
                    allow_export=True,
                    allow_single_quotes=True,
                    strict_read=True,
                )
            except (OSError, UnicodeError) as exc:
                self.die(f"could not read {env_file}: {exc}")
            # `source` in the shell wrapper replaces earlier values; preserve
            # that behavior for the documented dev env files.
            apply_env_values(self.env, values, override=True)
        if not self.env.get("DATABASE_URL"):
            self.die(
                "DATABASE_URL is required (set it or provide backend/.env.local)"
            )
        if not self.env.get("SIERRADB_URL"):
            self.die(
                "SIERRADB_URL is required (set it or provide backend/.env.local)"
            )

    # -- docker / network guards ------------------------------------------
    def _require_local_docker(self) -> None:
        status, out = self._exec(
            ["docker", "context", "show"],
            capture_stdout=True,
            stderr_null=True,
        )
        context = out.strip() if status == 0 else ""
        if not context:
            context = "default"
        if context not in ("default", "desktop-linux", "colima", "orbstack"):
            self.die(
                f"docker context '{context}' is not a local context — refusing "
                "to reset a remote stack"
            )
        docker_host = self.env.get("DOCKER_HOST", "")
        if docker_host and not docker_host.startswith("unix://"):
            self.die(
                f"DOCKER_HOST='{docker_host}' is not a local unix socket — "
                "refusing to reset a remote stack"
            )
        status, out = self._exec(
            [
                "docker",
                "context",
                "inspect",
                context,
                "--format",
                "{{.Endpoints.docker.Host}}",
            ],
            capture_stdout=True,
            stderr_null=True,
        )
        endpoint = out.strip() if status == 0 else ""
        if not endpoint:
            self.die(f"could not resolve the docker endpoint of context '{context}'")
        if not endpoint.startswith("unix://"):
            self.die(
                f"docker endpoint '{endpoint}' is not a local unix socket — "
                "refusing to reset a remote stack"
            )

    def _sierradb_volume(self) -> str:
        status, out = self._exec(
            self._compose_argv(["ps", "-q", SIERRADB_SERVICE]),
            capture_stdout=True,
            stderr_null=True,
        )
        container = out.strip() if status == 0 else ""
        volume = ""
        if container:
            inspect_format = (
                "{{range .Mounts}}{{if eq .Destination "
                f"\"{SIERRADB_DATA_DIR}\"}}{{{{.Name}}}}{{{{end}}}}{{{{end}}}}"
            )
            status, out = self._exec(
                ["docker", "inspect", "-f", inspect_format, container],
                capture_stdout=True,
                stderr_null=True,
            )
            volume = out.strip() if status == 0 else ""
        return volume or SIERRADB_VOLUME_FALLBACK

    def _api_is_running(self) -> bool:
        status, _ = self._exec(
            [
                "curl",
                "-fsS",
                "-o",
                "/dev/null",
                "--max-time",
                "2",
                self.api_health_url,
            ],
            stdout_target=subprocess.DEVNULL,
            stderr_null=True,
        )
        return status == 0

    def _wait_for_tcp(self, host: str, port: str) -> bool:
        try:
            port_number = int(port)
        except ValueError:
            return False
        for attempt in range(60):
            try:
                with socket.create_connection((host, port_number), timeout=1.0):
                    return True
            except OSError:
                if attempt == 59:
                    return False
                time.sleep(1)
        return False

    def _event_store_host_port(self) -> tuple[str, str]:
        url = self.env.get("SIERRADB_URL", "")
        if "://" in url:
            url = url.split("://", 1)[1]
        url = url.split("/", 1)[0]
        if "@" in url:
            url = url.rsplit("@", 1)[1]
        if url.startswith("["):
            host = url[1:].split("]", 1)[0]
            rest = url.split("]", 1)[1] if "]" in url else ""
            port = rest[1:] if rest.startswith(":") else rest
        else:
            if ":" in url:
                host = url.split(":", 1)[0]
                port = url.rsplit(":", 1)[1]
            else:
                host = url
                port = ""
        return host, port or "9090"

    def _require_stack_running(self) -> None:
        status, _ = self._exec(
            self._compose_argv(
                ["up", "-d", POSTGRES_SERVICE, SIERRADB_SERVICE]
            ),
            stdout_target=subprocess.DEVNULL,
        )
        if status != 0:
            raise ExitStatus(status)
        host, port = self._event_store_host_port()
        if not self._wait_for_tcp(host, port):
            self.die(f"SierraDB is not accepting connections at {host}:{port}")
        status, _ = self._exec(
            self._compose_argv(
                [
                    "exec",
                    "-T",
                    POSTGRES_SERVICE,
                    "pg_isready",
                    "-U",
                    self.postgres_user,
                    "-d",
                    self.postgres_db,
                ]
            ),
            stdout_target=subprocess.DEVNULL,
            stderr_null=True,
        )
        if status != 0:
            self.die("Postgres is not ready")

    def _require_api_stopped(self) -> None:
        if self._api_is_running():
            self.die(
                f"the API is still running ({self.api_health_url} answers) — "
                "stop it first: the projectors must not write during a reset"
            )

    # -- keep-list summary / backup helpers --------------------------------
    def _summarize_keep_list(self, keep_list: str) -> None:
        path = Path(keep_list)
        if not path.is_absolute():
            path = self.backend_dir / path
        if not path.is_file():
            return
        print(f"==> keep-list events (what the replay must put back): {keep_list}")
        order: list[str] = []
        counts: dict[str, int] = {}
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return
        for line in text.splitlines():
            if '"category":' in line and '"' in line:
                match = re.search(r'"category": *"([^"]+)"', line)
                if match:
                    category = match.group(1)
                    if category not in counts:
                        counts[category] = 0
                        order.append(category)
                continue
            if '"event_name"' in line:
                target = order[-1] if order else None
                if target is not None:
                    counts[target] = counts.get(target, 0) + 1
        total = 0
        for category in order:
            count = counts.get(category, 0)
            print(f"  keep {category:<14} {count} event(s)")
            total += count
        if not order:
            print(
                "  (no keep-list streams: the configuration projections are empty)"
            )
        print(f"  {'':<19} {total} event(s) in total")
        if total == 0 and order:
            print(
                "  WARNING: this export carries NO events — the replay would "
                "restore nothing"
            )

    def _resolve_backup_dir(self, args: Sequence[str]) -> str:
        directory = ""
        previous = ""
        for arg in args:
            if previous == "--backup-dir":
                directory = arg
            previous = arg
        if directory:
            return directory
        pattern = str(self.backend_dir / "backups" / "reset-*")
        matches = [path for path in glob.glob(pattern) if os.path.exists(path)]
        if not matches:
            self.die("no backups/reset-* directory found — pass --backup-dir")
        latest = max(matches, key=lambda path: os.path.getmtime(path))
        return latest

    def _backup_postgres(self, backup_dir: str) -> None:
        directory = Path(backup_dir)
        if not directory.is_absolute():
            directory = self.backend_dir / directory
        directory.mkdir(parents=True, exist_ok=True)
        self.log(f"pg_dump → {backup_dir}/postgres.dump")
        target = directory / "postgres.dump"
        try:
            with open(target, "wb") as handle:
                status, _ = self._exec(
                    self._compose_argv(
                        [
                            "exec",
                            "-T",
                            POSTGRES_SERVICE,
                            "pg_dump",
                            "-U",
                            self.postgres_user,
                            self.postgres_db,
                        ]
                    ),
                    stdout_target=handle,
                )
        except OSError:
            self.die(f"could not write {target}")
            return
        if status != 0:
            raise ExitStatus(status)

    def _backup_event_store(self, backup_dir: str, volume: str) -> None:
        directory = Path(backup_dir)
        if not directory.is_absolute():
            directory = self.backend_dir / directory
        directory.mkdir(parents=True, exist_ok=True)
        self.log(f"SierraDB volume {volume} → {backup_dir}/sierradb-data.tgz")
        status, _ = self._exec(
            [
                "docker",
                "run",
                "--rm",
                "-v",
                f"{volume}:/data:ro",
                "-v",
                f"{backup_dir}:/backup",
                "alpine:3.20",
                "tar",
                "czf",
                "/backup/sierradb-data.tgz",
                "-C",
                "/data",
                ".",
            ]
        )
        if status != 0:
            raise ExitStatus(status)

    def _volume_users(self, volume: str) -> str:
        status, out = self._exec(
            [
                "docker",
                "ps",
                "-a",
                "--filter",
                f"volume={volume}",
                "--format",
                "{{.Names}} ({{.Status}})",
            ],
            capture_stdout=True,
            stderr_null=True,
        )
        if status != 0:
            return ""
        lines = [line for line in out.splitlines() if line]
        return ", ".join(lines)

    def _reset_event_store(self, volume: str) -> None:
        self.log(f"stopping {SIERRADB_SERVICE}")
        status, _ = self._exec(self._compose_argv(["stop", SIERRADB_SERVICE]))
        if status != 0:
            raise ExitStatus(status)

        self.log(
            f"removing the stopped {SIERRADB_SERVICE} container (it still "
            "references the volume)"
        )
        self._exec(
            self._compose_argv(["rm", "-f", SIERRADB_SERVICE]),
            stdout_target=subprocess.DEVNULL,
            stderr_null=True,
        )

        users = self._volume_users(volume)
        if users:
            self.die(
                f"volume {volume} is still referenced by: {users} - remove "
                "those containers first"
            )

        status, _ = self._exec(
            ["docker", "volume", "inspect", volume],
            stdout_target=subprocess.DEVNULL,
            stderr_null=True,
        )
        if status == 0:
            self.log(
                f"removing volume {volume} (SierraDB 0.3.1 cannot delete events)"
            )
            status, _ = self._exec(
                ["docker", "volume", "rm", volume],
                stdout_target=subprocess.DEVNULL,
            )
            if status != 0:
                self.die(
                    f"could not remove volume {volume} (referenced by: "
                    f"{self._volume_users(volume)})"
                )
        else:
            self.log(f"volume {volume} is already gone")

        self.log(
            f"starting {SIERRADB_SERVICE} (compose recreates the volume)"
        )
        status, _ = self._exec(
            self._compose_argv(["up", "-d", SIERRADB_SERVICE])
        )
        if status != 0:
            raise ExitStatus(status)

        running = False
        for attempt in range(30):
            status, out = self._exec(
                self._compose_argv(
                    ["ps", "--status", "running", "-q", SIERRADB_SERVICE]
                ),
                capture_stdout=True,
            )
            if status == 0 and out.strip():
                running = True
                break
            if attempt != 29:
                time.sleep(1)
        if not running:
            self.die(f"{SIERRADB_SERVICE} did not come back up")

        host, port = self._event_store_host_port()
        if not self._wait_for_tcp(host, port):
            self.die(
                f"SierraDB is not accepting connections at {host}:{port} after "
                "the volume reset"
            )

    # -- API post-conditions ----------------------------------------------
    @staticmethod
    def _read_text(path: Path) -> str:
        try:
            return path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return ""

    def _check_api_postconditions(self) -> None:
        if not self._api_is_running():
            self.die(
                f"API not reachable at {self.api_health_url} — start it before "
                "running verify"
            )
        self.tmpdir = tempfile.mkdtemp()
        try:
            tmp = Path(self.tmpdir)
            self.log(f"GET {self.health_url}")
            status, out = self._exec(
                [
                    "curl",
                    "-s",
                    "-o",
                    str(tmp / "health.json"),
                    "-w",
                    "%{http_code}",
                    "--max-time",
                    "5",
                    self.health_url,
                ],
                capture_stdout=True,
                stderr_null=True,
            )
            code = out.strip() if status == 0 else "000"
            body = self._read_text(tmp / "health.json")
            if code != "200":
                self.die(f"health answered {code}: {body}")
            if '"status":"Healthy"' not in body and '"status":"healthy"' not in body:
                self.die(f"health is not green: {body}")

            self.log(f"GET {self.projector_health_url}")
            status, out = self._exec(
                [
                    "curl",
                    "-s",
                    "-o",
                    str(tmp / "projector-health.json"),
                    "-w",
                    "%{http_code}",
                    "--max-time",
                    "5",
                    self.projector_health_url,
                ],
                capture_stdout=True,
                stderr_null=True,
            )
            code = out.strip() if status == 0 else "000"
            projector_body = self._read_text(tmp / "projector-health.json")
            if code.startswith("2"):
                print(projector_body.rstrip("\n"))
                dead_letter_match = re.search(
                    r'"dead_letter_count":[ \t]*([0-9]+)', projector_body
                )
                dead_letters = (
                    dead_letter_match.group(1) if dead_letter_match else "0"
                )
                if dead_letters != "0":
                    self.die(
                        f"projector health reports {dead_letters} dead-lettered "
                        "event(s) — the reset left poison state"
                    )
                if re.search(r'"checkpoints":\[[ \t]*\{', projector_body) is None:
                    self.die(
                        "projector health reports no checkpoint progress — the "
                        "projectors have not caught up"
                    )
            elif code == "403":
                self.die(
                    "projector health is authz-gated for this user (403) — set "
                    "OPS_ADMIN_SUBS=<sub>, restart the API and re-run verify "
                    "(the postcondition cannot be asserted otherwise)"
                )
            elif code == "000":
                self.die(
                    "projector health endpoint did not answer "
                    f"({self.projector_health_url})"
                )
            else:
                self.die(
                    f"projector health answered {code}: {projector_body}"
                )
        finally:
            self._cleanup_tmpdir()

    # -- commands ----------------------------------------------------------
    def _cmd_plan(self, args: Sequence[str]) -> int:
        level = "imports"
        index = 0
        while index < len(args):
            arg = args[index]
            if arg == "--level":
                if index + 1 >= len(args):
                    self.die("--level requires a value")
                level = args[index + 1]
                index += 2
                continue
            self.die(f"unknown argument for plan: {arg}")
        self._load_env()
        phase = "export" if level == "business" else "all"
        return self._run_binary(
            ["--level", level, "--phase", phase, "--dry-run", "--env", "dev"]
        )

    def _cmd_imports(self, args: Sequence[str]) -> int:
        return self._run_binary(["--level", "imports", "--env", "dev", *args])

    def _cmd_verify(self, args: Sequence[str]) -> int:
        status = self._run_binary(
            ["--level", "business", "--phase", "verify", "--env", "dev", "--yes", *args]
        )
        if status != 0:
            return status
        self._check_api_postconditions()
        return 0

    def _cmd_business(self, args: Sequence[str]) -> int:
        assume_yes = False
        backup = True
        skip_volume_reset = False
        allow_empty_keep_list = False
        payload_purge_args: list[str] = []
        passthrough: list[str] = []
        index = 0
        while index < len(args):
            arg = args[index]
            if arg == "--yes":
                assume_yes = True
                passthrough.append(arg)
                index += 1
            elif arg == "--no-backup":
                backup = False
                passthrough.append(arg)
                index += 1
            elif arg == "--skip-volume-reset":
                skip_volume_reset = True
                index += 1
            elif arg == "--skip-payload-purge":
                payload_purge_args.append(arg)
                index += 1
            elif arg == "--allow-empty-keep-list":
                allow_empty_keep_list = True
                passthrough.append(arg)
                index += 1
            elif arg == "--backup-dir":
                if index + 1 >= len(args):
                    self.die("--backup-dir requires a path")
                passthrough.extend([arg, args[index + 1]])
                index += 2
            else:
                self.die(f"unknown argument for business: {arg}")

        self._load_env()
        self._require_local_docker()
        self._require_api_stopped()
        self._require_stack_running()

        if not assume_yes:
            database_url = self.env.get("DATABASE_URL", "")
            print(
                "This wipes ALL business data of "
                f"{database_url.split('?', 1)[0]} and drops the SierraDB volume."
            )
            print(
                "Configuration (ai_config, settings, membership) is exported "
                "and replayed."
            )
            typed_prompt = "business"
            if allow_empty_keep_list:
                print(
                    "--allow-empty-keep-list: the export is ALLOWED to carry no "
                    "events, so the"
                )
                print(
                    "replay may restore nothing at all. Type the stricter phrase "
                    "to proceed."
                )
                typed_prompt = "business-empty"
            print(
                f'Type "{typed_prompt}" to continue: ',
                end="",
                file=sys.stderr,
                flush=True,
            )
            line = sys.stdin.readline()
            typed = line.strip()
            if typed != typed_prompt:
                self.die("aborted")
            passthrough.append("--yes")

        volume = self._sierradb_volume()

        self.log("phase export (API stopped, keep-list captured)")
        status = self._run_binary(
            ["--level", "business", "--phase", "export", "--env", "dev", *passthrough]
        )
        if status != 0:
            raise ExitStatus(status)

        backup_dir = self._resolve_backup_dir(passthrough)
        if backup:
            self._backup_postgres(backup_dir)
            self._backup_event_store(backup_dir, volume)
        else:
            self.log("--no-backup: skipping pg_dump and the volume tarball")

        self._summarize_keep_list(f"{backup_dir}/keep-list.json")

        if skip_volume_reset:
            self.log("--skip-volume-reset: keeping the existing event store")
        else:
            self.restore_armed = True
            self.restore_volume = volume
            self.restore_backup_dir = backup_dir
            self._reset_event_store(volume)

        self.log(
            "phase wipe (read model + business buckets; event store must be empty)"
        )
        status = self._run_binary(
            [
                "--level",
                "business",
                "--phase",
                "wipe",
                "--env",
                "dev",
                "--backup-dir",
                backup_dir,
                "--yes",
                *payload_purge_args,
            ]
        )
        if status != 0:
            raise ExitStatus(status)

        self.log("phase replay (keep-list back into the fresh event store)")
        status = self._run_binary(
            [
                "--level",
                "business",
                "--phase",
                "replay",
                "--env",
                "dev",
                "--backup-dir",
                backup_dir,
                "--yes",
            ]
        )
        if status != 0:
            raise ExitStatus(status)

        self.restore_armed = False

        print()
        print("==> next steps")
        print(
            f"  1. start the API:      (cd {self.backend_dir} && set -a && source "
            ".env.local && set +a && cargo run -p api)"
        )
        print(
            "  2. wait for /v1/health, then (from the repo root):  "
            f"task dev:reset -- verify --backup-dir {shlex.quote(backup_dir)}"
        )
        print(
            "  3. re-upload a previously imported document — it must answer 202 "
            "with a NEW job id"
        )
        return 0

    # -- destructive-window self-restore (issue #810) ----------------------
    def _restore_on_failure(self, status: int) -> int:
        if not self.restore_armed or status == 0:
            return status
        # Disarm first: a failure inside the restore must not restart it.
        self.restore_armed = False
        if self._restore_blocked:
            print(
                "\n==> the destructive window failed (exit "
                f"{status}) — automatic restore cannot start because the "
                "canceled phase did not stop",
                file=sys.stderr,
            )
            print(
                "reset-dev-data: the event store may be EMPTY — recover "
                f"{self.restore_backup_dir}/keep-list.json manually.",
                file=sys.stderr,
            )
            return status
        print(
            "\n==> the destructive window failed (exit "
            f"{status}) — restoring the keep-list",
            file=sys.stderr,
        )
        restored = False
        try:
            self._reset_event_store(self.restore_volume)
            replay_status = self._run_binary(
                [
                    "--level",
                    "business",
                    "--phase",
                    "replay",
                    "--env",
                    "dev",
                    "--backup-dir",
                    self.restore_backup_dir,
                    "--yes",
                ]
            )
            restored = replay_status == 0
        except ResetDie as exc:
            print(f"reset-dev-data: {exc.message}", file=sys.stderr)
            restored = False
        except Exception:
            restored = False
        if restored:
            print(
                "reset-dev-data: the keep-list was replayed into a fresh event "
                "store.",
                file=sys.stderr,
            )
            print(
                "reset-dev-data: the reset did NOT complete — fix the cause and "
                "re-run the script",
                file=sys.stderr,
            )
            print(
                "reset-dev-data: (or `business --skip-volume-reset` for the "
                "wipe/replay half).",
                file=sys.stderr,
            )
        else:
            print(
                "reset-dev-data: AUTOMATIC RESTORE FAILED — the event store may "
                "be EMPTY.",
                file=sys.stderr,
            )
            print(
                "reset-dev-data: recovery: drop the volume and replay "
                f"{self.restore_backup_dir}/keep-list.json by hand (from "
                "backend/):",
                file=sys.stderr,
            )
            print(
                f"  docker compose -f {self.compose_file} stop {SIERRADB_SERVICE} "
                f"&& docker volume rm {self.restore_volume}",
                file=sys.stderr,
            )
            print(
                f"  docker compose -f {self.compose_file} up -d {SIERRADB_SERVICE}",
                file=sys.stderr,
            )
            print(
                "  (set -a; . ./.env.local; set +a; \\",
                file=sys.stderr,
            )
            print(
                "   cargo run --quiet -p api --bin reset-dev-data -- \\",
                file=sys.stderr,
            )
            print(
                "     --level business --phase replay --env dev --yes "
                f"--backup-dir {self.restore_backup_dir})",
                file=sys.stderr,
            )
        return status

    # -- dispatch ----------------------------------------------------------
    def _usage(self) -> None:
        sys.stdout.write(USAGE)

    def _dispatch(self, args: Sequence[str]) -> int:
        command = args[0] if args else ""
        rest = list(args[1:]) if args else []
        if command == "plan":
            return self._cmd_plan(rest)
        if command == "imports":
            self._load_env()
            return self._cmd_imports(rest)
        if command == "business":
            return self._cmd_business(rest)
        if command == "verify":
            self._load_env()
            return self._cmd_verify(rest)
        if command in ("-h", "--help", "help", ""):
            self._usage()
            return 0
        self.die(
            f"unknown command '{command}' (expected plan|imports|business|verify)"
        )

    def run(self, args: Sequence[str]) -> int:
        def handle_signal(signum: int, _frame: object) -> None:
            raise SignalExit(signum)

        previous_handlers: dict[int, object] = {}
        for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            try:
                previous_handlers[signum] = signal.signal(signum, handle_signal)
            except (ValueError, OSError):
                pass

        status = 0
        try:
            status = self._dispatch(args)
        except ResetDie as exc:
            print(f"reset-dev-data: {exc.message}", file=sys.stderr)
            status = 1
        except ExitStatus as exc:
            status = exc.status
        except SignalExit as exc:
            status = 128 + exc.signum
        except KeyboardInterrupt:
            status = 130
        except Exception as exc:  # keep the restore guard effective on bugs
            print(f"reset-dev-data: unexpected error: {exc}", file=sys.stderr)
            status = 1
        finally:
            for signum, handler in previous_handlers.items():
                try:
                    signal.signal(signum, handler)  # type: ignore[arg-type]
                except (ValueError, OSError, TypeError):
                    pass
        if status != 0 and self.restore_armed:
            status = self._restore_on_failure(status)
        return status


def run(args: Sequence[str], repo_root: Path) -> int:
    return ResetRunner(repo_root).run(args)
