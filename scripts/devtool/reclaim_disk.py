# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool reclaim-disk`` — reviewable dev-machine disk hygiene.

Python replacement for ``backend/scripts/reclaim-disk.sh`` (AGENTS.md §8,
issue #631). Reports ``target/``/backups/docker usage by default; only
``--apply`` deletes anything, via ``cargo sweep`` (and optionally
``docker container prune -f``). Never prunes Docker volumes.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import time
from typing import Sequence

USAGE = """Usage: devtool reclaim-disk [options]

Dev-machine disk hygiene (issue #631). The default is a dry run / report only:
nothing is deleted without `--apply`.

  (default) / --report / --dry-run   report only (default): target/, backups/, docker
  --apply                            sweep artifacts older than 30 days
  -t, --days N                       age window in days (default: 30)
  --maxsize SIZE                     hard ceiling instead of an age window (e.g. 200GB)
  --with-docker                      report docker footprint; prune stopped containers only with --apply
  -h, --help                         show this help

`cargo sweep` (cargo-sweep) does the actual work:
  cargo install cargo-sweep --locked --version 0.8.0

Without it this command still reports the sizes and says what it would do;
`--apply` fails so a wrapper cannot mistake "not installed" for "nothing to do".
"""


class ReclaimDiskRunner:
    def __init__(self, repo_root: Path) -> None:
        self.backend_dir = (repo_root / "backend").resolve()
        self.cwd = os.getcwd()
        raw_target = os.environ.get("CARGO_TARGET_DIR") or str(
            self.backend_dir / "target"
        )
        self.target_dir = (
            raw_target
            if raw_target.startswith("/")
            else self.cwd + "/" + raw_target
        )
        raw_warn = os.environ.get("CONTAINER_WARN_GB") or "20"
        try:
            self.warn_gb = int(raw_warn)
        except ValueError:
            self.warn_gb = 20
        self.apply = False
        self.days = "30"
        self.maxsize = ""
        self.with_docker = False
        self.env = dict(os.environ)

    @staticmethod
    def _die(message: str) -> int:
        print(f"reclaim-disk: {message}", file=sys.stderr)
        return 1

    @staticmethod
    def _log(message: str) -> None:
        print(f"==> {message}")

    def _subprocess(
        self,
        argv: Sequence[str],
        *,
        cwd: str | None = None,
        capture: bool = False,
        stdout_devnull: bool = False,
        stderr_devnull: bool = False,
        env: dict[str, str] | None = None,
    ) -> tuple[int, str]:
        try:
            result = subprocess.run(
                [str(arg) for arg in argv],
                cwd=cwd,
                env=env or self.env,
                stdout=(
                    subprocess.PIPE
                    if capture
                    else (subprocess.DEVNULL if stdout_devnull else None)
                ),
                stderr=subprocess.DEVNULL if stderr_devnull else None,
                check=False,
            )
        except FileNotFoundError:
            return 127, ""
        except OSError:
            return 126, ""
        out = (result.stdout or b"").decode("utf-8", errors="replace") if capture else ""
        return int(result.returncode), out

    def _size_of(self, path: str) -> str:
        if not os.path.exists(path):
            return "0 B"
        _, out = self._subprocess(
            ["du", "-sh", path], capture=True, stderr_devnull=True
        )
        line = out.strip()
        return line.split("\t", 1)[0] if line else ""

    def _file_count(self, path: str) -> int:
        count = 0
        for root, dirs, names in os.walk(path):
            for name in names:
                full = os.path.join(root, name)
                if os.path.isfile(full) and not os.path.islink(full):
                    count += 1
        return count

    def _report_target(self) -> None:
        print(f"\ntarget/ ({self.target_dir})")
        if not os.path.isdir(self.target_dir):
            print("  (absent — nothing to reclaim)")
            return
        print(f"  {'total':<34} {self._size_of(self.target_dir):>8}")
        print(
            f"  {'debug/deps':<34} "
            f"{self._size_of(os.path.join(self.target_dir, 'debug/deps')):>8}"
        )
        print(
            f"  {'debug/incremental':<34} "
            f"{self._size_of(os.path.join(self.target_dir, 'debug/incremental')):>8}"
        )
        print(
            f"  {'debug/build':<34} "
            f"{self._size_of(os.path.join(self.target_dir, 'debug/build')):>8}"
        )
        print(f"  {'files':<34} {self._file_count(self.target_dir):>8}")
        if os.path.isdir(os.path.join(self.target_dir, "debug/incremental")):
            print(
                "  note: incremental caches are the main grower; "
                "`CARGO_INCREMENTAL=0` skips them for one-off runs."
            )

    def _report_backups(self) -> None:
        backups = str(self.backend_dir / "backups")
        if not os.path.isdir(backups):
            return
        count = 0
        try:
            for name in os.listdir(backups):
                if name.startswith("reset-") and os.path.isdir(
                    os.path.join(backups, name)
                ):
                    count += 1
        except OSError:
            count = 0
        print(
            f"\ndev-reset backups/  {self._size_of(backups):>8}  "
            f"({count} dirs; keep the newest before deleting)"
        )

    @staticmethod
    def _gigabytes_of(size: str) -> str:
        match = re.match(r"^([0-9.]+)(kB|MB|GB|TB|B)", size)
        if not match:
            return ""
        try:
            value = float(match.group(1))
        except ValueError:
            return ""
        unit = match.group(2)
        if unit == "TB":
            value *= 1024
        elif unit == "MB":
            value /= 1024
        elif unit == "kB":
            value /= 1048576
        elif unit == "B":
            value = 0
        return str(int(value))

    def _report_docker(self) -> None:
        if shutil.which("docker", path=self.env.get("PATH", "")) is None:
            return
        status, _ = self._subprocess(
            ["docker", "info"],
            stdout_devnull=True,
            stderr_devnull=True,
        )
        if status != 0:
            print("\ndocker: daemon not reachable (skipped)")
            return
        print("\ndocker")
        _, df_out = self._subprocess(
            [
                "docker",
                "system",
                "df",
                "--format",
                "{{.Type}}\t{{.Size}}\t{{.Reclaimable}}",
            ],
            capture=True,
            stderr_devnull=True,
        )
        for line in df_out.splitlines():
            parts = line.split("\t")
            if not parts or line == "":
                continue
            type_ = parts[0] if len(parts) > 0 else ""
            size = parts[1] if len(parts) > 1 else ""
            reclaimable = parts[2] if len(parts) > 2 else ""
            print(f"  {type_:<12} {size:<10} reclaimable: {reclaimable}")

        _, ps_out = self._subprocess(
            [
                "docker",
                "ps",
                "-a",
                "--size",
                "--format",
                "{{.ID}}\t{{.Image}}\t{{.Status}}\t{{.Size}}",
            ],
            capture=True,
            stderr_devnull=True,
        )
        for line in ps_out.splitlines():
            if not line:
                continue
            parts = line.split("\t")
            container_id = parts[0] if len(parts) > 0 else ""
            image = parts[1] if len(parts) > 1 else ""
            status_text = parts[2] if len(parts) > 2 else ""
            size = parts[3] if len(parts) > 3 else ""
            gigabytes = self._gigabytes_of(size)
            if gigabytes and int(gigabytes) >= self.warn_gb:
                print(
                    f"  WARNING: container {container_id[:12]} ({image}, "
                    f"{status_text}) has a {size} writable layer — inspect and "
                    "`docker rm -f` it"
                )

        _, aq_out = self._subprocess(
            [
                "docker",
                "ps",
                "-aq",
                "--filter",
                "status=exited",
                "--filter",
                "status=created",
            ],
            capture=True,
            stderr_devnull=True,
        )
        stopped = len(aq_out.splitlines()) if aq_out else 0
        print(f"  {'stopped containers':<34} {stopped}")
        if self.with_docker:
            if self.apply:
                self._log("pruning stopped containers (testcontainers leftovers)")
                self._subprocess(
                    ["docker", "container", "prune", "-f"],
                    stdout_devnull=True,
                )
            else:
                self._log(
                    f"would prune {stopped} stopped container(s) "
                    "(docker container prune)"
                )
            print(
                "  note: docker volumes are NOT pruned here — the dev stack data "
                "lives in them."
            )
        elif stopped != 0:
            print("  pass --with-docker to prune stopped containers")

    def _sweep(self) -> int:
        if not os.path.isdir(self.target_dir):
            self._log("target/ is absent — nothing to sweep")
            return 0

        version_status, _ = self._subprocess(
            ["cargo", "sweep", "--version"],
            stdout_devnull=True,
            stderr_devnull=True,
        )
        if version_status != 0:
            print("")
            self._log(
                "cargo-sweep is not installed — no build artifacts were deleted"
            )
            if self.with_docker and self.apply:
                print(
                    "  (stopped containers were pruned above; the target/ "
                    "artifacts were left alone)"
                )
            print(
                "  install it with: cargo install cargo-sweep --locked "
                "--version 0.8.0"
            )
            print(
                "  (or compare against `cargo clean`, which removes ALL "
                "artifacts)"
            )
            return 1 if self.apply else 0

        sweep_args: list[str] = (
            ["--maxsize", self.maxsize]
            if self.maxsize
            else ["--time", self.days]
        )
        if not self.apply:
            sweep_args.append("--dry-run")

        _, version_out = self._subprocess(
            ["cargo", "sweep", "--version"],
            capture=True,
            stderr_devnull=True,
        )
        version = version_out.strip().split()[1] if len(
            version_out.strip().split()
        ) > 1 else ""
        self._log(
            f"cargo sweep {' '.join(sweep_args)} {self.backend_dir}  "
            f"(cargo-sweep {version})"
        )
        before = self._size_of(self.target_dir)
        sweep_env = dict(self.env)
        sweep_env["CARGO_TARGET_DIR"] = self.target_dir
        sweep_status, _ = self._subprocess(
            ["cargo", "sweep", *sweep_args, str(self.backend_dir)],
            cwd=str(self.backend_dir),
            env=sweep_env,
        )
        after = self._size_of(self.target_dir)
        print(f"  target/  {before} → {after}")
        if sweep_status != 0:
            print(
                f"  WARNING: cargo sweep exited {sweep_status} — the sweep did "
                "not complete",
                file=sys.stderr,
            )
        return sweep_status

    def _run(self, args: Sequence[str]) -> int:
        index = 0
        while index < len(args):
            arg = args[index]
            if arg == "--apply":
                self.apply = True
            elif arg in ("--report", "--dry-run"):
                self.apply = False
            elif arg in ("-t", "--days"):
                index += 1
                if index >= len(args) or args[index] == "":
                    return self._die("--days requires a number")
                self.days = args[index]
            elif arg == "--maxsize":
                index += 1
                if index >= len(args) or args[index] == "":
                    return self._die("--maxsize requires a size (e.g. 200GB)")
                self.maxsize = args[index]
            elif arg == "--with-docker":
                self.with_docker = True
            elif arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            else:
                return self._die(f"unknown argument {arg} (try --help)")
            index += 1

        if not re.fullmatch(r"[0-9]+", self.days):
            return self._die(
                f"--days must be a non-negative integer, got {self.days}"
            )

        label = "APPLY" if self.apply else "dry run — nothing is deleted"
        print(f"== breakdown-rs disk hygiene ({label})")
        self._report_target()
        self._report_backups()
        try:
            self._report_docker()
        except Exception:
            pass

        status = 0
        try:
            status = self._sweep()
        except Exception:
            status = 1

        if self.apply:
            self._log(
                "re-measure with: task dev:reclaim-disk  (incremental caches "
                "regrow with every build)"
            )

        print("\nIf the disk is still tight, the heavier options are:")
        print(
            "  cargo clean                        # remove ALL artifacts "
            "(a full rebuild follows)"
        )
        print(
            "  docker volume prune                # drops dev-stack data "
            "(postgres, sierradb) — deliberate only"
        )
        print(
            "  sudo btrfs balance start -musage=50 /   # metadata-chunk "
            "exhaustion on btrfs"
        )
        print(
            "See backend/.github/instructions/build-performance.instructions.md."
        )
        return status

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: Path) -> int:
    return ReclaimDiskRunner(repo_root).run(args)
