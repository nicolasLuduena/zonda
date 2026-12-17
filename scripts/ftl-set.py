#!/usr/bin/env python3
"""Set UI strings in both zonda-ui locale catalogs at once.

    scripts/ftl-set.py changes.json

`changes.json` maps a Fluent key to its [English, Spanish] values:

    {
      "media-import-button": ["Import media", "Importar medios"],
      "transport-reset": ["Rewind", "Inicio"]
    }

Every key must already exist exactly once in both catalogs as a single-line message; the script
stops without writing anything if one does not. Multi-line messages (plural selectors) are not
handled: edit those by hand. Acceptance tests require most keys to differ between en and es.
"""
import json
import re
import sys
from pathlib import Path

LOCALES = Path(__file__).resolve().parent.parent / "crates" / "zonda-ui" / "locales"


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    changes = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))

    updated = {}
    for index, locale in enumerate(("en", "es")):
        path = LOCALES / locale / "shell.ftl"
        text = path.read_text(encoding="utf-8")
        for key, values in changes.items():
            if not isinstance(values, list) or len(values) != 2:
                print(f"{key}: expected [en, es]", file=sys.stderr)
                return 1
            value = values[index]
            pattern = rf"(?m)^{re.escape(key)} = (.*)$"
            matches = re.findall(pattern, text)
            if len(matches) != 1:
                print(f"{locale}: `{key}` found {len(matches)} times, expected 1", file=sys.stderr)
                return 1
            if matches[0].rstrip().endswith("->"):
                print(f"{locale}: `{key}` is a multi-line message; edit it by hand", file=sys.stderr)
                return 1
            text = re.sub(pattern, lambda _m, k=key, v=value: f"{k} = {v}", text)
        updated[path] = text

    for path, text in updated.items():
        path.write_text(text, encoding="utf-8")
    print(f"updated {len(changes)} keys in en and es")
    return 0


if __name__ == "__main__":
    sys.exit(main())
