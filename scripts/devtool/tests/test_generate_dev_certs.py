# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""Unit/parity tests for ``devtool generate-dev-certs`` (real openssl)."""

from __future__ import annotations

import os
import stat
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from harness import IsolatedRepo  # noqa: E402


class GenerateDevCertsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = IsolatedRepo(prefix="breakdown-certs-")
        self.addCleanup(self.repo.close)
        self.cert_dir = self.repo.root / "backend" / "dev-certs"

    def _run(self, *args: str, **env: str):
        extra = {"PYTHONPATH": str(self.repo.scripts)}
        extra.update(env)
        return self.repo.run_devtool(
            ["generate-dev-certs", *args],
            extra_env=extra,
            cwd=self.repo.root,
        )

    def test_generates_ca_and_leaf_certs_with_expected_subjects_san_and_modes(self) -> None:
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        for name in ("ca", "idp", "api"):
            self.assertTrue((self.cert_dir / f"{name}.pem").is_file(), name)
            self.assertTrue((self.cert_dir / f"{name}.key").is_file(), name)
        for key in self.cert_dir.glob("*.key"):
            self.assertEqual(stat.S_IMODE(key.stat().st_mode), 0o600)
        for pem in self.cert_dir.glob("*.pem"):
            self.assertEqual(stat.S_IMODE(pem.stat().st_mode), 0o644)
        for leftover in list(self.cert_dir.glob("*.csr")) + list(
            self.cert_dir.glob("*.ext")
        ):
            self.fail(f"leftover file: {leftover}")

        subject = subprocess.run(
            ["openssl", "x509", "-in", str(self.cert_dir / "ca.pem"), "-noout", "-subject"],
            capture_output=True, text=True, check=True,
        ).stdout
        self.assertIn("CN=breakdown-dev-ca", subject)
        self.assertIn("O=Breakdown RS", subject)
        san = subprocess.run(
            ["openssl", "x509", "-in", str(self.cert_dir / "idp.pem"), "-noout", "-ext", "subjectAltName"],
            capture_output=True, text=True, check=True,
        ).stdout
        for token in ("DNS:localhost", "IP Address:127.0.0.1", "IP Address:10.0.2.2"):
            self.assertIn(token, san)
        # Both leaves verify against the generated CA.
        for name in ("idp", "api"):
            verify = subprocess.run(
                ["openssl", "verify", "-CAfile", str(self.cert_dir / "ca.pem"), str(self.cert_dir / f"{name}.pem")],
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(verify.returncode, 0, verify.stderr)
        self.assertIn(f"Dev certs generated in {self.cert_dir}:", result.stdout)
        self.assertIn("  ca.pem / ca.key", result.stdout)

    def test_existing_ca_key_is_reused(self) -> None:
        self.assertEqual(self._run().returncode, 0)
        before = (self.cert_dir / "ca.key").read_bytes()
        result = self._run()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.cert_dir / "ca.key").read_bytes(), before)

    def test_missing_openssl_fails(self) -> None:
        result = self._run(PATH=str(self.repo.root))
        self.assertEqual(result.returncode, 127)

    def test_help(self) -> None:
        result = self._run("--help")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Usage: devtool generate-dev-certs", result.stdout)


if __name__ == "__main__":
    unittest.main()
