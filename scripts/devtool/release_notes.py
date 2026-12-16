# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool release-notes`` — render the GitHub Release body of an API tag.

Python replacement for ``backend/scripts/release-notes.sh`` (ADR-020 D9):
uses the curated ``backend/RELEASE-NOTES/<tag>.md`` verbatim (minus SPDX/comment
header), else derives the body from the tag's section of
``backend/CHANGELOG.md`` under the mechanical preamble; a missing section exits
2 instead of generating notes.
"""

from __future__ import annotations

import datetime
import os
import subprocess
import sys
from pathlib import Path
from typing import Sequence

USAGE = """Usage: devtool release-notes <api-vX.Y.Z> [--previous <tag>] [--out <file>]

Render the GitHub Release body of an `api-vX.Y.Z` image release from the two
reviewed sources (ADR-020 D9, docs/operations/release-runbook.md §3):

  1. backend/RELEASE-NOTES/<tag>.md — curated, reviewed prose, used verbatim
     when present.
  2. otherwise the tag's `## [api-vX.Y.Z]` section of `backend/CHANGELOG.md`,
     rendered under a mechanical preamble.

Neither exists → exit 2. The fallback is derived, never generated.

Environment overrides:
  RELEASE_CHANGELOG         changelog path (default: backend/CHANGELOG.md)
  RELEASE_NOTES_DIR         curated notes dir (default: backend/RELEASE-NOTES)
  RELEASE_REPO              owner/repo slug (default: GITHUB_REPOSITORY, else origin remote)
  RELEASE_BODY_CHAR_LIMIT   body budget (default: 120000)

  --previous <tag>   previous tag for the Full diff link (default: predecessor tag)
  --out <file>       write the body to a file instead of stdout

Exit codes: 0 rendered · 1 usage/derivation error · 2 the tag has no section.
"""


class ReleaseNotesRunner:
    def __init__(self, repo_root: Path) -> None:
        self.backend_dir = (repo_root / "backend").resolve()
        self.repo_dir = repo_root.resolve()
        self.env = dict(os.environ)
        self.changelog = self.env.get("RELEASE_CHANGELOG") or str(
            self.backend_dir / "CHANGELOG.md"
        )
        self.notes_dir = self.env.get("RELEASE_NOTES_DIR") or str(
            self.backend_dir / "RELEASE-NOTES"
        )
        raw_limit = self.env.get("RELEASE_BODY_CHAR_LIMIT") or "120000"
        try:
            self.limit = int(raw_limit)
        except ValueError:
            self.limit = 120000

    @staticmethod
    def _die(message: str, status: int = 1) -> int:
        print(f"release-notes: {message}", file=sys.stderr)
        return status

    @staticmethod
    def _read_lines(path: str) -> list[str]:
        try:
            return Path(path).read_text(encoding="utf-8").splitlines()
        except OSError:
            return []

    @staticmethod
    def _curated_body(path: str) -> str:
        lines = ReleaseNotesRunner._read_lines(path)
        header = True
        out: list[str] = []
        for line in lines:
            if header and line.startswith("<!--") and line.endswith("-->"):
                continue
            if header and line.strip() == "":
                continue
            header = False
            out.append(line)
        return "".join(line + "\n" for line in out)

    def _git(self, args: Sequence[str]) -> tuple[int, str]:
        try:
            result = subprocess.run(
                ["git", "-C", str(self.repo_dir), *args],
                env=self.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                check=False,
            )
        except (FileNotFoundError, OSError):
            return 127, ""
        return int(result.returncode), result.stdout

    def _derive_slug(self) -> str | None:
        slug = self.env.get("RELEASE_REPO") or self.env.get("GITHUB_REPOSITORY") or ""
        if slug:
            return slug
        status, remote = self._git(["remote", "get-url", "origin"])
        remote = remote.strip() if status == 0 else ""
        if remote.startswith("git@") and ":" in remote:
            slug = remote.split(":", 1)[1]
        elif remote.startswith("ssh://git@"):
            rest = remote[len("ssh://git@"):]
            slug = rest.split("/", 1)[1] if "/" in rest else ""
        elif remote.startswith("https://"):
            rest = remote[len("https://"):]
            slug = rest.split("/", 1)[1] if "/" in rest else ""
        else:
            self._die_message = (
                f"cannot derive owner/repo from origin remote "
                f"({remote or 'none'}); set RELEASE_REPO=owner/repo"
            )
            return None
        if slug.endswith(".git"):
            slug = slug[: -len(".git")]
        return slug

    def _predecessor(self, tag: str) -> str:
        status, out = self._git(["tag", "--list", "api-v*", "--sort=-v:refname"])
        if status != 0:
            return ""
        tags = out.splitlines()
        for index, name in enumerate(tags):
            if name == tag and index + 1 < len(tags):
                return tags[index + 1]
        return ""

    @staticmethod
    def _display_path(path: str, repo_dir: str) -> str:
        prefix = repo_dir.rstrip("/") + "/"
        return path[len(prefix):] if path.startswith(prefix) else path

    def _extract_section(self, tag: str) -> str:
        try:
            text = Path(self.changelog).read_text(encoding="utf-8")
        except OSError:
            return ""
        inside = False
        lines: list[str] = []
        for line in text.splitlines():
            if not inside and line.startswith("## [" + tag + "]"):
                inside = True
                continue
            if inside and line.startswith("## ["):
                break
            if inside:
                lines.append(line)
        section = "\n".join(lines).rstrip("\n")
        while section.startswith("\n"):
            section = section[1:]
        return section

    def _height_limit(self, section: str, headline: str, footer: str, note: str) -> tuple[str, bool]:
        budget = self.limit - len(headline) - len(footer) - len(note) - 8
        if budget <= 0:
            budget = 0
        if len(section) > budget:
            used = 0
            kept: list[str] = []
            for line in section.splitlines():
                length = len(line) + 1
                if used + length > budget:
                    break
                used += length
                kept.append(line)
            truncated = "".join(line + "\n" for line in kept) + note
            print(
                f"release-notes: section is {len(section)} chars, body budget is "
                f"{budget} — truncated; the full entry stays in the changelog",
                file=sys.stderr,
            )
            return truncated, True
        return section, False

    def _render(
        self,
        tag: str,
        slug: str,
        section: str,
        previous: str,
    ) -> str:
        version = tag[len("api-v"):]
        major = version.split(".", 1)[0]
        rest = version.split(".", 1)[1] if "." in version else version
        minor = rest.split(".", 1)[0]
        moving = f"api-v{major}.{minor}"
        # Command substitution strips the trailing blank line, matching the
        # shell wrapper byte-for-byte (the section starts right after the line).
        headline = (
            f"## Backend API image release `{tag}`\n\n"
            "This is the Docker image release of the Breakdown backend API (ADR-020).\n"
            f"Full changelog: [`backend/CHANGELOG.md`](https://github.com/{slug}/blob/{tag}/backend/CHANGELOG.md).\n\n"
            "### Deploying\n\n"
            "Pull the **immutable** version tag (SHA-pinned digest):\n\n"
            "```\n"
            f"ghcr.io/{slug}:{tag}\n"
            "```\n\n"
            f"Moving tags `{moving}` (latest patch) and `api-v{major}` (latest minor) are also\n"
            "published. The rolling `:latest` tag is deliberately **not** published — pin\n"
            "by `api-vX.Y.Z` for reproducible rollbacks."
        )
        footer = ""
        if previous:
            footer = (
                f"\n\n**Full diff:** [`{previous}...{tag}`]"
                f"(https://github.com/{slug}/compare/{previous}...{tag})"
            )
        note = (
            "\n\n_truncated at the release-note character limit — the rest, and "
            "every earlier release, is in "
            f"[`backend/CHANGELOG.md`](https://github.com/{slug}/blob/{tag}/backend/CHANGELOG.md). _"
        )
        # Rebuild the note exactly as the shell printf formats it (including
        # the `._` rather than `._` spacing in the original heredoc).
        note = (
            "\n\n_truncated at the release-note character limit — the rest, and "
            "every earlier release, is in "
            f"[`backend/CHANGELOG.md`](https://github.com/{slug}/blob/{tag}/backend/CHANGELOG.md)._"
        )
        section_out, _ = self._height_limit(section, headline, footer, note)
        return headline + section_out + footer + "\n"

    def _run(self, args: Sequence[str]) -> int:
        tag = ""
        previous = ""
        out = ""
        index = 0
        while index < len(args):
            arg = args[index]
            if arg in ("-h", "--help"):
                sys.stdout.write(USAGE)
                return 0
            if arg == "--previous":
                index += 1
                previous = args[index] if index < len(args) else ""
                if not previous:
                    return self._die("--previous needs a tag", 1)
            elif arg == "--out":
                index += 1
                out = args[index] if index < len(args) else ""
                if not out:
                    return self._die("--out needs a path", 1)
            elif arg.startswith("-"):
                return self._die(f"unknown option: {arg}", 1)
            else:
                if tag:
                    return self._die(f"unexpected extra argument: {arg}", 1)
                tag = arg
            index += 1

        if not tag:
            return self._die(
                "usage: devtool release-notes <api-vX.Y.Z> [--previous <tag>] "
                "[--out <file>]",
                1,
            )
        if not (tag.startswith("api-v") and len(tag) > 5 and tag[5].isdigit()):
            return self._die(
                "only api-vX.Y.Z image tags have a release body "
                f"(got: {tag})",
                1,
            )

        curated = os.path.join(self.notes_dir, f"{tag}.md")
        if os.path.isfile(curated):
            body = self._curated_body(curated)
            if out:
                try:
                    Path(out).write_text(body, encoding="utf-8")
                except OSError as exc:
                    return self._die(f"cannot write {out}: {exc}", 1)
                print(
                    f"release-notes: {curated} (curated, {body.count(chr(10))} lines)",
                    file=sys.stderr,
                )
            else:
                sys.stdout.write(body)
            return 0

        if not os.path.isfile(self.changelog) or not os.access(self.changelog, os.R_OK):
            return self._die(f"changelog not readable: {self.changelog}", 1)

        section = self._extract_section(tag)
        if not section:
            curated_display = self._display_path(curated, str(self.repo_dir))
            changelog_display = self._display_path(self.changelog, str(self.repo_dir))
            today = datetime.date.today().isoformat()
            return self._die(
                f"no release body for {tag} — neither\n"
                f"         {curated_display}          (curated prose, preferred), nor\n"
                f"         {changelog_display}  ('## [{tag}]')\n"
                "       Cut '## [Unreleased]' into a dated section (ADR-020 D9):\n"
                f"         ## [{tag}] – Released {today}\n"
                "       Publishing auto-generated commit lists instead is what this script\n"
                "       exists to prevent.",
                2,
            )

        self._die_message = ""
        slug = self._derive_slug()
        if slug is None:
            return self._die(self._die_message, 1)
        if "/" not in slug:
            return self._die(f"invalid owner/repo slug: {slug}", 1)
        section = section.replace("<owner>/<repo>", slug)

        if not previous:
            previous = self._predecessor(tag)

        rendered = self._render(tag, slug, section, previous)
        if out:
            try:
                Path(out).write_text(rendered, encoding="utf-8")
            except OSError as exc:
                return self._die(f"cannot write {out}: {exc}", 1)
            print(
                f"release-notes: wrote {out} ({rendered.count(chr(10))} lines)",
                file=sys.stderr,
            )
        else:
            sys.stdout.write(rendered)
        return 0

    def run(self, args: Sequence[str]) -> int:
        return self._run(args)


def run(args: Sequence[str], repo_root: Path) -> int:
    return ReleaseNotesRunner(repo_root).run(args)
