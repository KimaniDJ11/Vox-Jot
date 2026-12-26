#!/usr/bin/env python3
"""Validate staged artifacts and regenerate their checksum/index after signing."""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import tarfile
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "speech-runtime"
PROTOCOL = json.loads((SOURCE / "protocol.json").read_text())
PUBLISHED = json.loads((ROOT / "src-tauri/resources/tts-runtime/speech-runtime-index.json").read_text())
MACHO_MAGIC = {b"\xfe\xed\xfa\xce", b"\xce\xfa\xed\xfe", b"\xfe\xed\xfa\xcf", b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe", b"\xbe\xba\xfe\xca"}
TARGETS = {"macos-aarch64", "macos-x64", "linux-x64", "windows-x64"}


def validate(archive_path: Path, require_signed: bool) -> dict:
    with archive_path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    frozen = next((record for record in PUBLISHED.values() if record["archive_name"] == archive_path.name), None)
    if frozen is not None and (digest != frozen["sha256"] or archive_path.stat().st_size != frozen["bytes"]):
        raise ValueError("Published Python core bytes are immutable and do not match the pinned release.")
    with tarfile.open(archive_path) as archive:
        entries = archive.getmembers()
        members = {member.name.removeprefix("./"): member for member in entries}
        if len(members) != len(entries):
            raise ValueError("Runtime archive contains duplicate paths.")
        if any(not member.isdir() and not member.isfile() for member in entries):
            raise ValueError("Runtime archive contains a link or special file.")
        if any(member.issym() or member.islnk() for member in members.values()):
            raise ValueError(f"Runtime contains links: {archive_path.name}")
        for name in members:
            path = Path(name)
            if path.is_absolute() or ".." in path.parts or "\\" in name or ":" in name or any(part.startswith("._") or part in {"__MACOSX", ".DS_Store"} for part in path.parts):
                raise ValueError(f"Unsafe or metadata path: {name}")
        manifest = json.load(archive.extractfile(members["voxjot-speech-runtime.json"]))
        protocol = json.load(archive.extractfile(members["protocol.json"]))
        if protocol != PROTOCOL or any(manifest[key] != value for key, value in PROTOCOL.items()):
            raise ValueError(f"Runtime protocol is stale: {archive_path.name}")
        target = manifest["platform_id"]
        if target not in TARGETS:
            raise ValueError(f"Unsupported runtime platform: {target}")
        expected_name = f"speech-runtime-{PROTOCOL['adapter_version']}-{target}.tar.gz"
        if archive_path.name != expected_name:
            raise ValueError(f"Runtime filename does not match its manifest: {archive_path.name}")
        python = manifest["python_windows"] if target.startswith("windows") else manifest["python_unix"]
        for required in (python, "THIRD_PARTY_NOTICES.txt"):
            if required not in members or not members[required].isfile() or members[required].size == 0:
                raise ValueError(f"Runtime is missing {required}")
        if any(name.startswith(".venv/") for name in members):
            raise ValueError("A developer virtual environment cannot be a managed artifact.")
        # Current app metadata/adapter sources are not an environment core.
        # Old sealed cores may retain archived code, but the app never loads it.
        if frozen is None and (manifest.get("role") != "python_environment_core" or any(name.startswith(("runtime/", "vox_jot_speech/")) for name in members)):
            raise ValueError("A new Python core must not embed the managed model adapter.")
        # Directly verify Mach-O payloads, rather than trusting a publisher flag.
        macho_count = 0
        if require_signed and target.startswith("macos"):
            with tempfile.TemporaryDirectory(prefix="vox-jot-runtime-signature-") as directory:
                for name, member in members.items():
                    if not member.isfile():
                        continue
                    with archive.extractfile(member) as incoming:
                        data = incoming.read()
                    if data[:4] not in MACHO_MAGIC:
                        continue
                    path = Path(directory) / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(data)
                    subprocess.run(["codesign", "--verify", "--strict", str(path)], check=True, capture_output=True)
                    signature = subprocess.run(["codesign", "-dvv", str(path)], check=True, capture_output=True, text=True).stderr
                    if "Authority=Developer ID Application:" not in signature or "Timestamp=" not in signature:
                        raise ValueError(f"Runtime Mach-O lacks timestamped Developer ID signing: {name}")
                    macho_count += 1
                if macho_count == 0:
                    raise ValueError("Managed macOS artifact contains no executable Mach-O payload.")
        return {"platform_id": target, "archive_name": archive_path.name, "sha256": digest,
                "bytes": archive_path.stat().st_size, "files": sum(member.isfile() for member in members.values()),
                **PROTOCOL, "verified_macho_files": macho_count}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("--refresh-checksums", action="store_true")
    parser.add_argument("--require-signed", action="store_true")
    parser.add_argument("--require-all", action="store_true")
    args = parser.parse_args()
    records = {}
    for archive in sorted(args.directory.glob(f"speech-runtime-{PROTOCOL['adapter_version']}-*.tar.gz")):
        record = validate(archive, args.require_signed)
        checksum = archive.with_name(archive.name + ".sha256")
        expected = f"{record['sha256']}  {archive.name}\n"
        if args.refresh_checksums:
            checksum.write_text(expected)
        elif not checksum.is_file() or checksum.read_text() != expected:
            raise ValueError(f"Runtime checksum is stale: {archive.name}")
        records[record["platform_id"]] = record
    if not records:
        raise ValueError("No versioned Speech artifacts were found.")
    if args.require_all and set(records) != TARGETS:
        raise ValueError(f"Missing Speech runtime platforms: {sorted(TARGETS - set(records))}")
    index = args.directory / "speech-runtime-index.json"
    if args.refresh_checksums:
        pending = index.with_suffix(".json.pending")
        pending.write_text(json.dumps(records, indent=2, sort_keys=True) + "\n")
        pending.replace(index)
    else:
        prior = json.loads(index.read_text())
        if set(prior) != set(records):
            raise ValueError("Runtime index and available artifacts have different platforms.")
        for target, record in records.items():
            for key in ("archive_name", "sha256", "bytes", "files", *PROTOCOL):
                if prior[target][key] != record[key]:
                    raise ValueError(f"Runtime index is stale: {target} {key}")
    print(json.dumps(records, indent=2))


if __name__ == "__main__":
    main()
