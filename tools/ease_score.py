"""Which keyframe-easing convention matches the app?

Renders the same window under a few readings of the format and scores them
against the app's own recording. Highest correlation wins; no code changes
between runs, only environment.
"""

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(__file__))
from effect_score import corr, frames  # noqa: E402

BASE = "C:/Users/USER/AppData/Local/hermes/cache/scratch"
PKG = f"{BASE}/pkg.zip"
REF = "C:/Users/USER/Downloads/WhatsApp Video 2026-12-10 at 21.28.49.mp4"
EXE = "C:/Users/USER/am-studio/target/release/am-studio.exe"
CACHE = f"{BASE}/ease"

VARIANTS = {
    "src": {},
    "dest": {"AM_EASE_SOURCE": "dest"},
    "smooth": {"AM_EASE_DEFAULT": "cubicBezier 0.42 0.0 0.58 1.0"},
    "smooth_dest": {"AM_EASE_SOURCE": "dest",
                    "AM_EASE_DEFAULT": "cubicBezier 0.42 0.0 0.58 1.0"},
    "easeout": {"AM_EASE_DEFAULT": "cubicBezier 0.0 0.0 0.58 1.0"},
    "easein": {"AM_EASE_DEFAULT": "cubicBezier 0.42 0.0 1.0 1.0"},
}

os.makedirs(CACHE, exist_ok=True)
ref = frames(REF)
rows = []
for name, env_extra in VARIANTS.items():
    out = f"{CACHE}/{name}.mp4"
    if not os.path.exists(out):
        env = dict(os.environ, **env_extra)
        subprocess.run([EXE, PKG, "--export", out, "--long-side", "720",
                        "--from", "0", "--to", "13700"],
                       check=True, env=env,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    c = corr(ref, frames(out))
    rows.append((name, c))
    print(f"{name:12s} {c:.3f}", flush=True)

rows.sort(key=lambda r: -r[1])
print("\nbest:", rows[0][0], f"{rows[0][1]:.3f}")
