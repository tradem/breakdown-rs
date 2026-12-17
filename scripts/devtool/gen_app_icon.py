# SPDX-License-Identifier: AGPL-3.0
# Copyright (C) 2024-2026 Breakdown RS Contributors
# Co-authored-by: deepseek-v4.1-flash (opencode-go)
"""``devtool gen-app-icon`` — regenerate/verify launcher icon rasters."""

from __future__ import annotations

import importlib.util
import os
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Sequence

TOL = 1e-6
IDENT = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
DENSITIES = (
    ("mdpi", 48),
    ("hdpi", 72),
    ("xhdpi", 96),
    ("xxhdpi", 144),
    ("xxxhdpi", 192),
)


def _local(tag):
    return tag.rsplit("}", 1)[-1] if isinstance(tag, str) else tag


def _attrs(el):
    return {_local(k): v for k, v in el.attrib.items()}


def _mul(m, n):
    a, c, e = m[0], m[2], m[4]
    b, d, f = m[1], m[3], m[5]
    A, C, E = n[0], n[2], n[4]
    B, D, F = n[1], n[3], n[5]
    return (
        a * A + c * B,
        b * A + d * B,
        a * C + c * D,
        b * C + d * D,
        a * E + c * F + e,
        b * E + d * F + f,
    )


def _svg_matrix(transform_str):
    a, b, c, d, e, f = IDENT
    if not transform_str.strip():
        return (a, b, c, d, e, f)
    func_re = r"[A-Za-z]+\s*\([^)]*\)"
    funcs = re.findall(r"([A-Za-z]+)\s*\(([^)]*)\)", transform_str)
    leftover = re.sub(func_re, "", transform_str).replace(",", "").strip()
    if leftover:
        raise ValueError(
            f"unparsed transform text {leftover!r} in: {transform_str!r}"
        )
    for name, args in funcs:
        ws = [float(x) for x in args.replace(",", " ").split()]
        if name == "translate":
            tx = ws[0]
            ty = ws[1] if len(ws) > 1 else 0.0
            e, f = a * tx + c * ty + e, b * tx + d * ty + f
        elif name == "scale":
            sx, sy = ws[0], ws[1] if len(ws) > 1 else ws[0]
            a, b, c, d = a * sx, b * sx, c * sy, d * sy
        elif name == "matrix":
            na = a * ws[0] + c * ws[1]
            nb = b * ws[0] + d * ws[1]
            nc = a * ws[2] + c * ws[3]
            nd = b * ws[2] + d * ws[3]
            ne = a * ws[4] + c * ws[5] + e
            nf = b * ws[4] + d * ws[5] + f
            a, b, c, d, e, f = na, nb, nc, nd, ne, nf
        else:
            raise ValueError(
                f"transform op {name!r} is not representable in a "
                "VectorDrawable translate/scale group; bake it into the "
                "drawable and mirror it here: "
                f"{transform_str!r}"
            )
    return (a, b, c, d, e, f)


def _vd_matrix(at):
    tx = float(at.get("translateX", "0"))
    ty = float(at.get("translateY", "0"))
    sx = float(at.get("scaleX", "1"))
    sy = float(at.get("scaleY", "1"))
    px = float(at.get("pivotX", "0"))
    py = float(at.get("pivotY", "0"))
    return (sx, 0.0, 0.0, sy, tx + px - sx * px, ty + py - sy * py)


def _parse_svg(path):
    out = {}

    def walk(el, m, chain):
        tr = _attrs(el).get("transform", "")
        if tr:
            m = _mul(m, _svg_matrix(tr))
            chain = f"{chain} {tr}".strip()
        if _local(el.tag) == "path":
            d = _attrs(el).get("d")
            if d is not None:
                out[d] = (chain, m)
        for ch in el:
            walk(ch, m, chain)

    walk(ET.parse(path).getroot(), IDENT, "")
    return out


def _parse_vd(path):
    out = {}

    def walk(el, m, attrs):
        if _local(el.tag) == "group":
            attrs = _attrs(el)
            m = _mul(m, _vd_matrix(attrs))
        if _local(el.tag) == "path":
            d = _attrs(el).get("pathData")
            if d is not None:
                out[d] = (attrs, m)
        for ch in el:
            walk(ch, m, attrs)

    walk(ET.parse(path).getroot(), IDENT, {})
    return out


def _close(x, y):
    return abs(x - y) <= TOL * max(1.0, abs(y))


def _verify_transforms(full_svg_file, svg_file, vd_file) -> bool:
    full_svg = _parse_svg(full_svg_file)
    svg = _parse_svg(svg_file)
    vd = _parse_vd(vd_file)
    if not full_svg or not svg or not vd:
        print(
            f"ERROR: no glyph paths found (app_icon.svg={len(full_svg)}, "
            f"foreground.svg={len(svg)}, drawable={len(vd)}); cannot verify "
            "transforms",
            file=sys.stderr,
        )
        return False
    missing = (
        ({k for k in full_svg} ^ {k for k in svg})
        | ({k for k in svg} ^ {k for k in vd})
    )
    if missing:
        print(
            "ERROR: glyph path data present in only some of the files:",
            file=sys.stderr,
        )
        for d in sorted(missing):
            print(f"  {d[:60]}...", file=sys.stderr)
        return False
    bad = 0
    for d in sorted(svg):
        full_chain, _ = full_svg[d]
        chain, m_svg = svg[d]
        attrs, m_vd = vd[d]
        if full_chain != chain:
            print(
                f"ERROR: transform association drift for glyph {d[:40]}... "
                "(path->transform mapping differs between the SVGs)",
                file=sys.stderr,
            )
            print(
                f"  app_icon.svg:   {full_chain or '(identity)'}",
                file=sys.stderr,
            )
            print(
                f"  foreground.svg: {chain or '(identity)'}",
                file=sys.stderr,
            )
            bad += 1
            continue
        for i, name in enumerate("abcdef"):
            if _close(m_svg[i], m_vd[i]):
                continue
            print(
                f"ERROR: transform drift for glyph {d[:40]}...: matrix[{name}] "
                f"svg={m_svg[i]:.6f} != drawable={m_vd[i]:.6f}",
                file=sys.stderr,
            )
            print(
                f"  svg transform chain: {chain or '(identity)'}",
                file=sys.stderr,
            )
            print(
                "  drawable group: "
                f"translateX={attrs.get('translateX', '0')} "
                f"translateY={attrs.get('translateY', '0')} "
                f"scaleX={attrs.get('scaleX', '1')} "
                f"scaleY={attrs.get('scaleY', '1')}",
                file=sys.stderr,
            )
            bad += 1
            break
    if bad:
        print(f"ERROR: {bad} glyph(s) drifted (total {len(svg)})", file=sys.stderr)
        return False
    print(
        "OK: glyph path->transform association matches across the SVGs, and "
        f"{len(svg)} glyph transforms match the VectorDrawable "
        f"({Path(vd_file).name})"
    )
    return True


def _rsvg(size: int, out_path: Path, svg: Path) -> int:
    try:
        result = subprocess.run(
            [
                "rsvg-convert", "-w", str(size), "-h", str(size),
                "-o", str(out_path), str(svg),
            ],
            check=False,
        )
    except (FileNotFoundError, OSError):
        return 127
    return int(result.returncode)


def _verify_safe_zone(render: Path, label: str) -> int:
    if importlib.util.find_spec("PIL") is None:
        print(
            "WARN: safe-zone check skipped (python3 + Pillow not available): "
            f"{label}"
        )
        return 0, 0
    import math

    from PIL import Image

    try:
        img = Image.open(render).convert("RGB")
    except Exception as exc:  # noqa: BLE001
        print(f"safe-zone image error: {exc}", file=sys.stderr)
        return 1, 1
    w, h = img.size
    center = (w / 2.0, h / 2.0)
    max_r = 0.0
    pixels = img.load()
    for y in range(h):
        for x in range(w):
            if min(pixels[x, y]) > 240:
                r = math.hypot(x - center[0], y - center[1]) * 108.0 / w
                max_r = max(max_r, r)
    if max_r >= 33.0:
        print(f"FAIL: glyph radius {max_r:.2f}dp >= 33dp safe zone")
        return 1, 0
    print(f"safe zone OK ({max_r:.2f}dp < 33dp)")
    return 0, 0


def run(args: Sequence[str], repo_root: Path) -> int:
    check_only = False
    if args == ["--check"]:
        check_only = True
    elif args == ["-h"] or args == ["--help"]:
        print("Usage: devtool gen-app-icon [--check]")
        return 0
    elif args:
        print("usage: devtool gen-app-icon [--check]", file=sys.stderr)
        return 2
    repo_root = repo_root.resolve()
    flutter = repo_root / "frontend-flutter"
    icon_dir = repo_root / "design" / "app-icon"
    res_dir = flutter / "android" / "app" / "src" / "main" / "res"
    full_icon_svg = icon_dir / "app_icon.svg"
    foreground_svg = icon_dir / "foreground.svg"
    vector_drawable = res_dir / "drawable" / "ic_launcher_foreground.xml"
    adaptive_icon = res_dir / "mipmap-anydpi-v26" / "ic_launcher.xml"

    def die(message: str) -> int:
        print(f"ERROR: {message}", file=sys.stderr)
        return 1

    if shutil.which("rsvg-convert") is None:
        return die("rsvg-convert not found (install librsvg-tools / librsvg)")
    for path in (
        full_icon_svg,
        foreground_svg,
        vector_drawable,
        adaptive_icon,
        res_dir / "values" / "colors.xml",
    ):
        if not path.is_file():
            return die(f"missing icon source/resource: {path}")

    adaptive_text = adaptive_icon.read_text(encoding="utf-8")
    for element, drawable in (
        ("background", "@color/ic_launcher_background"),
        ("foreground", "@drawable/ic_launcher_foreground"),
        ("monochrome", "@drawable/ic_launcher_foreground"),
    ):
        pattern = (
            r"^\s*<" + re.escape(element)
            + r'\s+android:drawable="' + re.escape(drawable)
            + r'"\s*/>\s*$'
        )
        if not any(re.match(pattern, line) for line in adaptive_text.splitlines()):
            return die(
                f"adaptive icon layer wiring mismatch: {element} -> {drawable}"
            )

    def extract_svg_paths(path: Path) -> list[str]:
        return sorted(re.findall(r'd="[^"]*"', path.read_text(encoding="utf-8")))

    def extract_vector_paths(path: Path) -> list[str]:
        matches = re.findall(
            r'android:pathData="[^"]*"', path.read_text(encoding="utf-8")
        )
        return sorted(m.replace("android:pathData=", "d=", 1) for m in matches)

    if extract_svg_paths(full_icon_svg) != extract_svg_paths(foreground_svg):
        return die("app_icon.svg and foreground.svg glyph path data differ")
    if extract_svg_paths(foreground_svg) != extract_vector_paths(vector_drawable):
        return die(
            "foreground.svg and ic_launcher_foreground.xml glyph path data differ"
        )
    if not _verify_transforms(
        str(full_icon_svg), str(foreground_svg), str(vector_drawable)
    ):
        return die("icon SVG/VectorDrawable glyph transform drift (see above)")
    colors = (res_dir / "values" / "colors.xml").read_text(encoding="utf-8")
    if 'ic_launcher_background">#009688<' not in colors:
        return die(
            "values/colors.xml: ic_launcher_background is not #009688 "
            "(brand seed)"
        )

    def verify_safe_zone(render: Path, label: str) -> int:
        rc, failed = _verify_safe_zone(render, label)
        if failed:
            return die(f"safe-zone violation in {label} (see above)")
        return rc

    if check_only:
        with tempfile.TemporaryDirectory() as tmp:
            tmpdir = Path(tmp)
            for density, size in DENSITIES:
                out = tmpdir / f"{density}.png"
                status = _rsvg(size, out, full_icon_svg)
                if status != 0:
                    return status or 1
                committed = res_dir / f"mipmap-{density}" / "ic_launcher.png"
                if not committed.is_file() or out.read_bytes() != committed.read_bytes():
                    print(
                        f"DRIFT DETECTED in mipmap-{density}/ic_launcher.png — "
                        "regenerate with:",
                        file=sys.stderr,
                    )
                    print("  task flutter:gen-app-icon", file=sys.stderr)
                    return 1
            status = verify_safe_zone(tmpdir / "xxxhdpi.png", "legacy raster (check mode)")
            if status != 0:
                return status
            print("OK: committed icon rasters match the design sources (no drift).")
            return 0
    for density, size in DENSITIES:
        target_dir = res_dir / f"mipmap-{density}"
        target_dir.mkdir(parents=True, exist_ok=True)
        status = _rsvg(size, target_dir / "ic_launcher.png", full_icon_svg)
        if status != 0:
            return status or 1
        print(f"rendered mipmap-{density}/ic_launcher.png ({size}x{size})")
    with tempfile.TemporaryDirectory() as tmp:
        tmpdir = Path(tmp)
        for density, size in DENSITIES:
            out = tmpdir / f"{density}.png"
            status = _rsvg(size, out, full_icon_svg)
            if status != 0:
                return status or 1
            committed = res_dir / f"mipmap-{density}" / "ic_launcher.png"
            if out.read_bytes() != committed.read_bytes():
                return die(
                    f"rasterization is not deterministic for {density} — do "
                    "not commit"
                )
    status = verify_safe_zone(
        res_dir / "mipmap-xxxhdpi" / "ic_launcher.png", "regenerated raster"
    )
    if status != 0:
        return status
    print("OK: launcher icon rasters regenerated and verified.")
    return 0
