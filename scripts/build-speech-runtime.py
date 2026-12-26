#!/usr/bin/env python3
"""Build versioned, self-contained Speech artifacts without executing target code."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import posixpath
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "speech-runtime"
PROTOCOL = json.loads((SOURCE / "protocol.json").read_text())
PUBLISHED = json.loads((ROOT / "src-tauri/resources/tts-runtime/speech-runtime-index.json").read_text())
TARGETS = {
    "macos-aarch64": ("aarch64-apple-darwin", ["macosx_11_0_arm64"]),
    "macos-x64": ("x86_64-apple-darwin", ["macosx_10_15_x86_64"]),
    "linux-x64": ("x86_64-unknown-linux-gnu", ["manylinux_2_17_x86_64", "manylinux2014_x86_64", "manylinux_2_28_x86_64"]),
    "windows-x64": ("x86_64-pc-windows-msvc", ["win_amd64"]),
}
SOURCE_FILES = ("README.md", "requirements.txt", "protocol.json")


def sha256(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def request(url: str, headers: dict | None = None) -> bytes:
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers or {}), timeout=60) as response:
        return response.read()


def standalone_python(target: str, cache: Path) -> tuple[Path, dict]:
    release_tag = os.environ.get("SPEECH_RUNTIME_PYTHON_BUILD_RELEASE", "20260718")
    headers = {"User-Agent": "vox-jot-speech-runtime-builder", "Accept": "application/vnd.github+json"}
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    release = json.loads(request(
        f"https://api.github.com/repos/astral-sh/python-build-standalone/releases/tags/{release_tag}", headers
    ))
    assets = release["assets"]
    candidates = [asset for asset in assets if asset["name"].startswith("cpython-3.11.") and f"-{target}-" in asset["name"]]
    asset = next((asset for suffix in ("install_only_stripped.tar.gz", "install_only.tar.gz")
                  for asset in candidates if asset["name"].endswith(suffix)), None)
    if asset is None:
        raise RuntimeError(f"Pinned standalone Python {release_tag} has no {target} artifact.")
    checksums_asset = next(asset for asset in assets if asset["name"] == "SHA256SUMS")
    checksums = request(checksums_asset["browser_download_url"]).decode()
    expected = next(line.split()[0] for line in checksums.splitlines()
                    if line.split()[-1].lstrip("*") == asset["name"])
    archive = cache / asset["name"]
    if not archive.exists():
        print(f"Downloading {asset['name']}", flush=True)
        pending = archive.with_suffix(archive.suffix + ".pending")
        try:
            with urllib.request.urlopen(asset["browser_download_url"], timeout=60) as incoming, pending.open("wb") as outgoing:
                shutil.copyfileobj(incoming, outgoing)
            if sha256(pending) != expected:
                raise RuntimeError(f"Pinned interpreter checksum failed: {asset['name']}")
            pending.replace(archive)
        finally:
            pending.unlink(missing_ok=True)
    if sha256(archive) != expected:
        raise RuntimeError(f"Cached interpreter checksum failed: {asset['name']}")
    return archive, {"asset": asset["name"], "sha256": expected, "release": release_tag}


def install_wheels(site_packages: Path, wheels: Path, wheel_platforms: list[str]) -> list[dict]:
    command = [sys.executable, "-m", "pip", "download", "--only-binary=:all:", "--python-version", "311",
               "--implementation", "cp", "--abi", "cp311", "--dest", str(wheels), "-r", str(SOURCE / "requirements.txt")]
    for wheel_platform in wheel_platforms:
        command.extend(["--platform", wheel_platform])
    subprocess.run(command, check=True)
    site_packages.mkdir(parents=True, exist_ok=True)
    records = []
    for wheel in sorted(wheels.glob("*.whl")):
        extract_wheel(wheel, site_packages)
        records.append({"file": wheel.name, "sha256": sha256(wheel)})
    return records


def extract_wheel(wheel: Path, site_packages: Path) -> None:
    with zipfile.ZipFile(wheel) as archive:
        for member in archive.infolist():
            relative = Path(member.filename)
            if relative.is_absolute() or ".." in relative.parts or "\\" in member.filename or ":" in member.filename:
                raise RuntimeError(f"Unsafe wheel member in {wheel.name}")
            if any(part.endswith(".data") for part in relative.parts):
                raise RuntimeError(f"Unsupported wheel data layout: {wheel.name}")
        archive.extractall(site_packages)


def clean_tree(root: Path) -> None:
    for path in sorted(root.rglob("*"), key=lambda path: len(path.parts), reverse=True):
        if path.name in {"__pycache__", "__MACOSX", ".DS_Store"} or path.name.startswith("._") or path.suffix == ".pyc":
            if path.is_dir():
                shutil.rmtree(path)
            else:
                path.unlink(missing_ok=True)
        elif path.is_symlink():
            target = path.resolve(strict=True)
            if not target.is_relative_to(root.resolve()):
                raise RuntimeError(f"Interpreter link escapes the staged runtime: {path}")
            path.unlink()
            if target.is_dir():
                shutil.copytree(target, path, symlinks=False)
            else:
                shutil.copy2(target, path)


def copy_runtime_sources(staging: Path) -> None:
    # Package declared code/assets, never a developer's dotenv, output, test
    # data, model cache or virtual environment accidentally left in checkout.
    staging.mkdir()
    for name in SOURCE_FILES:
        shutil.copy2(SOURCE / name, staging / name)


def extract_interpreter(archive_path: Path, destination: Path) -> None:
    # Never materialize symlinks in staging. Resolve published interpreter
    # aliases to regular copies, validating every link chain against the root.
    # Terminal databases are unnecessary in this headless app runtime. Their
    # case-sensitive aliases cannot be represented on macOS case-insensitive
    # volumes. Executable/runtime aliases must resolve without escaping.
    with tarfile.open(archive_path) as archive:
        members = {member.name: member for member in archive.getmembers()
                   if not member.name.startswith("python/share/terminfo/")}
        archive.extractall(destination, members=[member for member in members.values()
                                               if not member.issym() and not member.islnk()], filter="data")
        def resolve(name: str, visited: set[str]) -> Path:
            if name in visited or name not in members:
                raise RuntimeError(f"Unresolvable interpreter alias: {name}")
            member = members[name]
            if not member.issym() and not member.islnk():
                return destination / name
            if member.linkname.startswith("/"):
                raise RuntimeError(f"Absolute interpreter alias: {name}")
            relative = member.linkname if member.islnk() else posixpath.join(posixpath.dirname(name), member.linkname)
            target = posixpath.normpath(relative)
            if not target.startswith("python/"):
                raise RuntimeError(f"Interpreter alias escapes its root: {name}")
            return resolve(target, visited | {name})

        for name, member in members.items():
            if member.issym() or member.islnk():
                target = resolve(name, set())
                path = destination / name
                path.parent.mkdir(parents=True, exist_ok=True)
                if target.is_dir():
                    shutil.copytree(target, path)
                else:
                    shutil.copy2(target, path)


def reuse_published_core(target: str, output: Path) -> dict | None:
    record = PUBLISHED.get(target)
    if record is None or record["adapter_version"] != PROTOCOL["adapter_version"]:
        return None
    destination = output / record["archive_name"]
    def verify(path):
        if path.stat().st_size != record["bytes"] or sha256(path) != record["sha256"]:
            raise RuntimeError("A published Python core revision is immutable and its bytes do not match the pinned release. Bump the core revision before rebuilding dependencies.")
    if destination.exists():
        verify(destination)
        (output / (record["archive_name"] + ".sha256")).write_text(f"{record['sha256']}  {record['archive_name']}\n")
        return dict(record)
    source = ROOT / "src-tauri/resources/tts-runtime" / record["archive_name"]
    pending = destination.with_suffix(destination.suffix + ".pending")
    try:
        if source.is_file():
            verify(source)
            shutil.copy2(source, pending)
        else:
            url = "https://huggingface.co/IrieDinamik/vox-jot-models/resolve/main/tts/releases/" + record["archive_name"]
            with urllib.request.urlopen(url, timeout=60) as incoming, pending.open("wb") as outgoing:
                shutil.copyfileobj(incoming, outgoing)
        verify(pending)
        pending.replace(destination)
    finally:
        pending.unlink(missing_ok=True)
    (output / (record["archive_name"] + ".sha256")).write_text(f"{record['sha256']}  {record['archive_name']}\n")
    print(f"Reused immutable published Python core {record['archive_name']}. Bump the core revision for dependency changes.", flush=True)
    return dict(record)


def build(target: str, output: Path, cache: Path) -> dict:
    published = reuse_published_core(target, output)
    if published is not None:
        return published
    triple, wheel_platforms = TARGETS[target]
    interpreter, provenance = standalone_python(triple, cache)
    with tempfile.TemporaryDirectory(prefix=f"speech-runtime-{target}-", dir=cache) as directory:
        staging = Path(directory) / "runtime"
        copy_runtime_sources(staging)
        extract = Path(directory) / "python"
        extract.mkdir()
        extract_interpreter(interpreter, extract)
        shutil.move(str(extract / "python"), staging / ".python")
        is_windows = target.startswith("windows")
        site_packages = staging / ".python" / ("Lib/site-packages" if is_windows else "lib/python3.11/site-packages")
        # Build one package authority. Overlaying wheel files leaves obsolete
        # distributions/modules from the interpreter payload in the artifact.
        if site_packages.exists():
            shutil.rmtree(site_packages)
        wheels = Path(directory) / "wheels"
        wheels.mkdir()
        wheel_records = install_wheels(site_packages, wheels, wheel_platforms)
        subprocess.run([sys.executable, str(ROOT / "scripts/collect-python-runtime-notices.py"), str(staging),
                        "--site-packages", str(site_packages), "--target-python", provenance["asset"]], check=True)
        clean_tree(staging)
        manifest = {
            "name": "vox-jot-speech-runtime", **PROTOCOL,
            "platform_id": target, "role": "python_environment_core",
            "python_root": ".python", "python_unix": ".python/bin/python3", "python_windows": ".python/python.exe",
            "interpreter": provenance, "wheels": wheel_records,
            "terminal_database": "excluded from the headless app runtime",
        }
        (staging / "voxjot-speech-runtime.json").write_text(json.dumps(manifest, indent=2) + "\n")
        members = [path for path in staging.rglob("*") if path.is_file()]
        archive_name = f"speech-runtime-{PROTOCOL['adapter_version']}-{target}.tar.gz"
        destination = output / archive_name
        pending = destination.with_suffix(destination.suffix + ".pending")
        try:
            with tarfile.open(pending, "w:gz") as archive:
                for path in sorted(staging.rglob("*")):
                    archive.add(path, arcname=path.relative_to(staging), recursive=False)
            pending.replace(destination)
        finally:
            pending.unlink(missing_ok=True)
        digest = sha256(destination)
        (output / f"{archive_name}.sha256").write_text(f"{digest}  {archive_name}\n")
        print(f"Built {destination} ({len(members)} files, sha256 {digest})", flush=True)
        return {"platform_id": target, "archive_name": archive_name, "sha256": digest,
                "bytes": destination.stat().st_size, "files": len(members), **PROTOCOL}


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--target", choices=TARGETS)
    parser.add_argument("--all", action="store_true")
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    if args.all:
        targets = list(TARGETS)
    elif args.target:
        targets = [args.target]
    else:
        operating_system = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}.get(platform.system())
        host_arch = os.environ.get("SPEECH_RUNTIME_ARCH") or platform.machine()
        arch = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x64", "amd64": "x64", "x64": "x64"}.get(host_arch.lower())
        target = f"{operating_system}-{arch}"
        if target not in TARGETS:
            parser.error(f"Unsupported runtime target: {platform.system()} / {host_arch}")
        targets = [target]
    args.output.mkdir(parents=True, exist_ok=True)
    cache = ROOT / "tmp/speech-runtime-inputs"
    cache.mkdir(parents=True, exist_ok=True)
    index_path = args.output / "speech-runtime-index.json"
    records = json.loads(index_path.read_text()) if index_path.exists() else {}
    for target in targets:
        records[target] = build(target, args.output, cache)
        pending = index_path.with_suffix(".json.pending")
        pending.write_text(json.dumps(records, indent=2, sort_keys=True) + "\n")
        pending.replace(index_path)


if __name__ == "__main__":
    main()
