"""Show the parameters of the catalogue effects we are about to implement."""
import json
import sys
from pathlib import Path

census = json.loads(
    Path("C:/Users/USER/am-studio/data/effects.json").read_text(encoding="utf-8")
)
want = sys.argv[1:]
for e in census:
    short = e["id"].rsplit(".", 1)[-1]
    if short in want or e["id"] in want:
        print(f"== {e['id']}  [{e['category']}] shader={e['has_shader']} multi={e['multi_pass']}")
        for p in e["params"]:
            print(f"   {p['id']:16s} {p['type']:8s} default={p.get('default')}")
        print()
