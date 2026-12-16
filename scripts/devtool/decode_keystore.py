# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool decode-keystore`` — strict base64 release keystore decoder."""

from __future__ import annotations

import base64
import binascii
import os
import re
import sys
from pathlib import Path
from typing import Sequence


def run(args: Sequence[str], repo_root: Path) -> int:
    if args and args[0] in ("-h", "--help"):
        print("Usage: devtool decode-keystore")
        return 0
    if args:
        print(f"decode-keystore: unknown argument: {args[0]}", file=sys.stderr)
        return 2
    raw = os.environ.get("KEYSTORE_BASE64")
    if not raw:
        print(
            "KEYSTORE_BASE64 is not set — run the keystore bootstrap first "
            "(docs/release-signing-key-custody.md, task 1.2)",
            file=sys.stderr,
        )
        return 1
    keystore_dir = Path(os.environ.get("RUNNER_TEMP") or "/tmp") / "keystore"
    out_file = keystore_dir / "release.keystore"
    try:
        keystore_dir.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        print(f"decode-keystore: cannot create {keystore_dir}: {exc}", file=sys.stderr)
        return 1
    cleaned = raw.translate({ord(c): None for c in ' \t\r\n"'})
    if not cleaned:
        print(
            "::error::KEYSTORE_BASE64 is empty after stripping whitespace — "
            "the secret was not populated."
        )
        return 1
    junk = re.sub(r"[A-Za-z0-9+/=]", "", cleaned)[:40]
    if junk:
        classes = sorted(set(junk))
        rendered = ",".join(
            "<dash>" if c == "-" else ("<space>" if c == " " else c)
            for c in classes
        )
        # The shell emitted sorted unique classes joined by newlines.
        rendered = "\n".join(
            "<dash>" if c == "-" else ("<space>" if c == " " else c)
            for c in classes
        )
        print(
            "::error::KEYSTORE_BASE64 contains non-base64 characters "
            f"(count: {len(junk.encode('utf-8'))}; classes: {rendered}). The "
            "secret must be the PURE output of 'base64 -w0 <keystore-file>' — "
            "no PEM headers (-----BEGIN...), no line continuations, no quotes. "
            "Tip: set it directly via 'base64 -w0 <keystore> | gh secret set "
            "KEYSTORE_BASE64 --env Release -R <owner>/<repo>' to avoid "
            "clipboard artifacts."
        )
        return 1
    try:
        data = base64.b64decode(cleaned, validate=True)
    except (binascii.Error, ValueError):
        print(
            "::error::KEYSTORE_BASE64 is not valid base64 — re-create the "
            "secret with 'base64 -w0 <file>' output only."
        )
        return 1
    try:
        out_file.write_bytes(data)
    except OSError as exc:
        print(f"decode-keystore: cannot write {out_file}: {exc}", file=sys.stderr)
        return 1
    if len(data) < 100:
        print(
            f"::error::Decoded keystore is suspiciously small ({len(data)} "
            "bytes) — KEYSTORE_BASE64 does not look like a keystore. "
            "Re-create the secret with 'base64 -w0 <file>' output only."
        )
        return 1
    github_output = os.environ.get("GITHUB_OUTPUT", "")
    if github_output:
        with open(github_output, "a", encoding="utf-8") as handle:
            handle.write(f"keystore_path={out_file}\n")
    print(
        f"::notice::Keystore decoded to {out_file} ({len(data)} bytes)."
    )
    return 0
