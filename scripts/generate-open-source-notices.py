#!/usr/bin/env python3
"""Generate static/open-source-notices.json for the Settings "Open-source licenses" page.

REQ-PAP-280 / DET-PAP-275 (issue #1395). The page is projected from inventories the release
already verifies, never typed by hand:

  docs/open-source-components.json   curated, non-library components, runtimes and models
  docs/rust-dependency-licenses.json every Rust library the build contains (SBOM gate)
  LICENSES/, third_party/, docs/     the license texts

Usage:
  generate-open-source-notices.py            write the file
  generate-open-source-notices.py --check    fail when the file differs or the inventory is incomplete
"""
import glob
import json
import os
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))
OUTPUT = "static/open-source-notices.json"
REQUIRED = ("id", "name", "purpose", "license", "url", "textFile")


def load(root, rel):
    with open(os.path.join(root, rel), encoding="utf-8") as handle:
        return json.load(handle)


def pinned_sources(root):
    """Every model repository and runtime repository the checkpoint manifests pin."""
    sources = set()
    for path in sorted(glob.glob(os.path.join(root, "docs", "*-checkpoint.json"))):
        with open(path, encoding="utf-8") as handle:
            manifest = json.load(handle)
        for key in ("repo", "runtime_repo"):
            if manifest.get(key):
                sources.add(manifest[key])
    return sources


def problems(root=ROOT):
    """Inventory defects, each one a sentence naming the first thing to fix."""
    found = []
    inventory = load(root, "docs/open-source-components.json")
    seen = set()
    for entry in inventory["components"]:
        for field in REQUIRED:
            if not entry.get(field):
                found.append("component %r has no %s" % (entry.get("id", "?"), field))
        if entry.get("id") in seen:
            found.append("component id %r appears twice" % entry.get("id"))
        seen.add(entry.get("id"))
    for entry in [inventory["papyrus"]] + inventory["components"]:
        text = entry.get("textFile")
        if text and not os.path.isfile(os.path.join(root, text)):
            found.append("%s: license text %s does not exist" % (entry.get("name"), text))
    covered = {source for entry in inventory["components"] for source in entry.get("sources", [])}
    covered |= {entry["source"] for entry in inventory.get("excluded", [])}
    for source in sorted(pinned_sources(root) - covered):
        found.append("pinned %s has no open-source entry (add it to docs/open-source-components.json)" % source)
    return found


def build(root=ROOT):
    inventory = load(root, "docs/open-source-components.json")
    texts = {}

    def text_key(rel):
        if rel not in texts:
            with open(os.path.join(root, rel), encoding="utf-8") as handle:
                texts[rel] = handle.read()
        return rel

    def project(entry):
        return {"name": entry["name"], "purpose": entry["purpose"], "license": entry["license"],
                "url": entry.get("url"), "textKey": text_key(entry["textFile"])}

    papyrus = project(inventory["papyrus"])
    components = [dict(id=entry["id"], **project(entry)) for entry in inventory["components"]]
    components.sort(key=lambda entry: entry["name"].lower())
    packages = load(root, "docs/rust-dependency-licenses.json")["packages"]
    libraries = sorted({(p["name"], p["version"], p["license"]) for p in packages},
                       key=lambda row: (row[0].lower(), row[1]))
    return {"schema": 1, "papyrus": papyrus, "components": components,
            "libraries": [{"name": n, "version": v, "license": l} for n, v, l in libraries],
            "texts": dict(sorted(texts.items()))}


def render(root=ROOT):
    return json.dumps(build(root), ensure_ascii=False, indent=1, sort_keys=True) + "\n"


def main(argv):
    found = problems()
    if found:
        for line in found:
            print("open-source notices: " + line, file=sys.stderr)
        return 1
    path = os.path.join(ROOT, OUTPUT)
    expected = render()
    if "--check" in argv:
        current = open(path, encoding="utf-8").read() if os.path.isfile(path) else None
        if current != expected:
            print("open-source notices: %s is stale; run scripts/generate-open-source-notices.py" % OUTPUT,
                  file=sys.stderr)
            return 1
        return 0
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(expected)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
