# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Environment-file loading shared by the devtool commands.

The precedence rule from ADR-043 lives here, in one implementation:
process environment first, then the checked file, then the built-in default.
A process variable with an empty value counts as set.
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import Callable, Mapping, MutableMapping

_KEY_VALUE = re.compile(r"^[ \t]*([A-Za-z_][A-Za-z0-9_]*)[ \t]*=[ \t]*(.*)$")
_EXPORT_PREFIX = re.compile(r"^[ \t]*export[ \t]+(.*)$")


def parse_env_file(
    path: Path,
    *,
    allow_export: bool = False,
    allow_single_quotes: bool = False,
    first_assignment_wins: bool = False,
    strict_read: bool = False,
    on_warning: Callable[[str], None] | None = None,
) -> dict[str, str]:
    """Parse a simple KEY=VALUE file without evaluating it as shell code.

    Blank lines and lines starting with ``#`` are ignored. Surrounding double
    quotes are stripped from a value; single-quoted literals are decoded only
    when ``allow_single_quotes`` is requested (the reset caller's shell-source
    compatibility mode). Duplicate keys use the last assignment unless
    ``first_assignment_wins`` is set (the APK caller's original grammar).
    Missing files return an empty mapping; other read errors are swallowed
    unless ``strict_read`` is set, in which case they propagate to the caller.
    Malformed lines are reported through ``on_warning`` and skipped.
    """
    values: dict[str, str] = {}
    try:
        text = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        return values
    except OSError:
        if strict_read:
            raise
        return values
    for raw_line in text.splitlines():
        line = raw_line
        if line == "" or line.startswith("#"):
            continue
        candidate = line
        if allow_export:
            export_match = _EXPORT_PREFIX.match(candidate)
            if export_match:
                candidate = export_match.group(1)
        match = _KEY_VALUE.match(candidate)
        if not match:
            if on_warning is not None:
                on_warning(line)
            continue
        key = match.group(1)
        value = match.group(2)
        if len(value) >= 2 and value.startswith('"') and value.endswith('"'):
            value = value[1:-1]
        elif (
            allow_single_quotes
            and len(value) >= 2
            and value.startswith("'")
            and value.endswith("'")
        ):
            value = value[1:-1]
        if first_assignment_wins and key in values:
            continue
        values[key] = value
    return values


def apply_env_values(
    target: MutableMapping[str, str],
    values: Mapping[str, str],
    *,
    override: bool,
) -> None:
    """Copy parsed file values into ``target``.

    ``override=False`` keeps any existing key, including one set to the empty
    string. ``override=True`` reproduces shell ``source`` semantics where a
    later file assignment replaces the previous value.
    """
    for key, value in values.items():
        if override or key not in target:
            target[key] = value


def value_or_default(
    env: Mapping[str, str],
    name: str,
    default: str,
) -> str:
    """Return ``env[name]`` unless it is unset or empty, else ``default``."""
    value = env.get(name)
    if value is None or value == "":
        return default
    return value
