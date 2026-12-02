#!/usr/bin/env python3
"""Reject signed apps whose final host signature cannot capture microphone audio."""

import argparse
import plistlib
import subprocess
import sys


def check(app):
    # REQ-PAP-059 / DET-PAP-034: check the final bundle, not an intermediate host.
    subprocess.run(["codesign", "--verify", "--strict", app], check=True,
                   capture_output=True)
    result = subprocess.run(["codesign", "-d", "--entitlements", "-", "--xml", app],
                            check=True, capture_output=True)
    try:
        entitlements = plistlib.loads(result.stdout)
    except (ValueError, plistlib.InvalidFileException) as error:
        raise ValueError("final signed microphone entitlements are missing or invalid") from error
    if not isinstance(entitlements, dict) or entitlements.get(
            "com.apple.security.device.audio-input") is not True:
        raise ValueError("final signed com.apple.security.device.audio-input must be Boolean true")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app")
    args = parser.parse_args()
    try:
        check(args.app)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Microphone entitlement check failed: {error}", file=sys.stderr)
        return 1
    print("Final signed microphone entitlement is valid")
    return 0


if __name__ == "__main__":
    sys.exit(main())
