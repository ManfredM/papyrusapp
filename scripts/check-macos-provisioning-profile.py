#!/usr/bin/env python3
"""Validate a macOS direct-distribution profile against requested or signed entitlements."""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import plistlib
import subprocess
import sys
import tempfile
from pathlib import Path


RESTRICTED_PREFIXES = (
    "com.apple.developer.icloud-",
    "com.apple.developer.ubiquity-",
)


def _utc(value: dt.datetime) -> dt.datetime:
    if value.tzinfo is None:
        return value.replace(tzinfo=dt.timezone.utc)
    return value.astimezone(dt.timezone.utc)


def _one_string(value, name: str) -> str:
    if not isinstance(value, list) or len(value) != 1 or not isinstance(value[0], str):
        raise ValueError(f"profile {name} must contain exactly one value")
    return value[0]


def validate_profile(
    profile: dict,
    requested: dict,
    *,
    bundle_id: str,
    certificate_sha1: str,
    now: dt.datetime | None = None,
) -> None:
    if profile.get("ProvisionsAllDevices") is not True:
        raise ValueError("profile must be a MAC_APP_DIRECT profile for all devices")
    if "OSX" not in profile.get("Platform", []):
        raise ValueError("profile Platform must include OSX")
    expiry = profile.get("ExpirationDate")
    if not isinstance(expiry, dt.datetime) or _utc(expiry) <= _utc(now or dt.datetime.now(dt.timezone.utc)):
        raise ValueError("profile is expired or has no valid expiration date")

    team = _one_string(profile.get("TeamIdentifier"), "TeamIdentifier")
    prefix = _one_string(profile.get("ApplicationIdentifierPrefix"), "ApplicationIdentifierPrefix")
    if team != prefix:
        raise ValueError("profile team and application identifier prefix differ")

    entitlements = profile.get("Entitlements")
    if not isinstance(entitlements, dict):
        raise ValueError("profile entitlements are missing")
    app_identifier = entitlements.get("com.apple.application-identifier")
    if app_identifier != f"{team}.{bundle_id}":
        raise ValueError("profile application identifier does not match the Papyrus bundle")
    if entitlements.get("com.apple.developer.team-identifier") != team:
        raise ValueError("profile entitlement team does not match TeamIdentifier")

    actual_fingerprints = {
        hashlib.sha1(bytes(certificate)).hexdigest().upper()
        for certificate in profile.get("DeveloperCertificates", [])
        if isinstance(certificate, (bytes, bytearray))
    }
    expected_fingerprint = certificate_sha1.replace(" ", "").upper()
    if expected_fingerprint not in actual_fingerprints:
        raise ValueError("profile does not authorize the selected Developer ID certificate")

    restricted = {
        key: value
        for key, value in requested.items()
        if key.startswith(RESTRICTED_PREFIXES)
    }
    if restricted and entitlements.get(
        "com.apple.developer.icloud-container-environment"
    ) != "Production":
        raise ValueError("profile must authorize the Production iCloud environment")
    for key, value in restricted.items():
        permitted = entitlements.get(key)
        if isinstance(value, list):
            if permitted == "*":
                continue
            if not isinstance(permitted, list) or not set(value).issubset(permitted):
                raise ValueError(f"profile does not authorize requested {key}")
        elif permitted != value:
            raise ValueError(f"profile does not authorize requested {key}")


def decode_profile(path: Path) -> dict:
    attempts = [
        ["security", "cms", "-D", "-i", str(path)],
        ["openssl", "smime", "-inform", "der", "-verify", "-noverify", "-in", str(path)],
    ]
    errors = []
    for command in attempts:
        result = subprocess.run(command, capture_output=True)
        if result.returncode == 0:
            try:
                decoded = plistlib.loads(result.stdout)
            except plistlib.InvalidFileException as error:
                errors.append(str(error))
                continue
            if isinstance(decoded, dict):
                return decoded
        errors.append(result.stderr.decode("utf-8", "replace").strip())
    raise ValueError("cannot decode provisioning profile: " + "; ".join(filter(None, errors)))


def signed_entitlements(app: Path) -> dict:
    with tempfile.TemporaryDirectory() as directory:
        output = Path(directory) / "entitlements.plist"
        subprocess.run(
            ["codesign", "-d", f"--entitlements={output}", "--xml", str(app)],
            check=True,
            capture_output=True,
        )
        if not output.is_file():
            raise ValueError("final app has no valid XML entitlement blob")
        try:
            value = plistlib.loads(output.read_bytes())
        except plistlib.InvalidFileException as error:
            raise ValueError("final app has no valid XML entitlement blob") from error
        if not isinstance(value, dict):
            raise ValueError("final app entitlements are not a dictionary")
        return value


def signing_certificate_sha1(app: Path) -> str:
    with tempfile.TemporaryDirectory() as directory:
        prefix = Path(directory) / "cert"
        subprocess.run(
            ["codesign", "-d", f"--extract-certificates={prefix}", str(app)],
            check=True,
            capture_output=True,
        )
        leaf = Path(f"{prefix}0")
        if not leaf.is_file():
            raise ValueError("final app signature has no extractable signing certificate")
        return hashlib.sha1(leaf.read_bytes()).hexdigest().upper()


def check_app(app: Path, entitlements_file: Path) -> None:
    subprocess.run(
        ["codesign", "--verify", "--deep", "--strict", str(app)],
        check=True,
        capture_output=True,
    )
    info = plistlib.loads((app / "Contents" / "Info.plist").read_bytes())
    bundle_id = info.get("CFBundleIdentifier")
    if not isinstance(bundle_id, str) or not bundle_id:
        raise ValueError("app has no bundle identifier")
    requested = plistlib.loads(entitlements_file.read_bytes())
    signed = signed_entitlements(app)
    for key, value in requested.items():
        if signed.get(key) != value:
            raise ValueError(f"final signature does not retain requested {key}")
    profile_path = app / "Contents" / "embedded.provisionprofile"
    if not profile_path.is_file():
        raise ValueError("Contents/embedded.provisionprofile is missing")
    validate_profile(
        decode_profile(profile_path),
        signed,
        bundle_id=bundle_id,
        certificate_sha1=signing_certificate_sha1(app),
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", type=Path)
    parser.add_argument("--entitlements-file", type=Path, required=True)
    parser.add_argument("--bundle-id", default="ch.manfredm.papyrus")
    parser.add_argument("--certificate-sha1")
    parser.add_argument("--app", type=Path)
    args = parser.parse_args()
    try:
        if args.app:
            if args.profile or args.certificate_sha1:
                parser.error("--app cannot be combined with --profile or --certificate-sha1")
            check_app(args.app, args.entitlements_file)
        else:
            if not args.profile or not args.certificate_sha1:
                parser.error("preflight requires --profile and --certificate-sha1")
            requested = plistlib.loads(args.entitlements_file.read_bytes())
            validate_profile(
                decode_profile(args.profile),
                requested,
                bundle_id=args.bundle_id,
                certificate_sha1=args.certificate_sha1,
            )
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"macOS provisioning-profile check failed: {error}", file=sys.stderr)
        return 1
    print("macOS restricted-entitlement provisioning is valid")
    return 0


if __name__ == "__main__":
    sys.exit(main())
