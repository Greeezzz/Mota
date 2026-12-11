"""Group what is still missing so the answer is a list, not a feeling."""
import json
from pathlib import Path

root = Path("C:/Users/USER/am-studio")
ids = [e["id"] for e in json.loads((root / "data/effects.json").read_text(encoding="utf-8"))]
src = "".join(p.read_text(encoding="utf-8", errors="ignore") for p in root.glob("crates/**/*.rs"))


def kind(i: str) -> str:
    if i.startswith("com.alightcreative.blend."):
        return "blend"
    if ".internal." in i:
        return "scaffold"
    tail = i.rsplit(".", 1)[-1]
    if tail in {"test", "test2", "test3", "testblur", "layernormtest", "parenthelper"}:
        return "scaffold"
    return "effect"


missing = [i for i in ids if kind(i) == "effect" and i not in src]

groups = {
    "repeat (layer duplication)": ["repeat"],
    "3D shapes": [
        "cube", "cylinder", "ellipsoid", "extrude", "heart", "heart2", "hexprism",
        "hollowbox", "octahedron", "plus", "pyramid", "ring", "starpoly", "starprism",
        "torus", "triprism", "triprism2", "spherize", "spherize2", "360-reorient-sphere",
        "vrplayer", "vrcombined", "orient", "ribbon", "star",
    ],
    "blur family": [
        "lensblur", "lensblur2", "zoomblur3", "chromaticzoomblur", "chromaticvortexblur",
        "warpblur", "innerblur", "maskblur", "testblur", "radialblur",
    ],
    "hex family": ["hexarray", "hexrotate", "hexshift", "hextile"],
    "gradients / drawing": [
        "gradientoverlay", "gradientoverlay2", "fourcolorgradient", "contourgrad", "contour",
        "contourstrips", "highlightshadow", "irridescence", "irridescence2", "spotcolor3",
        "drawing.progress", "drawing.strokecolor", "drawing.stroketaper",
    ],
    "color / grade left": [
        "spectralmap", "rgb-mixer", "channelmap", "channelmaphsv", "coloradj2",
        "replacecolor2", "fix", "diff", "ominodiff", "bumpmap", "bumpmap2",
    ],
    "matte / mask / edges": [
        "feather", "mattechoke", "mattefringe", "differencematte", "solidmatte",
        "smoothedges", "roughenedges", "fillbehind", "smoothbevel", "spill-cleanup",
        "chromakey-adv",
    ],
    "transitions / wipes": [
        "wipe", "wipe2", "radialwipe", "pagecurl", "flip4", "glass", "glass2",
        "ominoglass", "curl", "bendwarp",
    ],
    "noise / texture": [
        "blocknoise", "blocknoise2", "turbulence", "turbulence2", "volumetricclouds",
        "grunge", "streaks", "streaks-spin", "streaks-zoom", "streakstrips",
        "ridges", "ridges2", "jitter2", "perlindisplace2", "displacemap", "displacemap2",
        "displacemap3", "displacemaprad", "gradientdisplace", "lensflare", "lightning",
        "energybeam", "electricedges", "magnifybg", "shapefield", "simplestars",
        "simplestars2", "counter", "timecode", "timequant", "lazybones",
    ],
    "position / path": [
        "movealongpath", "movealongpath2", "movealongpath3", "shakeparts", "growparts",
        "morphpath", "mosaic2", "mosaic3", "tilerotate", "tilerotate2", "tileshift",
        "tileshift2", "radialrays2", "starfield4",
    ],
    "text left": ["texttransform", "textrand", "fonttest", "texttransform2"],
}

seen = set()
for name, tails in groups.items():
    hits = [m for m in missing if m.rsplit(".", 1)[-1] in tails]
    for h in hits:
        seen.add(h)
    if hits:
        print(f"{name}: {len(hits)}")
        for h in hits:
            print("   " + h.rsplit(".", 1)[-1])

rest = [m for m in missing if m not in seen]
print(f"other: {len(rest)}")
for m in rest:
    print("   " + m.rsplit(".", 1)[-1])
print(f"\ntotal missing {len(missing)} of {len([i for i in ids if kind(i) == 'effect'])}")
