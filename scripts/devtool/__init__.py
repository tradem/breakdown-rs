# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Standard-library-only developer CLI for the breakdown-rs monorepo.

Run it as ``python3 -m devtool`` from the ``scripts/`` directory (the Task
targets do that) or with ``PYTHONPATH=scripts`` from the repository root.
The package replaces hand-maintained developer shell scripts one subcommand at
a time (ADR-043, issue #1116).
"""

__all__ = ["__version__"]
__version__ = "0.1.0"
