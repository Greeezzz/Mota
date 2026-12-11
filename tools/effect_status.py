"""List which catalogue effects the source mentions, and which it does not."""
import json
from pathlib import Path

root = Path("C:/Users/USER/am-studio")
ids = [e["id"] for e in json.loads((root / "data/effects.json").read_text(encoding="utf-8"))]
src = "".join(
    p.read_text(encoding="utf-8", errors="ignore") for p in root.glob("crates/**/*.rs")
)
have = [i for i in ids if i in src]
missing = [i for i in ids if i not in src]

print(f"implemented {len(have)} / {len(ids)}")
for i in have:
    print("  yes " + i)
print()
print(f"missing {len(missing)}")
for i in missing:
    print("  no  " + i)
