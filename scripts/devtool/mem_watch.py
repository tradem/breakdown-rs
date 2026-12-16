# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool mem-watch`` — backend memory profiler for a low-RAM dev machine."""

from __future__ import annotations

import csv
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
from datetime import datetime
from pathlib import Path
from typing import Sequence

from .envfile import apply_env_values, parse_env_file

ENV_FILES = (".env.local", ".env.dev-ai.local", ".env.dev-vault.local")
META_VARS = (
    "DATABASE_URL",
    "MIGRATOR_DATABASE_URL",
    "SIERRADB_URL",
    "VAULT_ADDR",
    "VAULT_APP_TOKEN_FILE",
    "S3_ENDPOINT",
    "S3_BUCKET",
    "BIND_ADDR",
    "OIDC_ISS",
    "DEV_AUTH_SUB",
    "AUTHZ_ENFORCE",
    "AI_IMPORT_ENABLED",
    "PHOTO_GC_ENABLED",
    "REQUIRE_IN_TRANSIT_TLS",
    "RUST_LOG",
)
USAGE = """\
Usage
  task dev:mem-watch --                     # build-free start (target/debug/api)
  task dev:mem-watch -- --build             # cargo build --bin api first
  task dev:mem-watch -- --release --build   # release binary
  task dev:mem-watch -- -- --features api/test-support   # args go to the API
  task dev:mem-watch -- --no-limits         # no MemoryHigh/MemoryMax
  task dev:mem-watch -- --swap-max 0        # hard net: no zram swap at all
  task dev:mem-watch -- --interval 2        # sample every 2 s (default 5)
  task dev:mem-watch -- --report            # evaluate the newest run
  task dev:mem-watch -- --report /tmp/api-mem-20261111-130000

Requirements:
  bash, systemd user session (`systemd-run --user`), cgroup v2
  with the memory controller (Linux >= 5.19 for memory.peak). Optional:
  heaptrack — for the *next* step, once `anon` is confirmed as the grower:
    heaptrack ./target/debug/api        # allocation call sites + peak

The sampler is fork-free so it never perturbs the measurement it is taking.

Typical session: start it, use the app against the backend, Ctrl-C, then
evaluate later with `--report` (nothing is lost when the analysis waits).
"""


class MemWatchError(Exception):
    pass


def _die(message: str) -> int:
    print(f"mem-watch: {message}", file=sys.stderr)
    return 1


def _warn(message: str) -> None:
    print(f"mem-watch: {message}", file=sys.stderr)


def _mib(value: float) -> str:
    return f"{value / 1048576:9.1f} MiB"


def _fmt_opt_suffix(ts: str, template: str = "  at {ts}") -> str:
    return template.format(ts=ts) if ts else ""


def summarize(directory: Path, binary: str) -> int:
    csv_path = directory / "mem.csv"
    if not csv_path.is_file():
        return _die(f"no mem.csv in {directory}")
    print(f"\n=== memory profile: {directory} ===")
    rows: list[list[str]] = []
    try:
        with csv_path.open(newline="", encoding="utf-8") as handle:
            reader = csv.reader(handle)
            for index, row in enumerate(reader):
                if index == 0:
                    continue
                if row:
                    rows.append(row)
    except OSError as exc:
        return _die(f"cannot read {csv_path}: {exc}")

    n = len(rows)
    if n == 0:
        print("  (no samples recorded)")
    else:
        ts = [r[0] for r in rows]
        el = [float(r[1] or 0) for r in rows]
        cur = [float(r[2] or 0) for r in rows]
        pk = [float(r[3] or 0) for r in rows]
        anon = [float(r[4] or 0) for r in rows]
        filev = [float(r[5] or 0) for r in rows]
        swap = [float(r[9] or 0) for r in rows]
        psi = [float(r[11] or 0) for r in rows]
        mcur = manon = mfile = mswap = mpsi = mpk = mfoot = 0.0
        mcur_ts = manon_ts = mswap_ts = mpsi_ts = mfoot_ts = ""
        evhigh = evmax = evoom = 0
        foot = [0.0] * n
        d = [0.0] * 6
        dts = [""] * 6
        dan = [0.0] * 6
        for i, r in enumerate(rows):
            try:
                evhigh = int(float(r[12] or 0))
                evmax = int(float(r[13] or 0))
                evoom = int(float(r[14] or 0))
            except (ValueError, IndexError):
                pass
            if cur[i] > mcur:
                mcur = cur[i]
                mcur_ts = ts[i]
            if anon[i] > manon:
                manon = anon[i]
                manon_ts = ts[i]
            if filev[i] > mfile:
                mfile = filev[i]
            if swap[i] > mswap:
                mswap = swap[i]
                mswap_ts = ts[i]
            if psi[i] > mpsi:
                mpsi = psi[i]
                mpsi_ts = ts[i]
            if pk[i] > mpk:
                mpk = pk[i]
            foot[i] = anon[i] + swap[i]
            if foot[i] > mfoot:
                mfoot = foot[i]
                mfoot_ts = ts[i]
            if i > 0:
                dcur = cur[i] - cur[i - 1]
                danon = anon[i] - anon[i - 1]
                if dcur < 0:
                    dcur = 0.0
                for j in range(1, 6):
                    if dcur <= 0:
                        break
                    if dcur > d[j]:
                        for k in range(5, j, -1):
                            d[k] = d[k - 1]
                            dts[k] = dts[k - 1]
                            dan[k] = dan[k - 1]
                        d[j] = dcur
                        dts[j] = ts[i]
                        dan[j] = danon
                        break
        print(
            f"  {'samples':<22} {n} over {el[-1] / 60:.1f} min "
            f"({ts[0]} .. {ts[-1]})"
        )
        print(f"  {'peak current':<22} {_mib(mcur)}  at {mcur_ts}")
        print(f"  {'peak anon (heap)':<22} {_mib(manon)}  at {manon_ts}")
        print(
            f"  {'peak anon+swap':<22} {_mib(mfoot)}  at {mfoot_ts}   "
            "<-- real footprint"
        )
        print(
            f"  {'peak file':<22} {_mib(mfile)}   (page cache: reclaimable)"
        )
        print(
            f"  {'peak swap':<22} {_mib(mswap)}"
            f"{_fmt_opt_suffix(mswap_ts)}"
        )
        print(f"  {'memory.peak':<22} {_mib(mpk)}   (kernel-counted)")
        print(
            f"  {'anon start -> end':<22} {_mib(anon[0])} -> {_mib(anon[-1])}"
            f"  ({(anon[-1] - anon[0]) / 1048576:+.1f} MiB)"
        )
        print(
            f"  {'max PSI full':<22} {mpsi:.2f}%{_fmt_opt_suffix(mpsi_ts)}"
        )
        print(
            f"  {'cgroup events':<22} high={evhigh} max={evmax} oom={evoom}"
        )
        print("\n  steepest jumps (per sample):")
        if d[1] <= 0:
            print("    (none - the footprint never grew between two samples)")
        for i in range(1, 6):
            if d[i] <= 0:
                break
            print(
                f"    +{_mib(d[i])}  at {dts[i]}  "
                f"(anon {dan[i] / 1048576:+.1f} MiB)"
            )
        print("\n  reading:")
        if evoom > 0 or evmax > 0:
            print(
                "    ! the cgroup was OOM-killed (MemoryMax) - the spike "
                "above is your culprit"
            )
        if mpsi > 50:
            print(
                f"    ! PSI full peaked at {mpsi:.0f}% - the cgroup was mostly "
                "stalled (throttle/reclaim), like the"
            )
            print(
                "      real oomd kills; on zram a MemoryMax without "
                "MemorySwapMax degrades into thrashing"
            )
        if foot[-1] - foot[0] > 134217728 or mfoot > 2147483648:
            print(
                f"    ! footprint (anon+swap) grew "
                f"{(foot[-1] - foot[0]) / 1048576:+.1f} MiB, peaked "
                f"{_mib(mfoot)} - real retention;"
            )
            print(f"      for call sites run: heaptrack {binary}")
        elif mfile > mfoot * 4:
            print(
                "    = file (page cache) dominates; nothing leaks, the "
                "cgroup is just caching"
            )
        elif mfoot < 268435456:
            print(
                "    = no leak visible: footprint (anon+swap) stayed below "
                "256 MiB"
            )
        else:
            print(
                "    = footprint is large but stable (no growth) - "
                "steady-state caches, not a leak"
            )

    api_log = directory / "api.log"
    if api_log.is_file() and api_log.stat().st_size > 0:
        try:
            log_lines = api_log.read_text(encoding="utf-8").splitlines()
        except OSError:
            log_lines = []
        if log_lines:
            first = log_lines[0].split("\t", 1)[0]
            last = log_lines[-1].split("\t", 1)[0]
            print(
                f"\n  backend log: {len(log_lines)} lines ({first} .. {last})"
            )
            print(f"  -> {api_log}")
    print(f"\n  raw data: {csv_path}")
    return 0


def _stamp() -> str:
    return datetime.now().strftime("%Y%m%d-%H%M%S")


def _iso_now() -> str:
    return datetime.now().astimezone().isoformat(timespec="seconds")


def _run(
    argv: Sequence[str],
    *,
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
    capture: bool = False,
    stdout_devnull: bool = False,
    stderr_devnull: bool = False,
    input_text: str | None = None,
) -> tuple[int, str]:
    try:
        result = subprocess.run(
            [str(a) for a in argv],
            cwd=str(cwd) if cwd else None,
            env=env,
            input=input_text,
            text=True,
            stdout=(
                subprocess.PIPE
                if capture
                else (subprocess.DEVNULL if stdout_devnull else None)
            ),
            stderr=subprocess.DEVNULL if stderr_devnull else None,
            check=False,
        )
    except (FileNotFoundError, OSError):
        return 127, ""
    return int(result.returncode), (result.stdout or "") if capture else ""


def _redact_url(value: str) -> str:
    return re.sub(r"(://[^:/@]*:)[^@]*@", r"\1***@", value)


class Watch:
    def __init__(self, repo_root: Path, opts: dict) -> None:
        self.repo_root = repo_root
        self.backend_dir = repo_root / "backend"
        self.opts = opts
        self.env = dict(os.environ)
        self.binary = opts["binary"]
        self.interval = opts["interval"]
        self.mem_high = opts["mem_high"]
        self.mem_max = opts["mem_max"]
        self.mem_swap_max = opts["swap_max"]
        self.use_limits = opts["use_limits"]
        self.release = opts["release"]
        self.do_build = opts["build"]
        self.load_env = opts["load_env"]
        self.outdir = opts["outdir"]
        self.unit = opts["unit"]
        self.api_args = opts["api_args"]
        self.finished = False
        self.sampler_stop = threading.Event()
        self.sampler_thread: threading.Thread | None = None
        self.log_thread: threading.Thread | None = None
        self.runner: subprocess.Popen[str] | None = None
        self.run_status = "?"
        self.interrupted = False

    def _sleep(self, seconds: float) -> None:
        try:
            subprocess.run(
                ["sleep", str(seconds)],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        except OSError:
            time.sleep(seconds)

    def build(self) -> int:
        if not self.do_build:
            return 0
        profile = "release" if self.release else "debug"
        print(f"==> cargo build --bin api ({profile})")
        argv = ["cargo", "build", "--bin", "api"]
        if self.release:
            argv.append("--release")
        status, _ = _run(argv, cwd=self.backend_dir, env=self.env)
        return status

    def load_environment(self) -> None:
        if not self.load_env:
            _warn("--no-env: expecting the environment to be exported by the caller")
            return
        for name in ENV_FILES:
            path = self.backend_dir / name
            if path.is_file():
                try:
                    values = parse_env_file(path, allow_export=True)
                    apply_env_values(self.env, values, override=False)
                except OSError:
                    pass
                print(f"==> env: + {name}")
            else:
                _warn(
                    f"env file missing, skipping: {name} (API falls back to "
                    "its defaults)"
                )

    def write_meta(self, csv_path: Path, start_iso: str, unit: str) -> None:
        outdir = self.outdir
        binary = self.binary
        try:
            mtime = datetime.fromtimestamp(binary.stat().st_mtime).isoformat(
                timespec="seconds"
            ) + f" ({binary.stat().st_size} bytes)"
        except OSError:
            mtime = "?"
        sys_ver = ""
        status, vout = _run(
            ["systemctl", "--version"], capture=True, stderr_devnull=True
        )
        if status == 0 and vout:
            parts = vout.split()
            sys_ver = parts[1] if len(parts) > 1 else ""
        git_rev = "?"
        status, gout = _run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=self.backend_dir,
            capture=True,
            stderr_devnull=True,
        )
        if status == 0:
            git_rev = gout.strip()
        status, _ = _run(
            ["git", "diff", "--quiet"],
            cwd=self.backend_dir,
            capture=True,
            stderr_devnull=True,
        )
        dirty = "" if status == 0 else " (dirty tree)"
        status, swap_out = _run(
            ["swapon", "--show=NAME,TYPE,SIZE", "--noheadings"],
            capture=True,
            stderr_devnull=True,
        )
        swap_dev = (
            " ".join(swap_out.split())
            if status == 0
            else "?"
        ) or "?"
        lines = [
            f"run dir      {outdir}",
            f"started      {start_iso}",
            f"binary       {binary}",
            f"binary mtime {mtime}",
            f"unit         {unit}.scope",
            f"interval     {self.interval}s",
        ]
        if self.use_limits:
            lines.append(
                "limits       MemoryHigh="
                f"{self.mem_high or '<none>'} MemoryMax={self.mem_max} "
                f"MemorySwapMax={self.mem_swap_max}"
            )
        else:
            lines.append("limits       none (--no-limits)")
        lines.append(
            f"kernel       {platform.release()} / systemd {sys_ver}"
        )
        cmd = binary + (" " + " ".join(self.api_args) if self.api_args else "")
        lines.append(f"cmd          {cmd}")
        lines.append(f"git          {git_rev}{dirty}")
        lines.append(f"swap device  {swap_dev}")
        lines.append("")
        lines.append("relevant env (secrets redacted):")
        for var in META_VARS:
            if not self.env.get(var):
                continue
            if re.search(r"TOKEN|SECRET|KEY|PASSWORD", var):
                lines.append(f"  {var}=<redacted>")
            elif "://" in self.env[var]:
                lines.append(f"  {var}={_redact_url(self.env[var])}")
            else:
                lines.append(f"  {var}={self.env[var]}")
        meta = self.outdir / "meta.txt"
        with meta.open("w", encoding="utf-8") as handle:
            handle.write("\n".join(lines) + "\n")

    def write_header(self, csv_path: Path) -> None:
        header = (
            "ts,elapsed_s,current,peak,anon,file,kernel,slab,sock,swap,"
            "psi_some10,psi_full10,ev_high,ev_max,ev_oom\n"
        )
        csv_path.write_text(header, encoding="utf-8")

    def sample_once(self, cgdir: Path, csv_path: Path, start_epoch: float) -> None:
        now = datetime.now().strftime("%Y-%m-%dT%H:%M:%S")
        elapsed = int(time.time() - start_epoch)
        anon = filev = kernel = slab = sock = swap = 0
        cur = peak = "0"
        psi_some = psi_full = "0"
        ev_high = ev_max = ev_oom = "0"
        d = cgdir
        try:
            for line in (d / "memory.stat").read_text().splitlines():
                fields = line.split()
                if len(fields) < 2:
                    continue
                k, v = fields[0], fields[1]
                if k in ("anon", "file", "kernel", "slab"):
                    if k == "anon":
                        anon = v
                    elif k == "file":
                        filev = v
                    elif k == "kernel":
                        kernel = v
                    else:
                        slab = v
                elif k == "sock":
                    sock = v
        except OSError:
            pass
        for name, target in (
            ("memory.current", "cur"),
            ("memory.peak", "peak"),
            ("memory.swap.current", "swap"),
        ):
            path = d / name
            if path.is_file():
                try:
                    val = path.read_text().strip()
                except OSError:
                    val = "0"
                if target == "cur":
                    cur = val
                elif target == "peak":
                    peak = val
                else:
                    swap = val
        pressure = d / "memory.pressure"
        if pressure.is_file():
            try:
                for line in pressure.read_text().splitlines():
                    fields = line.split()
                    if len(fields) < 2:
                        continue
                    k, rest = fields[0], line
                    if "avg10=" in rest:
                        val = rest.split("avg10=", 1)[1].split(" ", 1)[0]
                        if k == "some":
                            psi_some = val
                        elif k == "full":
                            psi_full = val
            except OSError:
                pass
        events = d / "memory.events"
        if events.is_file():
            try:
                for line in events.read_text().splitlines():
                    fields = line.split()
                    if len(fields) >= 2 and fields[0] in ("high", "max", "oom"):
                        if fields[0] == "high":
                            ev_high = fields[1]
                        elif fields[0] == "max":
                            ev_max = fields[1]
                        else:
                            ev_oom = fields[1]
            except OSError:
                pass
        with csv_path.open("a", encoding="utf-8") as handle:
            handle.write(
                f"{now},{elapsed},{cur or '0'},{peak or '0'},{anon},{filev},"
                f"{kernel},{slab},{sock},{swap or '0'},{psi_some},{psi_full},"
                f"{ev_high},{ev_max},{ev_oom}\n"
            )

    def _stamp_stream(self) -> None:
        assert self.runner is not None
        assert self.runner.stdout is not None
        apilog = self.outdir / "api.log"
        with apilog.open("a", encoding="utf-8") as out:
            for line in self.runner.stdout:
                stamped = datetime.now().strftime("%Y-%m-%dT%H:%M:%S") + "\t" + line
                out.write(stamped)
                out.flush()
                sys.stdout.write(stamped)
                sys.stdout.flush()

    def stop_scope(self, unit: str) -> None:
        status, _ = _run(
            ["systemctl", "--user", "is-active", "--quiet", f"{unit}.scope"],
            stdout_devnull=True,
            stderr_devnull=True,
        )
        if status == 0:
            _run(
                ["systemctl", "--user", "stop", f"{unit}.scope"],
                stdout_devnull=True,
                stderr_devnull=True,
            )
            _warn(f"stopped {unit}.scope")

    def cleanup(self, unit: str, start_iso: str) -> int:
        if self.finished:
            return 0
        self.finished = True
        self.sampler_stop.set()
        self.stop_scope(unit)
        if self.runner is not None and self.runner.poll() is None:
            try:
                self.runner.terminate()
            except OSError:
                pass
        if self.log_thread is not None:
            self.log_thread.join(timeout=5)
        meta = self.outdir / "meta.txt"
        try:
            with meta.open("a", encoding="utf-8") as handle:
                handle.write(f"\nfinished     {_iso_now()}\n")
                handle.write(f"exit status  {self.run_status}\n")
        except OSError:
            pass
        summary_path = self.outdir / "summary.txt"
        # Capture summarize output to both stdout and summary.txt.
        import contextlib
        import io

        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            summarize(self.outdir, self.binary)
        text = buffer.getvalue()
        try:
            summary_path.write_text(text.lstrip("\n"), encoding="utf-8")
        except OSError:
            pass
        sys.stdout.write(text)
        print("")
        print(
            f"==> evaluate again later:  task dev:mem-watch -- --report "
            f"{self.outdir}"
        )
        return 0

    def run(self) -> int:
        status = self.build()
        if status != 0:
            return status
        if not (self.binary.is_file() and os.access(self.binary, os.X_OK)):
            return _die(
                f"not executable: {self.binary}\n  build it first: task "
                "dev:mem-watch -- --build"
            )
        self.load_environment()
        stamp = _stamp()
        outdir = self.outdir or Path("/tmp") / f"api-mem-{stamp}"
        try:
            outdir.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            return _die(f"cannot create output directory {outdir}: {exc}")
        self.outdir = outdir.resolve()
        unit = self.unit or f"api-mem-{stamp}"
        if unit.endswith(".scope"):
            unit = unit[: -len(".scope")]
        csv_path = self.outdir / "mem.csv"
        self.write_meta(csv_path, _iso_now(), unit)
        self.write_header(csv_path)
        start_epoch = time.time()
        start_iso = _iso_now()
        scope_props = ["-p", "MemoryAccounting=yes"]
        if self.use_limits:
            if self.mem_high:
                scope_props += ["-p", f"MemoryHigh={self.mem_high}"]
            scope_props += [
                "-p",
                f"MemoryMax={self.mem_max}",
                "-p",
                f"MemorySwapMax={self.mem_swap_max}",
            ]
        print(f"==> starting {self.binary} in scope {unit}.scope")
        if self.use_limits:
            print(
                f"    limits: MemoryHigh={self.mem_high or '<none>'} "
                f"MemoryMax={self.mem_max} MemorySwapMax={self.mem_swap_max} "
                "(its own scope: a runaway dies there, never your terminal)"
            )
        print(f"    sampling every {self.interval}s -> {csv_path}")
        print("    Ctrl-C when done. Then use the app; evaluation can wait.")
        argv = [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            f"--unit={unit}",
            *scope_props,
            "--",
            str(self.binary),
            *self.api_args,
        ]
        cwd = self.backend_dir if self.load_env else Path.cwd()
        try:
            self.runner = subprocess.Popen(
                argv,
                cwd=str(cwd),
                env=self.env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
        except (FileNotFoundError, OSError) as exc:
            return _die(f"could not start systemd-run: {exc}")
        self.log_thread = threading.Thread(
            target=self._stamp_stream, daemon=True
        )
        self.log_thread.start()
        cgdir: Path | None = None
        for _ in range(50):
            status, cgpath = _run(
                [
                    "systemctl",
                    "--user",
                    "show",
                    "-p",
                    "ControlGroup",
                    "--value",
                    f"{unit}.scope",
                ],
                capture=True,
                stderr_devnull=True,
            )
            cgpath = cgpath.strip()
            if status == 0 and cgpath:
                candidate = Path("/sys/fs/cgroup" + cgpath)
                if candidate.is_dir():
                    cgdir = candidate
                    break
            self._sleep(0.1)
        if cgdir is None:
            _warn(
                f"could not resolve the cgroup of {unit}.scope - no samples "
                "will be taken"
            )
            _warn(
                "(the API keeps running; check 'systemd-run --user --scope' "
                "support)"
            )
        else:
            print(f"    cgroup: {str(cgdir)[len('/sys/fs/cgroup'):]}")
            sampler_cg = cgdir

            def sampler_loop() -> None:
                while not self.sampler_stop.is_set():
                    self.sample_once(sampler_cg, csv_path, start_epoch)
                    self._sleep(self.interval)

            self.sampler_thread = threading.Thread(
                target=sampler_loop, daemon=True
            )
            self.sampler_thread.start()

        old_int = signal.getsignal(signal.SIGINT)
        old_term = signal.getsignal(signal.SIGTERM)

        def interrupt(_signum, _frame):
            self.interrupted = True
            raise KeyboardInterrupt

        try:
            signal.signal(signal.SIGINT, interrupt)
            signal.signal(signal.SIGTERM, interrupt)
        except (ValueError, OSError):
            pass
        try:
            while True:
                try:
                    code = self.runner.wait()
                    break
                except KeyboardInterrupt:
                    if self.interrupted:
                        _warn(f"interrupted - stopping {unit}.scope")
                        self.run_status = "130"
                        return 130
                    raise
            self.run_status = str(code)
            return 0
        except KeyboardInterrupt:
            _warn(f"interrupted - stopping {unit}.scope")
            self.run_status = "130"
            return 130
        finally:
            self.cleanup(unit, start_iso)
            try:
                signal.signal(signal.SIGINT, old_int)
                signal.signal(signal.SIGTERM, old_term)
            except (ValueError, OSError):
                pass


def _parse(args: Sequence[str], backend_dir: Path, env: dict[str, str]):
    opts = {
        "interval": "5",
        "mem_high": "",
        "mem_max": "12G",
        "swap_max": "2G",
        "outdir": None,
        "unit": "",
        "binary": None,
        "release": False,
        "build": False,
        "use_limits": True,
        "load_env": True,
        "api_args": [],
    }
    mode = "watch"
    report_dir: Path | None = None
    i = 0
    while i < len(args):
        arg = args[i]
        if arg == "--interval":
            if i + 1 >= len(args):
                raise MemWatchError("--interval needs a value")
            opts["interval"] = args[i + 1]
            i += 2
        elif arg == "--mem-high":
            if i + 1 >= len(args):
                raise MemWatchError("--mem-high needs a value")
            opts["mem_high"] = args[i + 1]
            i += 2
        elif arg == "--mem-max":
            if i + 1 >= len(args):
                raise MemWatchError("--mem-max needs a value")
            opts["mem_max"] = args[i + 1]
            i += 2
        elif arg == "--swap-max":
            if i + 1 >= len(args):
                raise MemWatchError("--swap-max needs a value")
            opts["swap_max"] = args[i + 1]
            i += 2
        elif arg == "--out":
            if i + 1 >= len(args):
                raise MemWatchError("--out needs a directory")
            opts["outdir"] = Path(args[i + 1])
            i += 2
        elif arg == "--unit":
            if i + 1 >= len(args):
                raise MemWatchError("--unit needs a name")
            opts["unit"] = args[i + 1]
            i += 2
        elif arg == "--bin":
            if i + 1 >= len(args):
                raise MemWatchError("--bin needs a path")
            opts["binary"] = Path(args[i + 1])
            i += 2
        elif arg == "--report":
            mode = "report"
            if i + 1 < len(args) and not args[i + 1].startswith("-"):
                report_dir = Path(args[i + 1])
                i += 2
            else:
                i += 1
        elif arg == "--release":
            opts["release"] = True
            i += 1
        elif arg == "--build":
            opts["build"] = True
            i += 1
        elif arg == "--no-limits":
            opts["use_limits"] = False
            i += 1
        elif arg == "--no-env":
            opts["load_env"] = False
            i += 1
        elif arg in ("-h", "--help"):
            print(USAGE, end="")
            return None, opts, None, 0
        elif arg == "--":
            opts["api_args"] = list(args[i + 1:])
            break
        else:
            raise MemWatchError(f"unknown option: {arg} (see --help)")
    if not re.fullmatch(r"[1-9][0-9]*", str(opts["interval"])):
        raise MemWatchError("--interval must be a positive integer")
    if opts["binary"] is None:
        profile = "release" if opts["release"] else "debug"
        opts["binary"] = backend_dir / "target" / profile / "api"
    else:
        opts["binary"] = Path(opts["binary"])
    return mode, opts, report_dir, None


def run(args: Sequence[str], repo_root: Path) -> int:
    backend_dir = repo_root / "backend"
    try:
        mode, opts, report_dir, early = _parse(args, backend_dir, dict(os.environ))
    except MemWatchError as exc:
        return _die(str(exc))
    if early is not None:
        return early
    if mode == "report":
        if report_dir is None:
            dirs = sorted(
                Path("/tmp").glob("api-mem-*"),
                key=lambda p: (p.stat().st_mtime if p.exists() else 0, p.name),
                reverse=True,
            )
            if not dirs:
                return _die(
                    "no /tmp/api-mem-* run found - pass a directory"
                )
            report_dir = dirs[0]
        binary = str(opts["binary"])
        return summarize(report_dir, binary)
    if shutil.which("systemd-run") is None:
        return _die("systemd-run not found (needs a systemd user session)")
    if shutil.which("systemctl") is None:
        return _die("systemctl not found")
    if not Path("/sys/fs/cgroup").is_dir():
        return _die("cgroup v2 required")
    return Watch(repo_root, opts).run()
