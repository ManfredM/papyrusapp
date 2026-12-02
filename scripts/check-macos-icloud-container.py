#!/usr/bin/env python3
"""Validate Papyrus's macOS iCloud document-container bundle contract."""

from __future__ import annotations

import argparse
import plistlib
import sys
from pathlib import Path


CONTAINER_ID = "iCloud.ch.manfredm.papyrus"
IDENTIFIER_KEYS = (
    "com.apple.developer.icloud-container-identifiers",
    "com.apple.developer.ubiquity-container-identifiers",
)


def _load_dictionary(path: Path, label: str) -> dict:
    try:
        value = plistlib.loads(path.read_bytes())
    except (OSError, plistlib.InvalidFileException) as error:
        raise ValueError(f"cannot read {label} plist: {path}") from error
    if not isinstance(value, dict):
        raise ValueError(f"{label} plist must contain a dictionary")
    return value


def validate_icloud_container(info: dict, entitlements: dict) -> None:
    containers = info.get("NSUbiquitousContainers")
    if not isinstance(containers, dict):
        raise ValueError("Info.plist NSUbiquitousContainers dictionary is missing")
    if set(containers) != {CONTAINER_ID}:
        raise ValueError(
            "Info.plist NSUbiquitousContainers must declare exactly " + CONTAINER_ID
        )

    declaration = containers[CONTAINER_ID]
    if not isinstance(declaration, dict):
        raise ValueError(f"Info.plist {CONTAINER_ID} declaration must be a dictionary")
    expected = {
        "NSUbiquitousContainerIsDocumentScopePublic": True,
        "NSUbiquitousContainerName": "Papyrus",
        "NSUbiquitousContainerSupportedFolderLevels": "Any",
    }
    if set(declaration) != set(expected):
        raise ValueError(
            f"Info.plist {CONTAINER_ID} declaration must contain exactly "
            + ", ".join(expected)
        )
    for key, expected_value in expected.items():
        if declaration.get(key) != expected_value:
            raise ValueError(
                f"Info.plist {key} must equal {expected_value!r} for {CONTAINER_ID}"
            )

    for key in IDENTIFIER_KEYS:
        value = entitlements.get(key)
        if value != [CONTAINER_ID]:
            raise ValueError(f"entitlements {key} must contain exactly {CONTAINER_ID}")
    if entitlements.get("com.apple.developer.icloud-services") != ["CloudDocuments"]:
        raise ValueError(
            "entitlements com.apple.developer.icloud-services must contain exactly CloudDocuments"
        )


def check_app(app: Path, entitlements_file: Path) -> None:
    info = _load_dictionary(app / "Contents" / "Info.plist", "Info.plist")
    entitlements = _load_dictionary(entitlements_file, "entitlements")
    validate_icloud_container(info, entitlements)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--entitlements-file", type=Path, required=True)
    args = parser.parse_args()
    try:
        check_app(args.app, args.entitlements_file)
    except ValueError as error:
        print(f"iCloud container validation failed: {error}", file=sys.stderr)
        return 1
    print("macOS iCloud document-container metadata is valid")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
