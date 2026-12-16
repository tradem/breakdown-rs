# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Top-level CLI dispatch for ``devtool``."""

from __future__ import annotations

import sys
from pathlib import Path
from typing import Sequence

from . import (
    bootstrap_credential_role,
    build_tokens,
    design_diagrams,
    enable_dev_ai_import,
    enable_dev_vault,
    flutter_apk,
    generate_dev_certs,
    graph_freshness,
    install_git_hooks,
    install_pi_extensions,
    patch_cbmem_extension,
    problem_code_registry,
    provision_garage,
    reclaim_disk,
    reindex_graph,
    release_notes,
    reset,
    seed_logto_dev,
    spdx,
    who_watches,
)

USAGE = """Usage: devtool <command> [options]

Developer commands for the breakdown-rs monorepo (ADR-043). Each command is
also exposed as a Task target so local and CI use the same definition.

Commands
  flutter apk [--help]    Build and stamp the dev-flavor test APK
  reset <command> [...]   Dev data reset wrapper (plan|imports|business|verify)
  spdx [options] [path]   Add or verify SPDX license headers
  build-tokens [--help]   Build the design tokens and Dart artifact
  check-design-diagrams   Validate PlantUML blocks in docs/design
  check-graph-freshness   Report how far the local graph index lags HEAD
  reindex-graph [opts]    Refresh the local codebase-memory graph index
  install-git-hooks       Link repo hooks into the git hooks directory
  install-pi-extensions  Link repo pi extensions into ~/.pi/agent/extensions
  patch-cbmem-extension  Make `project` optional in generated cbmem.ts
  seed-logto-dev         Seed local Logto dev config into .env.idp
  who-watches <provider> Graph + ref.watch/ref.read call sites for a provider
  check-problem-code-registry  Shared ProblemCode registry guardrail
  generate-dev-certs     Generate backend/dev-certs CA + leaf certificates
  provision-garage       Provision Garage S3 key/buckets for dev
  bootstrap-dev-credential-role  Grant dev user credential role via API
  release-notes <api-vX.Y.Z>  Render the GitHub release body for an image tag
  reclaim-disk [options]      Report/sweep local Cargo build artifacts
  enable-dev-vault [--finalize]  Boot/provision dev Vault overlay + env file
  enable-dev-ai-import [--run]   Boot/provision Garage+Vault and write .env.dev-ai.local

Run 'devtool <command> --help' for command-specific options.
"""


def main(argv: Sequence[str] | None = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    # The package lives at <repo>/scripts/devtool; the repository root is two
    # levels above the package directory regardless of the caller's cwd.
    repo_root = Path(__file__).resolve().parents[2]
    if not args or args[0] in ("-h", "--help", "help"):
        sys.stdout.write(USAGE)
        return 0
    command = args[0]
    rest = args[1:]
    if command == "flutter":
        if not rest or rest[0] in ("-h", "--help", "help"):
            if rest:
                sys.stdout.write(flutter_apk.USAGE)
                return 0
            sys.stderr.write("error: missing flutter subcommand (expected: apk)\n")
            sys.stderr.write(flutter_apk.USAGE)
            return 2
        subcommand = rest[0]
        if subcommand == "apk":
            return flutter_apk.run(rest[1:], repo_root)
        sys.stderr.write(f"error: unknown flutter subcommand: {subcommand}\n")
        return 2
    if command == "reset":
        return reset.run(rest, repo_root)
    if command in ("spdx", "add-spdx-headers", "spdx-headers"):
        return spdx.run(rest)
    if command in ("build-tokens", "build_tokens", "tokens"):
        return build_tokens.run(rest, repo_root)
    if command in ("check-design-diagrams", "design-diagrams", "diagrams"):
        return design_diagrams.run(rest, repo_root)
    if command in (
        "check-graph-freshness",
        "graph-freshness",
        "freshness",
    ):
        return graph_freshness.run(rest, repo_root)
    if command in ("reindex-graph", "reindex_graph", "reindex"):
        return reindex_graph.run(rest, repo_root)
    if command in ("install-git-hooks", "install_git_hooks"):
        return install_git_hooks.run(rest, repo_root)
    if command in (
        "install-pi-extensions",
        "install_pi_extensions",
    ):
        return install_pi_extensions.run(rest, repo_root)
    if command in (
        "patch-cbmem-extension",
        "patch_cbmem_extension",
        "patch-cbmem",
    ):
        return patch_cbmem_extension.run(rest, repo_root)
    if command in ("seed-logto-dev", "seed_logto_dev", "seed-logto"):
        return seed_logto_dev.run(rest, repo_root)
    if command in ("who-watches", "who_watches"):
        return who_watches.run(rest, repo_root)
    if command in (
        "check-problem-code-registry",
        "check_problem_code_registry",
        "problem-code-registry",
    ):
        return problem_code_registry.run(rest, repo_root)
    if command in ("generate-dev-certs", "generate_dev_certs", "dev-certs"):
        return generate_dev_certs.run(rest, repo_root)
    if command in ("provision-garage", "provision_garage"):
        return provision_garage.run(rest, repo_root)
    if command in (
        "bootstrap-dev-credential-role",
        "bootstrap_dev_credential_role",
    ):
        return bootstrap_credential_role.run(rest, repo_root)
    if command in ("release-notes", "release_notes"):
        return release_notes.run(rest, repo_root)
    if command in ("reclaim-disk", "reclaim_disk"):
        return reclaim_disk.run(rest, repo_root)
    if command in ("enable-dev-vault", "enable_dev_vault"):
        return enable_dev_vault.run(rest, repo_root)
    if command in ("enable-dev-ai-import", "enable_dev_ai_import"):
        return enable_dev_ai_import.run(rest, repo_root)
    sys.stderr.write(f"error: unknown command: {command}\n\n")
    sys.stderr.write(USAGE)
    return 2
