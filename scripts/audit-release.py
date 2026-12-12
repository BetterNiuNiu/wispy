#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Reject source checkout paths in every PE payload of a release archive."""
import argparse
import io
import json
from pathlib import Path
import re
import zipfile


def build_path_matches(data, repository):
    root = str(repository).replace("\\", "/").casefold()
    folder = re.escape(repository.name)
    # A scheme's final letter (for example the s in https://) is not a drive.
    drive_path = re.compile(r"(?<![a-z])[a-z]:[/\\][^\x00-\x1f\"<>|]*" + folder, re.IGNORECASE)
    matches = []
    # Wide strings can start at either byte alignment in PE sections.
    for encoding, payload in [("utf-8", data), ("utf-16-le", data), ("utf-16-le+1", data[1:])]:
        text = payload.decode(encoding.split("+")[0], errors="ignore")
        normalized = re.sub(r"[/\\]+", "/", text).casefold()
        if root in normalized:
            matches.append({"encoding": encoding, "kind": "repository_root"})
        if drive_path.search(text):
            matches.append({"encoding": encoding, "kind": "drive_path_with_repository_name"})
    return matches


def is_pe(data):
    if len(data) < 64 or data[:2] != b"MZ":
        return False
    offset = int.from_bytes(data[60:64], "little")
    return data[offset:offset + 4] == b"PE\0\0"


def audit_archive(archive, repository):
    checked, matches = [], []

    def scan(container, label):
        with zipfile.ZipFile(container) as bundle:
            for entry in bundle.infolist():
                if entry.is_dir():
                    continue
                name = label + entry.filename
                data = bundle.read(entry)
                if is_pe(data):
                    checked.append(name)
                    matches.extend({"path": name, **hit} for hit in build_path_matches(data, repository))
                elif entry.filename.lower().endswith((".exe", ".dll", ".sys")):
                    raise ValueError(f"Invalid PE payload: {name}")
                if zipfile.is_zipfile(io.BytesIO(data)):
                    scan(io.BytesIO(data), name + "!")

    scan(archive, "")
    if not checked:
        raise ValueError("Release archive contains no PE files")
    return {"pe_files": checked, "build_path_matches": matches}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    result = audit_archive(args.archive, Path(__file__).resolve().parent.parent)
    print(json.dumps(result, indent=2))
    return bool(result["build_path_matches"])


if __name__ == "__main__":
    raise SystemExit(main())
