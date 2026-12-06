#!/usr/bin/env python3
"""Regenerate the metadata-only catalog from the pinned Heimdall-Apps checkout."""
import json
from pathlib import Path
import subprocess
import sys

PIN = "7530e520925652ef179a6303a1dfeda308652f7a"
FIELDS = ("appid", "name", "website", "description", "tile_background", "enhanced", "icon")
source = Path(sys.argv[1])
head = subprocess.check_output(["git", "-C", source, "rev-parse", "HEAD"], text=True).strip()
if head != PIN or subprocess.check_output(["git", "-C", source, "status", "--porcelain"]):
    raise SystemExit("Expected a clean checkout at " + PIN)
catalog = []
for manifest in sorted(source.glob("*/app.json")):
    data = json.loads(manifest.read_bytes())
    catalog.append({**{key: data[key] for key in FIELDS}, "class": manifest.parent.name})
if len(catalog) != 701 or len({app["appid"] for app in catalog}) != 701:
    raise SystemExit("Expected 701 unique catalog identities")
output = Path(__file__).resolve().parents[1] / "crates/oxdall/resources/catalog.json"
output.write_text(json.dumps(catalog, separators=(",", ":"), ensure_ascii=False) + "\n", encoding="utf-8")
