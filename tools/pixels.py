"""Print a few pixels of a rendered project, for eyeballing a fix."""
import subprocess
import sys

import numpy as np

path = sys.argv[1]
time_s = sys.argv[2] if len(sys.argv) > 2 else "0.4"
size = int(subprocess.run(
    ["ffprobe", "-v", "error", "-select_streams", "v:0",
     "-show_entries", "stream=width", "-of", "csv=p=0", path],
    capture_output=True, text=True, check=True).stdout.strip())
raw = subprocess.run(
    ["ffmpeg", "-v", "error", "-ss", time_s, "-i", path, "-frames:v", "1",
     "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
    capture_output=True, check=True).stdout
f = np.frombuffer(raw[: size * size * 3], dtype=np.uint8).reshape(size, size, 3)
h = size
print("size", size)
print("center", f[h // 2, h // 2].tolist())
print("left-mid", f[h // 2, h // 10].tolist())
print("corner", f[3, 3].tolist())
print("mean", round(float(f.mean()), 1))
