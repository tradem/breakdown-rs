# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2026-2027 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""CI workflow commands moved behind Task targets (issue #1116, ADR-043).

Each entry in COMMANDS replaces one or more inline shell blocks in a GitHub
Actions workflow. The Taskfiles expose them under the rust/flutter/dev
namespaces so workflows only carry toolchain setup, env values and
``task -x <target>``.
"""

from __future__ import annotations

import datetime
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Callable, Sequence

from . import ci_ai, ci_flutter, ignore_justification, release_notes
from .ci_common import (
    append_github_output,
    append_github_output_block,
    append_summary,
    run_cmd,
)

USAGE = "Usage: devtool ci <command> [--help]\n\nInternal CI workflow steps invoked by Task targets.\n"


def _env(name: str, default: str = "") -> str:
    return os.environ.get(name, default)


def _val(name: str, default: str) -> str:
    value = os.environ.get(name, "")
    return value if value else default


def free_runner_disk_space(repo_root: Path) -> int:
    run_cmd(
        [
            "sudo", "rm", "-rf", "/usr/share/dotnet", "/usr/local/lib/android",
            "/opt/ghc", "/opt/hostedtoolcache/CodeQL", "/usr/local/share/boost",
            "/usr/lib/jvm", "/opt/mercurial",
        ],
        cwd=repo_root,
        stderr=subprocess.DEVNULL,
    )
    return run_cmd(["df", "-h", "/"], cwd=repo_root).returncode


def gitleaks(repo_root: Path) -> int:
    config = _env("GITLEAKS_CONFIG", ".gitleaks.toml")
    report = _env("GITLEAKS_REPORT_PATH", str(repo_root / "gitleaks-report.sarif"))
    scope = _env("GITLEAKS_SCOPE")
    args = [
        "gitleaks", "git", ".",
        f"--config={config}",
        "--report-format=sarif",
        f"--report-path={report}",
        "--exit-code=1",
        "--log-level=info",
    ]
    if _env("GITHUB_EVENT_NAME") == "pull_request":
        fetch = run_cmd(
            ["git", "fetch", "origin", "--no-tags", "main:main"], cwd=repo_root,
            stderr=subprocess.DEVNULL,
        )
        if fetch.returncode != 0:
            return fetch.returncode
        log_opts = "main..HEAD"
        if scope:
            log_opts = f"{log_opts} -- {scope}"
        args.append(f"--log-opts={log_opts}")
    elif scope:
        args.append(f"--log-opts=-- {scope}")
    return run_cmd(args, cwd=repo_root).returncode


def tokens_drift(repo_root: Path) -> int:
    regenerated = Path("/tmp/tokens-regenerated")
    committed = repo_root / "frontend-flutter" / "lib" / "design" / "gen"
    diff = run_cmd(["diff", "-r", str(regenerated), str(committed)], cwd=repo_root)
    if diff.returncode == 0:
        print("::notice::Design tokens are in sync with design/tokens/.")
        return 0
    print(
        "::error::Design-token drift detected. frontend-flutter/lib/design/gen/ is "
        "out of sync with design/tokens/. Regenerate with 'task dev:build-tokens' "
        "and commit the diff together with the JSON change. (Hand-edits to "
        "lib/design/gen/ are forbidden — see design/tokens/README.md.)"
    )
    run_cmd(["diff", "-ruN", str(committed), str(regenerated)], cwd=repo_root)
    return 1


def validate_compose(repo_root: Path) -> int:
    backend = repo_root / "backend"
    env = dict(os.environ)
    env.update(
        {
            "POSTGRES_PASSWORD": "ci-placeholder",
            "GARAGE_ADMIN_TOKEN": "ci-placeholder",
            "GARAGE_RPC_SECRET": "ci-placeholder",
            "GARAGE_METRICS_TOKEN": "ci-placeholder",
            "S3_ACCESS_KEY": "ci-placeholder",
            "S3_SECRET_KEY": "ci-placeholder",
            "DOMAIN": "ci.example.com",
            "STEP_CA_PASSWORD": "ci-placeholder",
        }
    )
    commands = [
        ["docker", "compose", "-f", "docker-compose.prod.yml", "config", "--quiet"],
        ["docker", "compose", "-f", "docker-compose.dev.yml", "-f", "docker-compose.idp.yml", "config", "--quiet"],
        ["docker", "compose", "-f", "docker-compose.dev.yml", "-f", "docker-compose.caddy.yml", "config", "--quiet"],
        ["docker", "compose", "-f", "docker-compose.dev.yml", "-f", "docker-compose.idp.yml", "-f", "docker-compose.caddy.yml", "config", "--quiet"],
    ]
    for command in commands:
        rc = run_cmd(command, cwd=backend, env=env).returncode
        if rc != 0:
            return rc
    print("OK: all compose configurations validate")
    return 0


CADDY_IMAGE = (
    "caddy:2.9.1-alpine@sha256:"
    "b4e3952384eb9524a887633ce65c752dd7c71314d2c2acf98cd5c715aaa534f0"
)


def validate_caddyfile(repo_root: Path) -> int:
    backend = repo_root / "backend"
    certs = Path("/tmp/certs")
    certs.mkdir(parents=True, exist_ok=True)
    rc = run_cmd(
        [
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
            "-days", "1", "-subj", "/CN=caddy",
            "-addext", "subjectAltName=DNS:caddy,DNS:localhost",
            "-keyout", str(certs / "caddy.key"),
            "-out", str(certs / "caddy.crt"),
        ],
        cwd=backend,
        stderr=subprocess.DEVNULL,
    ).returncode
    if rc != 0:
        return rc
    prod = run_cmd(
        [
            "docker", "run", "--rm", "-e", "DOMAIN=ci.example.com",
            "-e", "PHOTO_MAX_SIZE_MB=20",
            "-v", f"{backend}/Caddyfile:/etc/caddy/Caddyfile:ro",
            "-v", f"{certs}:/certs:ro", CADDY_IMAGE,
            "caddy", "validate", "--config", "/etc/caddy/Caddyfile",
            "--adapter", "caddyfile",
        ],
        cwd=backend,
    )
    if prod.returncode != 0:
        return prod.returncode
    dev = run_cmd(
        [
            "docker", "run", "--rm", "-e", "DOMAIN=localhost",
            "-e", "PHOTO_MAX_SIZE_MB=20",
            "-v", f"{backend}/Caddyfile.dev:/etc/caddy/Caddyfile:ro",
            CADDY_IMAGE,
            "caddy", "validate", "--config", "/etc/caddy/Caddyfile",
            "--adapter", "caddyfile",
        ],
        cwd=backend,
    )
    if dev.returncode != 0:
        return dev.returncode
    print("OK: Caddyfiles validate")
    return 0


def docs_version(repo_root: Path) -> int:
    ref = _env("REF_NAME")
    if ref.startswith("api-v"):
        version = ref[len("api-v"):]
    else:
        version = f"dev-{_env('GITHUB_SHA')[:7]}"
    append_github_output("version", version)
    return 0


def docs_date(repo_root: Path) -> int:
    stamp = _env("HEAD_COMMIT_TS")
    if stamp:
        try:
            parsed = datetime.datetime.fromisoformat(stamp.replace("Z", "+00:00"))
        except ValueError as exc:
            print(f"error: invalid HEAD_COMMIT_TS: {exc}", file=sys.stderr)
            return 1
        value = parsed.date().isoformat()
    else:
        value = datetime.datetime.now().date().isoformat()
    append_github_output("date", value)
    return 0


def docs_render_diagrams(repo_root: Path) -> int:
    backend = repo_root / "backend"
    src = backend / "docs" / "architecture" / "diagrams"
    out = backend / "docs" / "architecture" / "arc42-typst" / "diagrams"
    out.mkdir(parents=True, exist_ok=True)
    rc = run_cmd(
        [
            "docker", "run", "--rm",
            "-v", f"{src}:/src:ro",
            "-v", f"{out}:/out",
            _env("PLANTUML_IMAGE"),
            "-tsvg", "-o", "/out", "/src/*.puml",
        ],
        cwd=repo_root,
    ).returncode
    if rc != 0:
        return rc
    for entry in sorted(out.iterdir()):
        print(entry.name)
    return 0


def docs_stage_pages(repo_root: Path) -> int:
    pages = repo_root / "pages"
    pages.mkdir(parents=True, exist_ok=True)
    dist = repo_root / "backend" / "docs" / "architecture" / "arc42-typst" / "dist"
    matches = sorted(dist.glob("architecture-*.html"))
    if len(matches) != 1:
        print(
            f"cp: expected one architecture-*.html in {dist}, found {len(matches)}",
            file=sys.stderr,
        )
        return 1
    shutil.copyfile(matches[0], pages / "index.html")
    return 0


def docs_publish_release(repo_root: Path) -> int:
    tag = _env("RELEASE_TAG")
    view = run_cmd(
        ["gh", "release", "view", tag], cwd=repo_root,
        stderr=subprocess.DEVNULL, capture=True,
    )
    if view.returncode == 0:
        print(f"Release {tag} already exists (immutable); skipping")
        return 0
    artifacts: list[str] = []
    dist_rel = Path("backend/docs/architecture/arc42-typst/dist")
    for pattern in ("architecture-*.pdf", "architecture-*.html"):
        matches = sorted((repo_root / dist_rel).glob(pattern))
        if not matches:
            print(
                f"error: missing {pattern} in {dist_rel}",
                file=sys.stderr,
            )
            return 1
        artifacts.extend(
            p.relative_to(repo_root).as_posix() for p in matches
        )
    fetch = run_cmd(["git", "fetch", "--tags", "--quiet"], cwd=repo_root)
    if fetch.returncode != 0:
        return fetch.returncode
    temp_root = Path(_env("RUNNER_TEMP", "/tmp"))
    notes = temp_root / "release-notes.md"
    rc = release_notes.run([tag, "--out", str(notes)], repo_root)
    if rc != 0:
        return rc
    create = run_cmd(
        [
            "gh", "release", "create", tag,
            "--title", f"Backend API image {tag}",
            "--notes-file", str(notes), "--draft",
            *artifacts,
        ],
        cwd=repo_root,
    )
    if create.returncode != 0:
        return create.returncode
    edit = run_cmd(
        ["gh", "release", "edit", tag, "--draft=false"], cwd=repo_root
    )
    if edit.returncode != 0:
        return edit.returncode
    print(f"Published docs v{_env('DOCS_VERSION')} to release {tag}")
    return 0


def _crate_rs_files(repo_root: Path, subtrees: Sequence[str], *, under_src: bool = False) -> list[str]:
    backend = repo_root / "backend"
    files: list[Path] = []
    for subtree in subtrees:
        root = backend / subtree
        if not root.exists():
            continue
        files.extend(root.rglob("*.rs"))
    selected: list[str] = []
    for path in sorted(set(files)):
        rel = path.relative_to(backend).as_posix()
        name = path.name
        if name.endswith("_tests.rs") or name.endswith("_test.rs"):
            continue
        if name == "test_helpers.rs":
            continue
        parts = rel.split("/")
        if "tests" in parts or "test_helpers" in parts:
            continue
        if under_src and "/src/" not in f"/{rel}":
            continue
        selected.append(rel)
    return selected


def _ast_grep(repo_root: Path, args: Sequence[str]) -> int:
    return run_cmd(["ast-grep", *args], cwd=repo_root / "backend").returncode


def no_string_interpolation_sql(repo_root: Path) -> int:
    backend = repo_root / "backend"
    target = backend / "crates" / "infra" / "src" / "queries"
    pattern = re.compile(
        r"sqlx::(query|query_as|query_scalar)\s*\(\s*format!"
        r"|sqlx::(query|query_as|query_scalar)\s*\(&?format"
        r"|sqlx::(query|query_as|query_scalar)\s*\([^)]*\+"
    )
    found = False
    if target.exists():
        for path in sorted(target.rglob("*")):
            if not path.is_file():
                continue
            try:
                for lineno, line in enumerate(
                    path.read_text(encoding="utf-8", errors="replace").splitlines(), 1
                ):
                    if pattern.search(line):
                        print(
                            f"{path.relative_to(backend)}:{lineno}:{line}"
                        )
                        found = True
            except OSError:
                continue
    if found:
        print("", file=sys.stderr)
        print(
            "ERROR: dynamic SQL string construction detected in crates/infra/src/queries",
            file=sys.stderr,
        )
        print(
            "All sqlx::query(...) / query_as(...) / query_scalar(...) calls must use a static",
            file=sys.stderr,
        )
        print(
            "&str literal with $1-style placeholders. Use .bind() for all dynamic values.",
            file=sys.stderr,
        )
        print("See backend/AGENTS.md § Security for the complete rule.", file=sys.stderr)
        return 1
    print("OK: no string-interpolated SQL found in crates/infra/src/queries")
    return 0


def ast_grep_cqrs(repo_root: Path) -> int:
    rc = _ast_grep(
        repo_root,
        [
            "scan", "-r", "rules/cqrs-boundary.yml",
            "crates/infra/src/event_store", "crates/infra/src/sagas",
            "crates/infra/src/photo/sagas", "crates/infra/src/ai",
        ],
    )
    if rc != 0:
        return rc
    print("OK: no CQRS-boundary violations found")
    return 0


def ast_grep_projection_read_boundary(repo_root: Path) -> int:
    files = _crate_rs_files(repo_root, ["crates"], under_src=True)
    files = [
        f for f in files
        if not f.startswith("crates/infra/src/queries/")
        and not f.startswith("crates/infra/src/dev_reset/")
        and not f.endswith("/tests.rs")
    ]
    if files:
        rc = _ast_grep(
            repo_root,
            ["scan", "-r", "rules/projection-read-boundary.yml", *files],
        )
        if rc != 0:
            return rc
    print("OK: no projection_* reads outside crates/infra/src/queries")
    return 0


def ast_grep_test_shim_leak(repo_root: Path) -> int:
    files = _crate_rs_files(repo_root, ["crates/api/src"], under_src=True)
    if files:
        rc = _ast_grep(repo_root, ["scan", "-r", "rules/test-shim-leak.yml", *files])
        if rc != 0:
            return rc
    print("OK: no test-only helpers reachable from production api code")
    return 0


def ast_grep_error_hygiene(repo_root: Path) -> int:
    backend = repo_root / "backend"
    files = _crate_rs_files(repo_root, ["crates"], under_src=True)
    if files:
        for rule in (
            "discard-result.yml", "test-helper-gate.yml", "uuid-v7-only.yml",
            "allow-panic-lint-justification.yml", "openapi-value-type-nullable.yml",
            "membership-gate.yml",
        ):
            rc = _ast_grep(repo_root, ["scan", "-r", f"rules/{rule}", *files])
            if rc != 0:
                return rc
    test_files: list[str] = []
    for path in sorted((backend / "crates").rglob("*.rs")):
        rel = path.relative_to(backend).as_posix()
        if "tests" in rel.split("/") or path.name.endswith("_tests.rs") or path.name.endswith("_test.rs"):
            test_files.append(rel)
    if test_files:
        rc = _ast_grep(repo_root, ["scan", "-r", "rules/uuid-v7-only.yml", *test_files])
        if rc != 0:
            return rc
    helper_files: list[str] = []
    for path in sorted((backend / "crates").rglob("*.rs")):
        rel = path.relative_to(backend).as_posix()
        if path.name == "test_helpers.rs" or "test_helpers" in rel.split("/"):
            helper_files.append(rel)
    if helper_files:
        rc = _ast_grep(repo_root, ["scan", "-r", "rules/uuid-v7-only.yml", *helper_files])
        if rc != 0:
            return rc
    problems = backend / "crates" / "api" / "src" / "problems"
    if not problems.is_dir():
        return 1
    rc = _ast_grep(repo_root, ["scan", "-r", "rules/s2-extension-ban.yml", "crates/api/src/problems"])
    if rc != 0:
        return rc
    if not (backend / "rules" / "no-stale-series-id.yml").is_file():
        return 1
    all_rs: list[str] = []
    for path in sorted((backend / "crates").rglob("*.rs")):
        rel = path.relative_to(backend).as_posix()
        if ".ast-bro" in rel.split("/"):
            continue
        all_rs.append(rel)
    if all_rs:
        rc = _ast_grep(
            repo_root, ["scan", "-r", "rules/no-stale-series-id.yml", *all_rs]
        )
        if rc != 0:
            return rc
    print(
        "OK: no discarded results / ungated test helpers / UUIDv4 / bare panic "
        "allows / no S2 extensions / dishonest value_type overrides / swallowed "
        "membership-predicate errors / stale SeriesId references found"
    )
    return 0


def ast_grep_arc_discipline(repo_root: Path) -> int:
    core_files = _crate_rs_files(repo_root, ["crates/core/src"], under_src=True)
    core_files = [f for f in core_files if not f.endswith("/tests.rs")]
    if core_files:
        rc = _ast_grep(repo_root, ["scan", "-r", "rules/no-arc-in-core.yml", *core_files])
        if rc != 0:
            return rc
    adapter_files = _crate_rs_files(
        repo_root, ["crates/infra/src", "crates/api/src"], under_src=True
    )
    adapter_files = [f for f in adapter_files if not f.endswith("/tests.rs")]
    if adapter_files:
        rc = _ast_grep(
            repo_root, ["scan", "-r", "rules/arc-non-di-container.yml", *adapter_files]
        )
        if rc != 0:
            return rc
    print(
        "OK: no Arc/Rc in the domain core and no unjustified Arc containers "
        "in infra/api"
    )
    return 0


def ast_grep_ignore_justification(repo_root: Path) -> int:
    """Every `ast-grep-ignore` suppression must carry a justification (issue #1185).

    Production sources only (test modules excluded), mirroring the scan scope of
    the ast-grep jobs. Text-based, not an ast-grep rule: ast-grep suppression is
    line-based while its relational rules only reach sibling nodes, so comment
    adjacency for a trailing directive is not expressible there — see the module
    docstring for the measurement.
    """
    files = _crate_rs_files(repo_root, ["crates"], under_src=True)
    files = [f for f in files if not f.endswith("/tests.rs")]
    return ignore_justification.check_files(
        (repo_root / "backend").resolve(),
        [(repo_root / "backend") / f for f in files],
    )


def ast_grep_rules_test(repo_root: Path) -> int:
    return _ast_grep(repo_root, ["test", "-c", "sgconfig.yml", "-t", "rules-tests"])


def ast_grep_reqwest_security(repo_root: Path) -> int:
    files = _crate_rs_files(repo_root, ["crates"], under_src=True)
    if files:
        for rule in (
            "reqwest-no-dangerous-tls.yml", "reqwest-no-hardcoded-auth.yml",
        ):
            rc = _ast_grep(repo_root, ["scan", "-r", f"rules/{rule}", *files])
            if rc != 0:
                return rc
    print("OK: no reqwest TLS bypasses / hardcoded auth credentials found")
    return 0


def check_production_deps(repo_root: Path) -> int:
    backend = repo_root / "backend"
    for package in ("breakdown_core", "infra", "api"):
        result = run_cmd(
            [
                "cargo", "tree", "-p", package, "-e", "normal", "--depth", "1",
                "--prefix", "none",
            ],
            cwd=backend,
            capture=True,
        )
        if result.returncode != 0:
            print(
                f"ERROR: cargo tree failed for package '{package}' "
                f"(exit {result.returncode})",
                file=sys.stderr,
            )
            return result.returncode if result.returncode > 0 else 1
        deps = result.stdout or ""
        if any(line.startswith("integration-tests ") for line in deps.splitlines()):
            print(f"ERROR: package '{package}' depends on integration-tests", file=sys.stderr)
            return 1
    print("OK: no production crate depends on integration-tests")
    return 0


def gdrive_contract_skipped(repo_root: Path) -> int:
    print("SKIP - GDrive contract test - set GDRIVE_CLIENT_ID secret to enable")
    return 0


def gdrive_token_probe(repo_root: Path) -> int:
    if not _env("GDRIVE_REFRESH_TOKEN") or not _env("GDRIVE_CLIENT_ID") or not _env("GDRIVE_CLIENT_SECRET"):
        print(
            "GDRIVE secrets not configured — probe skipped (fork or not yet bootstrapped)."
        )
        append_github_output("ok", "skip")
        return 0
    response_path = Path("/tmp/token_response.json")
    result = run_cmd(
        [
            "curl", "-sS", "-o", str(response_path), "-w", "%{http_code}",
            "--max-time", "30", "--request", "POST",
            "https://oauth2.googleapis.com/token",
            "--data", "grant_type=refresh_token",
            "--data-urlencode", f"client_id={_env('GDRIVE_CLIENT_ID')}",
            "--data-urlencode", f"client_secret={_env('GDRIVE_CLIENT_SECRET')}",
            "--data-urlencode", f"refresh_token={_env('GDRIVE_REFRESH_TOKEN')}",
        ],
        cwd=repo_root,
        capture=True,
        stderr=subprocess.DEVNULL,
    )
    http_code = (result.stdout or "").strip() if result.returncode == 0 else "000"
    if http_code == "200":
        try:
            response_path.unlink()
        except OSError:
            pass
        print("Probe OK: the GDrive refresh token is alive.")
        append_github_output("ok", "true")
        return 0
    error_kind = "unknown"
    error_text = "non-JSON response"
    try:
        data = json.loads(response_path.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            error_kind = str(data.get("error", "unknown"))
            error_text = f"{data.get('error', '')} {data.get('error_description', '')}"
    except (OSError, json.JSONDecodeError):
        pass
    try:
        response_path.unlink()
    except OSError:
        pass
    print(f"Probe FAILED (HTTP {http_code}, kind={error_kind}): {error_text}")
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write("ok=false\n")
            handle.write(f"error_kind={error_kind}\n")
            handle.write(f"http_code={http_code}\n")
            handle.write("error<<EOF\n")
            handle.write(f"{error_text}\n")
            handle.write("EOF\n")
    return 0


def _open_reminder_count(search: str, cwd: Path) -> int:
    result = run_cmd(
        [
            "gh", "issue", "list", "--state", "open", "--search", search,
            "--json", "number", "--jq", "length",
        ],
        cwd=cwd,
        capture=True,
        stderr=subprocess.DEVNULL,
    )
    if result.returncode != 0:
        return 0
    try:
        return int((result.stdout or "0").strip() or "0")
    except ValueError:
        return 0


def gdrive_close_reminder(repo_root: Path) -> int:
    search = _env("REMINDER_SEARCH")
    if _open_reminder_count(search, repo_root) > 0:
        listing = run_cmd(
            [
                "gh", "issue", "list", "--state", "open", "--search", search,
                "--json", "number", "--jq", ".[].number",
            ],
            cwd=repo_root,
            capture=True,
        )
        for raw in (listing.stdout or "").splitlines():
            number = raw.strip()
            if not number:
                continue
            rc = run_cmd(
                [
                    "gh", "issue", "close", number, "--comment",
                    "The daily GDrive probe succeeded — a fresh GDRIVE_REFRESH_TOKEN "
                    "is in place. Closing this rotation reminder.",
                ],
                cwd=repo_root,
            ).returncode
            if rc != 0:
                return rc
    else:
        print("No open rotation reminder — nothing to do.")
    return 0


_GDRIVE_ISSUE_BODY = """## GDrive refresh token expired (automated reminder — issue #427)

The daily token probe (`.github/workflows/gdrive-token-rotation-reminder.yml`)
received a Google `invalid_grant` rejection: the OAuth consent screen
is in **Testing** publishing status, so the refresh token expires
7 days after the last interactive consent grant.

## What to do (rotation, ~2 minutes, needs one browser consent)

```bash
cd backend
set -a; source .env.gdrive-bootstrap.local; set +a
python3 scripts/gdrive-refresh-token.py --update-secret
```

The script opens the Google consent screen, exchanges the code,
prints the fresh refresh token and (with `--update-secret`) updates
the `GDRIVE_REFRESH_TOKEN` GitHub secret. Re-run this workflow
afterwards — the next green probe closes this issue automatically.

Full runbook: `backend/docs/operations/runbooks.md` →
"GDrive test-credential rotation (issue #427)".

## Permanent fix (audience caveat applies)

For a **test-only** client like this one, the recommended path is
one of:

- Publish the OAuth consent screen as **In production** (Console →
  APIs & Services → OAuth consent screen → Publish app): refresh
  tokens then stop expiring weekly. **Audience caveat:** for an
  External project, the Test users allowlist applies only in
  Testing — after publishing, *any* Google Account can authorize
  this client (which requests the Drive scope, i.e. access to that
  account's Drive). An unverified-app warning does not restore the
  restriction. Only do this if a public audience is acceptable.
- Prefer an eligible **Internal** project (Google Workspace) or a
  **separate test project/client** when non-expiring credentials
  are needed without a public audience.
- Otherwise keep the client in **Testing** and rotate weekly (this
  workflow's reminder + the runbook §9 procedure). Note that
  switching back to Testing resets the test-users list.

Probe failure detail (secret-free):
- HTTP status: __PROBE_HTTP_CODE__
- Google error: __PROBE_ERROR__
"""


def gdrive_open_reminder(repo_root: Path) -> int:
    search = _env("REMINDER_SEARCH")
    if _open_reminder_count(search, repo_root) > 0:
        print("Rotation reminder issue is already open — leaving it as is.")
        return 0
    body = _GDRIVE_ISSUE_BODY.replace(
        "__PROBE_HTTP_CODE__", _env("PROBE_HTTP_CODE")
    ).replace("__PROBE_ERROR__", _env("PROBE_ERROR"))
    Path("/tmp/issue_body.md").write_text(body, encoding="utf-8")
    return run_cmd(
        [
            "gh", "issue", "create", "--title", _env("REMINDER_TITLE"),
            "--body-file", "/tmp/issue_body.md",
        ],
        cwd=repo_root,
    ).returncode


def gdrive_probe_failure(repo_root: Path) -> int:
    print("Probe failed with a non-rotation error — no rotation reminder created.")
    print(f"  HTTP status: {_env('PROBE_HTTP_CODE')}")
    print(f"  Error kind:  {_env('PROBE_ERROR_KIND')}")
    print(f"  Detail:      {_env('PROBE_ERROR')}")
    print(
        "If this persists, check the GDRIVE_* secrets and Google status, "
        "not the token expiry."
    )
    return 1


def fuzz_run(repo_root: Path) -> int:
    target = _env("FUZZ_TARGET")
    return run_cmd(
        [
            "cargo", "+nightly", "fuzz", "run",
            "--fuzz-dir", "crates/fuzz-targets", target,
            "--", "-max_total_time=1800",
        ],
        cwd=repo_root / "backend",
    ).returncode


def fuzz_open_issue(repo_root: Path) -> int:
    target = _env("TARGET")
    timestamp = datetime.datetime.now(datetime.timezone.utc).strftime(
        "%Y-%m-%dT%H:%M:%SZ"
    )
    body = f"""## Fuzz crash report

Target: `{target}`
Timestamp: {timestamp}

The fuzzer detected a crash (panic) during the nightly run.

### Artifacts

Crash reproducer artifacts are attached to the failed workflow run.

### Acceptance

- [ ] Reproduce locally: `cargo +nightly fuzz run --fuzz-dir crates/fuzz-targets {target} <artifact>`
- [ ] Fix the panic
- [ ] Add regression test
"""
    Path("/tmp/issue-body.md").write_text(body, encoding="utf-8")
    return run_cmd(
        [
            "gh", "issue", "create",
            "--title", f"fuzz crash: {target} (nightly)",
            "--label", "security,testing/security",
            "--body-file", "/tmp/issue-body.md",
            "--repo", _env("GH_REPO"),
        ],
        cwd=repo_root,
    ).returncode


def _write_diff_file(repo_root: Path) -> int:
    backend = repo_root / "backend"
    base = _env("BASE_SHA")
    result = run_cmd(
        ["git", "diff", base], cwd=backend, capture=True
    )
    if result.returncode != 0:
        return result.returncode
    Path("/tmp/changes.diff").write_text(result.stdout or "", encoding="utf-8")
    return 0


def mutants_core_in_diff(repo_root: Path) -> int:
    rc = _write_diff_file(repo_root)
    if rc != 0:
        return rc
    return run_cmd(
        [
            "cargo", "mutants", "-p", "breakdown_core",
            "--in-diff", "/tmp/changes.diff",
        ],
        cwd=repo_root / "backend",
    ).returncode


def mutants_security_in_diff(repo_root: Path) -> int:
    rc = _write_diff_file(repo_root)
    if rc != 0:
        return rc
    return run_cmd(
        [
            "cargo", "mutants", "-p", "breakdown_core", "-p", "api",
            "-f", "crates/core/src/membership/**",
            "-f", "crates/core/src/shared/lex_sort*",
            "-f", "crates/api/src/auth/**",
            "--in-diff", "/tmp/changes.diff",
        ],
        cwd=repo_root / "backend",
    ).returncode


def _missed_file(repo_root: Path) -> Path:
    return repo_root / "backend" / "mutants.out" / "missed.txt"


def mutants_report_core(repo_root: Path) -> int:
    missed = _missed_file(repo_root)
    if missed.is_file() and missed.stat().st_size > 0:
        content = missed.read_text(encoding="utf-8")
        append_summary(
            "## ⚠️ Surviving mutants in changed code\n```\n" + content + "```\n"
        )
        score = "N/A"
        outcomes = repo_root / "backend" / "mutants.out" / "outcomes.json"
        try:
            data = json.loads(outcomes.read_text(encoding="utf-8"))
            caught = int(data["caught"])
            total = int(data["missed"]) + caught
            score = f"{caught}/{total} = {caught / total * 100:.0f}%"
        except (OSError, ValueError, KeyError, TypeError, ZeroDivisionError):
            pass
        print(f"Mutation score: {score}")
    else:
        append_summary("✅ No surviving mutants in changed code.\n")
    return 0


def mutants_report_security(repo_root: Path) -> int:
    missed = _missed_file(repo_root)
    if missed.is_file() and missed.stat().st_size > 0:
        print("::error::Surviving mutants detected in security-critical code")
        content = missed.read_text(encoding="utf-8")
        append_summary(
            "## ❌ Surviving mutants in security-critical code\n\n"
            "The following mutants survived on security-critical paths and "
            "**must be fixed** or reviewed before this PR can merge:\n```\n"
            + content
            + "```\n"
        )
        return 1
    append_summary("✅ No surviving mutants in security-critical code.\n")
    return 0


def mutants_nightly_shard(repo_root: Path) -> int:
    shard = _env("MUTANTS_SHARD")
    rc = run_cmd(
        [
            "cargo", "mutants",
            "--copy-target=true", "--test-workspace", "false",
            "--shard", f"{shard}/32",
        ],
        cwd=repo_root / "backend",
    ).returncode
    missed = _missed_file(repo_root)
    count = 0
    if missed.is_file() and missed.stat().st_size > 0:
        count = missed.read_bytes().count(b"\n")
    append_github_output("missed", str(count))
    append_github_output("exit_code", str(rc))
    if rc not in (0, 2):
        return rc
    return 0


def mutants_validate_shards(repo_root: Path) -> int:
    try:
        expected = int(_env("MUTANTS_SHARD_COUNT", "32"))
    except ValueError:
        expected = 32
    found = 0
    missing: list[int] = []
    for index in range(expected):
        directory = (
            repo_root / "mutants-fragments" / f"mutants-out-weekly-shard-{index}"
        )
        if directory.is_dir():
            found += 1
        else:
            missing.append(index)
    if found == 0:
        print("FATAL: No shard artifacts found — cannot combine")
        return 1
    if found < expected:
        print(f"WARNING: Expected {expected} shard artifacts, found {found}")
        print("Missing shards:" + "".join(f" {index}" for index in missing))
        print(f"Proceeding with {found} available artifacts")
    else:
        print(f"All {expected} shard artifacts present")
    return 0


def mutants_combine_shards(repo_root: Path) -> int:
    output = repo_root / "backend" / "mutants.out" / "missed.txt"
    output.parent.mkdir(parents=True, exist_ok=True)
    total = 0
    fragments = sorted((repo_root / "mutants-fragments").glob("*/missed.txt"))
    for fragment in fragments:
        if not fragment.is_file() or fragment.stat().st_size == 0:
            continue
        data = fragment.read_text(encoding="utf-8")
        with open(output, "a", encoding="utf-8") as handle:
            handle.write(data)
        total += data.count("\n")
    append_github_output("missed", str(total))
    return 0


def mutants_open_issue(repo_root: Path) -> int:
    return run_cmd(
        [
            "gh", "issue", "create",
            "--title", f"mutation: {_env('MISSED')} surviving mutants (nightly)",
            "--label", "security,testing/security",
            "--body-file", "backend/mutants.out/missed.txt",
            "--repo", _env("GH_REPO"),
        ],
        cwd=repo_root,
    ).returncode


def semver_checks(repo_root: Path) -> int:
    backend = repo_root / "backend"
    base = _env("BASE_SHA")
    head = _env("HEAD_SHA")
    if base and head:
        range_base, range_head = base, head
    else:
        range_base, range_head = "HEAD~1", "HEAD"
    changed_result = run_cmd(
        ["git", "diff", "--name-only", range_base, range_head, "--", "crates"],
        cwd=backend,
        capture=True,
    )
    if changed_result.returncode != 0:
        return changed_result.returncode
    changed_dirs = set()
    for line in (changed_result.stdout or "").splitlines():
        match = re.match(r"^crates/([^/]+)/", line)
        if match:
            changed_dirs.add(match.group(1))
    if not changed_dirs:
        print("::notice::No crate sources changed; nothing to check")
        return 0
    for directory in sorted(changed_dirs):
        manifest = f"crates/{directory}/Cargo.toml"
        if not (backend / manifest).is_file():
            continue
        baseline = run_cmd(
            [
                "git", "describe", "--tags", "--match", f"{directory}-v*",
                "--abbrev=0", "HEAD",
            ],
            cwd=backend,
            capture=True,
            stderr=subprocess.DEVNULL,
        )
        baseline_rev = (baseline.stdout or "").strip()
        if baseline.returncode != 0 or not baseline_rev:
            print(
                f"::notice::No baseline tag '{directory}-v*' exists yet "
                f"(ADR-020 D5) — skipping {directory}"
            )
            continue
        print(f"== {directory}: semver vs baseline {baseline_rev} ==")
        rc = run_cmd(
            [
                "cargo", "semver-checks", "--baseline-rev", baseline_rev,
                "--manifest-path", manifest,
            ],
            cwd=backend,
        ).returncode
        if rc != 0:
            return rc
    return 0


def release_image_tags(repo_root: Path) -> int:
    ref = _env("REF_NAME")
    version = ref[len("api-v"):] if ref.startswith("api-v") else ref
    parts = version.split(".")
    major = parts[0]
    minor = parts[1] if len(parts) > 1 else version
    registry = _env("REGISTRY")
    image = _env("IMAGE_NAME")
    body = "\n".join(
        [
            f"{registry}/{image}:api-v{version}",
            f"{registry}/{image}:api-v{major}.{minor}",
            f"{registry}/{image}:api-v{major}",
        ]
    )
    append_github_output_block("tags", body)
    return 0


COMMANDS: dict[str, Callable[[Path], int]] = {
    "pull-images": ci_ai.pull_images,
    "ai-corpus-round-trip": ci_ai.ai_corpus_round_trip,
    "ai-model-probe-chunk": ci_ai.ai_model_probe_chunk,
    "ai-model-probe-matrix": ci_ai.ai_model_probe_matrix,
    "ai-model-matrix-summary": ci_ai.ai_model_matrix_summary,
    "ai-gdrive-fixture-smoke": ci_ai.ai_gdrive_fixture_smoke,
    "ai-live-llm-smoke": ci_ai.ai_live_llm_smoke,
    "ai-reasoning-effort-probe": ci_ai.ai_reasoning_effort_probe,
    "ai-vision-catalogue-preflight": ci_ai.ai_vision_catalogue_preflight,
    "ai-live-vision-smoke": ci_ai.ai_live_vision_smoke,
    "ai-live-decision-smoke": ci_ai.ai_live_decision_smoke,
    "ai-golden-corpus": ci_ai.ai_golden_corpus,
    "flutter-resolve-tools": ci_flutter.flutter_resolve_tools,
    "flutter-format": ci_flutter.flutter_format,
    "flutter-analyze": ci_flutter.flutter_analyze_ci,
    "flutter-lints": ci_flutter.flutter_lints,
    "flutter-lints-test": ci_flutter.flutter_lints_test,
    "flutter-l10n-check": ci_flutter.flutter_l10n_check,
    "flutter-openapi-client-drift": ci_flutter.flutter_openapi_client_drift,
    "flutter-version-drift": ci_flutter.flutter_version_drift,
    "flutter-coverage-test": ci_flutter.flutter_coverage_test,
    "flutter-coverage-gate": ci_flutter.flutter_coverage_gate,
    "free-runner-disk-space": free_runner_disk_space,
    "gitleaks": gitleaks,
    "tokens-drift": tokens_drift,
    "validate-compose": validate_compose,
    "validate-caddyfile": validate_caddyfile,
    "docs-version": docs_version,
    "docs-date": docs_date,
    "docs-render-diagrams": docs_render_diagrams,
    "docs-stage-pages": docs_stage_pages,
    "docs-publish-release": docs_publish_release,
    "no-string-interpolation-sql": no_string_interpolation_sql,
    "ast-grep-cqrs": ast_grep_cqrs,
    "ast-grep-projection-read-boundary": ast_grep_projection_read_boundary,
    "ast-grep-test-shim-leak": ast_grep_test_shim_leak,
    "ast-grep-error-hygiene": ast_grep_error_hygiene,
    "ast-grep-ignore-justification": ast_grep_ignore_justification,
    "ast-grep-arc-discipline": ast_grep_arc_discipline,
    "ast-grep-rules-test": ast_grep_rules_test,
    "ast-grep-reqwest-security": ast_grep_reqwest_security,
    "check-production-deps": check_production_deps,
    "gdrive-contract-skipped": gdrive_contract_skipped,
    "gdrive-token-probe": gdrive_token_probe,
    "gdrive-close-reminder": gdrive_close_reminder,
    "gdrive-open-reminder": gdrive_open_reminder,
    "gdrive-probe-failure": gdrive_probe_failure,
    "fuzz-run": fuzz_run,
    "fuzz-open-issue": fuzz_open_issue,
    "mutants-core-in-diff": mutants_core_in_diff,
    "mutants-security-in-diff": mutants_security_in_diff,
    "mutants-report-core": mutants_report_core,
    "mutants-report-security": mutants_report_security,
    "mutants-nightly-shard": mutants_nightly_shard,
    "mutants-validate-shards": mutants_validate_shards,
    "mutants-combine-shards": mutants_combine_shards,
    "mutants-open-issue": mutants_open_issue,
    "semver-checks": semver_checks,
    "release-image-tags": release_image_tags,
}


def run(args: Sequence[str], repo_root: Path) -> int:
    if not args or args[0] in ("-h", "--help", "help"):
        sys.stdout.write(USAGE)
        return 0
    name = args[0]
    if args[1:] and args[1] in ("-h", "--help"):
        print(f"Usage: devtool ci {name}")
        return 0
    handler = COMMANDS.get(name.replace("_", "-"))
    if handler is None:
        print(f"error: unknown ci command: {name}", file=sys.stderr)
        sys.stderr.write(USAGE)
        return 2
    return handler(repo_root)
