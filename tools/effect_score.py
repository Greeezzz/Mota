"""Which effect is hurting the render?

Renders the preset once per effect with that effect disabled, then correlates
every frame against the app's own output. An effect whose removal *raises* the
correlation is the one being drawn wrong — no guessing about which approximation
matters, and the ranking says what to fix first.

    python tools/effect_score.py <package> <reference.mp4> [--long-side 720]
"""

import argparse
import json
import os
import subprocess
import sys

import numpy as np

EFFECTS = [
    "motionblur4",
    "exposure",
    "randomdisplace",
    "oscillate3",
    "sharpen",
    "lift",
    "fade",
    "satvib",
]
W, H = 120, 214


def render(pkg, out, long_side, skip=None):
    env = dict(os.environ)
    if skip:
        env["AM_SKIP_FX"] = skip
    cmd = [
        "am-studio", pkg, "--export", out,
        "--long-side", str(long_side), "--from", "0", "--to", "13700",
    ]
    exe = os.path.join("target", "release", "am-studio.exe")
    cmd[0] = exe
    subprocess.run(cmd, check=True, env=env,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def frames(path):
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", path, "-vf", f"fps=4,scale={W}:{H}",
         "-f", "rawvideo", "-pix_fmt", "gray", "-"],
        capture_output=True, check=True).stdout
    n = len(raw) // (W * H)
    return np.frombuffer(raw[: n * W * H], dtype=np.uint8).reshape(n, H, W).astype(np.float32)


def corr(a, b):
    """Mean per-frame correlation, skipping frames one side does not have."""
    n = min(len(a), len(b))
    out = []
    for i in range(n):
        x, y = a[i].ravel(), b[i].ravel()
        if x.std() < 1e-6 or y.std() < 1e-6:
            continue
        x = (x - x.mean()) / x.std()
        y = (y - y.mean()) / y.std()
        out.append(float((x * y).mean()))
    return float(np.mean(out)) if out else float("nan")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("package")
    ap.add_argument("reference")
    ap.add_argument("--long-side", type=int, default=720)
    ap.add_argument("--cache", default="C:/Users/USER/AppData/Local/hermes/cache/scratch/fx")
    args = ap.parse_args()

    os.makedirs(args.cache, exist_ok=True)
    ref = frames(args.reference)

    def score(label, skip):
        out = os.path.join(args.cache, f"{label}.mp4")
        if not os.path.exists(out):
            render(args.package, out, args.long_side, skip)
        return corr(ref, frames(out))

    base = score("base", None)
    rows = []
    for effect in EFFECTS:
        c = score(effect, effect)
        rows.append((effect, c, c - base))
    rows.sort(key=lambda r: -r[2])

    print(f"baseline correlation {base:.3f} (all effects on)")
    print(f"{'effect':16s} {'with it off':>12s} {'gain':>7s}")
    for name, c, gain in rows:
        print(f"{name:16s} {c:12.3f} {gain:+7.3f}")
    json.dump({"baseline": base, "rows": rows},
              open(os.path.join(args.cache, "score.json"), "w"), indent=1)


if __name__ == "__main__":
    sys.exit(main())
