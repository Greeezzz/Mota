"""List which catalogue effects the source mentions, and which it does not.

The catalogue mixes three kinds of entry, and counting them as one number makes
progress look worse than it is:

- `com.alightcreative.blend.*` are not effects that go on a layer's effect
  stack at all; they are the layer's `blending="..."` attribute and live in
  `am-core/src/blend.rs`.
- `internal.*` are the halves of effects the app composes itself.
- the handful of `test*` / scaffolding ids never draw anything.
"""
import json
from pathlib import Path

root = Path("C:/Users/USER/am-studio")
ids = [e["id"] for e in json.loads((root / "data/effects.json").read_text(encoding="utf-8"))]
src = "".join(p.read_text(encoding="utf-8", errors="ignore") for p in root.glob("crates/**/*.rs"))


def kind(effect_id: str) -> str:
    if effect_id.startswith("com.alightcreative.blend."):
        return "blend"
    if ".internal." in effect_id:
        return "scaffold"
    tail = effect_id.rsplit(".", 1)[-1]
    if tail in {"test", "test2", "test3", "testblur", "layernormtest", "parenthelper"}:
        return "scaffold"
    return "effect"


blend = [i for i in ids if kind(i) == "blend"]
scaffold = [i for i in ids if kind(i) == "scaffold"]
effects = [i for i in ids if kind(i) == "effect"]

have = [i for i in effects if i in src]
missing = [i for i in effects if i not in src]
blend_have = [i for i in blend if i.rsplit(".", 1)[-1] in src]

print(f"implemented {len(have)} / {len(effects)} effects")
print(
    f"  plus {len(blend_have)} / {len(blend)} blend modes (layer attribute, not a stack effect)"
)
print(f"  plus {len(scaffold)} internal/scaffolding ids not counted")
print()
for i in have:
    print("  yes " + i)
print()
print(f"missing {len(missing)}")
for i in missing:
    print("  no  " + i)
