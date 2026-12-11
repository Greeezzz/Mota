"""Which catalogue effects have no implementation yet?

Reads the census of 315 effect ids and the ids that appear in the Rust source,
then prints the gaps grouped by family so the next batch can be chosen by family
instead of by alphabet.
"""
import json
import re
from collections import Counter
from pathlib import Path

root = Path("C:/Users/USER/am-studio")
census = json.loads((root / "data/effects.json").read_text(encoding="utf-8"))
all_ids = [e["id"] for e in census]

source = ""
for path in root.glob("crates/**/*.rs"):
    source += path.read_text(encoding="utf-8", errors="ignore")
implemented = {i for i in all_ids if i in source}

missing = [i for i in all_ids if i not in implemented]
print(f"{len(implemented)} implemented / {len(all_ids)} in the catalogue, {len(missing)} missing")

family = Counter()
for i in missing:
    parts = i.split(".")
    family[".".join(parts[:2])] += 1
print("\nmissing by family:")
for name, n in family.most_common():
    print(f"  {n:3d}  {name}")

print("\nmissing ids:")
for i in missing:
    print("  " + i)
