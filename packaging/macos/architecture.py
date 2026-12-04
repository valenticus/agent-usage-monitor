#!/usr/bin/env python3
"""Validate that a bundle's main app and helper have identical Mach-O slices."""

from __future__ import annotations

import argparse
import re
import subprocess
import sys

SUPPORTED = {"x86_64", "arm64"}


def parse_arches(output: str) -> frozenset[str]:
    arches = output.split()
    if not arches or len(arches) != len(set(arches)) or not set(arches) <= SUPPORTED:
        raise ValueError(f"invalid or unsupported architecture list: {output!r}")
    return frozenset(arches)


def validate_pair(main: str, helper: str, expected: str | None = None) -> frozenset[str]:
    main_arches = parse_arches(main)
    helper_arches = parse_arches(helper)
    if main_arches != helper_arches:
        raise ValueError(
            f"main architectures {sorted(main_arches)} do not match helper {sorted(helper_arches)}"
        )
    if expected is not None:
        expected_arches = parse_arches(expected)
        if main_arches != expected_arches:
            raise ValueError(
                f"binary architectures {sorted(main_arches)} do not match expected build set {sorted(expected_arches)}"
            )
    return main_arches


def lipo_arches(path: str) -> str:
    return subprocess.check_output(["/usr/bin/lipo", "-archs", path], text=True).strip()


def parse_macho_minimums(output: str) -> frozenset[str]:
    versions = re.findall(
        r"cmd LC_(?:BUILD_VERSION|VERSION_MIN_MACOSX).*?(?:minos|version)\s+([0-9]+(?:\.[0-9]+){1,2})",
        output,
        re.DOTALL,
    )
    if not versions:
        raise ValueError("Mach-O deployment target could not be determined")
    return frozenset(versions)


def validate_minimum(path: str, expected: str) -> None:
    output = subprocess.check_output(["/usr/bin/otool", "-arch", "all", "-l", path], text=True)
    found = parse_macho_minimums(output)
    if found != {expected}:
        raise ValueError(f"{path} deployment targets {sorted(found)} do not match bundle minimum {expected}")


def parse_team_id(output: str) -> str:
    match = re.search(r"^TeamIdentifier=(.+)$", output, re.MULTILINE)
    if not match or match.group(1) == "not set":
        raise ValueError("code signature has no Apple Team ID")
    return match.group(1)


def validate_team_id(actual: str, expected: str, path: str) -> None:
    if actual != expected:
        raise ValueError(f"{path} Team ID {actual} does not match expected {expected}")


def validate_team(main: str, helper: str, app: str, expected: str) -> None:
    if expected == "-":
        return
    for path in (main, helper, app):
        output = subprocess.check_output(
            ["/usr/bin/codesign", "-dv", "--verbose=4", path],
            text=True,
            stderr=subprocess.STDOUT,
        )
        team = parse_team_id(output)
        validate_team_id(team, expected, path)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("main")
    parser.add_argument("helper")
    parser.add_argument("app")
    parser.add_argument("minimum")
    parser.add_argument("expected_arches", help="space-separated expected slice set")
    parser.add_argument("expected_team", help="expected Team ID, or '-' for ad-hoc signing")
    args = parser.parse_args()
    try:
        arches = validate_pair(lipo_arches(args.main), lipo_arches(args.helper), args.expected_arches)
        validate_minimum(args.main, args.minimum)
        validate_minimum(args.helper, args.minimum)
        validate_team(args.main, args.helper, args.app, args.expected_team)
    except (OSError, subprocess.CalledProcessError, ValueError) as error:
        print(f"architecture validation failed: {error}", file=sys.stderr)
        return 1
    print("Matching executable architectures: " + ", ".join(sorted(arches)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
