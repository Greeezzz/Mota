#!/usr/bin/env python3
"""Rebuild data/effects.json from an Alight Motion APK.

Usage:
    python tools/extract_effects.py path/to/base.apk [-o data/effects.json]

Reads `assets/effects/*.xml` and records the interface facts a reimplementation
needs: effect id, display-name key, category, flags and the parameter list.
Shader bodies and scripts are deliberately not copied.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
import zipfile
from pathlib import Path

PARAM_TAGS = (
    "spinner|slider|switch|color|selector|point|xyz|orient|texture|float|tip|hue-disc"
)


def attr(head: str, key: str) -> str | None:
    m = re.search(rf'{key}="([^"]*)"', head)
    return m.group(1) if m else None


def parse_effect(name: str, text: str) -> dict | None:
    m = re.search(r"<effect\b([^>]*)>", text)
    if not m:
        return None
    head = m.group(1)
    effect_id = attr(head, "id")
    if not effect_id:
        return None

    params = []
    body = text[m.end():]
    block = re.search(r"<params>(.*?)</params>", body, re.S)
    if block:
        for pm in re.finditer(rf"<({PARAM_TAGS})\b([^>]*)/?>", block.group(1)):
            ptype, pattrs = pm.group(1), pm.group(2)
            pid = attr(pattrs, "id")
            if pid:
                params.append(
                    {"type": ptype, "id": pid, "default": attr(pattrs, "default")}
                )

    return {
        "file": name.rsplit("/", 1)[-1],
        "id": effect_id,
        "name": attr(head, "name"),
        "category": attr(head, "category"),
        "internal": attr(head, "internal") == "true",
        "auto_transform": attr(head, "auto-transform") == "true",
        "has_shader": "<shader" in text,
        "has_script": 'lang="js"' in text,
        "multi_pass": "<passes>" in text,
        "params": params,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("apk", type=Path)
    ap.add_argument("-o", "--output", type=Path, default=Path("data/effects.json"))
    args = ap.parse_args()

    if not args.apk.exists():
        print(f"error: {args.apk} not found", file=sys.stderr)
        return 1

    effects = []
    with zipfile.ZipFile(args.apk) as apk:
        names = [n for n in apk.namelist() if re.fullmatch(r"assets/effects/[^/]+\.xml", n)]
        for name in sorted(names):
            text = apk.read(name).decode("utf-8", "ignore")
            parsed = parse_effect(name, text)
            if parsed:
                effects.append(parsed)

    if not effects:
        print("error: no effect definitions found in that APK", file=sys.stderr)
        return 1

    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(effects, indent=1), encoding="utf-8")

    params = sum(len(e["params"]) for e in effects)
    print(f"{len(effects)} effects, {params} params -> {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
