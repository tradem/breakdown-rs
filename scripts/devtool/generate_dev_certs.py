# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool generate-dev-certs`` — generate dev CA + leaf certificates.

Python replacement for ``backend/scripts/generate-dev-certs.sh``. Produces
``backend/dev-certs/{ca,idp,api}.{pem,key}`` with the same openssl commands,
SAN extension, validity (3650 days), permissions and idempotent overwrites.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from typing import Sequence

DAYS_VALID = 3650

EXTENSION_CONTENT = """authorityKeyIdentifier=keyid,issuer
basicConstraints=CA:FALSE
keyUsage = digitalSignature, nonRepudiation, keyEncipherment, dataEncipherment
subjectAltName = @alt_names
[alt_names]
DNS.1 = localhost
IP.1 = 127.0.0.1
IP.2 = 10.0.2.2
IP.3 = ::1
"""


class GenerateDevCertsRunner:
    def __init__(self, repo_root: Path) -> None:
        self.cert_dir = (repo_root / "backend" / "dev-certs").resolve()
        self.env = dict(os.environ)

    def _openssl(self, argv: Sequence[str]) -> int:
        try:
            result = subprocess.run(
                ["openssl", *argv],
                env=self.env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        except FileNotFoundError:
            return 127
        except OSError:
            return 126
        return int(result.returncode)

    def _generate_leaf(self, name: str, cn: str) -> int:
        key = self.cert_dir / f"{name}.key"
        csr = self.cert_dir / f"{name}.csr"
        cert = self.cert_dir / f"{name}.pem"
        ext = self.cert_dir / f"{name}.ext"
        status = self._openssl(["genrsa", "-out", str(key), "2048"])
        if status != 0:
            return status
        ext.write_text(EXTENSION_CONTENT, encoding="utf-8")
        status = self._openssl(
            [
                "req",
                "-new",
                "-key",
                str(key),
                "-subj",
                f"/CN={cn}/O=Breakdown RS",
                "-out",
                str(csr),
            ]
        )
        if status != 0:
            return status
        status = self._openssl(
            [
                "x509",
                "-req",
                "-in",
                str(csr),
                "-CA",
                str(self.cert_dir / "ca.pem"),
                "-CAkey",
                str(self.cert_dir / "ca.key"),
                "-CAcreateserial",
                "-out",
                str(cert),
                "-days",
                str(DAYS_VALID),
                "-sha256",
                "-extfile",
                str(ext),
            ]
        )
        if status != 0:
            return status
        for leftover in (csr, ext):
            try:
                leftover.unlink()
            except OSError:
                pass
        return 0

    def run(self, args: Sequence[str]) -> int:
        if args and args[0] in ("-h", "--help"):
            print("Usage: devtool generate-dev-certs")
            print("Generate the dev CA + IdP/API leaf certificates under backend/dev-certs/.")
            return 0
        try:
            self.cert_dir.mkdir(parents=True, exist_ok=True)
        except OSError:
            return 1

        ca_key = self.cert_dir / "ca.key"
        if not ca_key.is_file():
            status = self._openssl(
                ["genrsa", "-out", str(ca_key), "4096"]
            )
            if status != 0:
                return status
        status = self._openssl(
            [
                "req",
                "-x509",
                "-new",
                "-nodes",
                "-key",
                str(ca_key),
                "-sha256",
                "-days",
                str(DAYS_VALID),
                "-subj",
                "/CN=breakdown-dev-ca/O=Breakdown RS",
                "-out",
                str(self.cert_dir / "ca.pem"),
            ]
        )
        if status != 0:
            return status

        status = self._generate_leaf("idp", "localhost")
        if status != 0:
            return status
        status = self._generate_leaf("api", "localhost")
        if status != 0:
            return status

        for key in self.cert_dir.glob("*.key"):
            try:
                os.chmod(key, 0o600)
            except OSError:
                pass
        for pem in self.cert_dir.glob("*.pem"):
            try:
                os.chmod(pem, 0o644)
            except OSError:
                pass

        print(f"Dev certs generated in {self.cert_dir}:")
        print("  ca.pem / ca.key   — dev CA (pin this in the Flutter client)")
        print("  idp.pem / idp.key — Logto HTTPS (localhost, 10.0.2.2)")
        print("  api.pem / api.key — API HTTPS (localhost, 10.0.2.2)")
        return 0


def run(args: Sequence[str], repo_root: Path) -> int:
    return GenerateDevCertsRunner(repo_root).run(args)
