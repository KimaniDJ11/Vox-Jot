#!/usr/bin/env python3
"""Build the app-bundled decoder from a signed, pinned FFmpeg release.

Build-time tooling only. End users receive the executable and corresponding
source/licenses in the signed application; decoding never bootstraps tools.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import struct
import tarfile
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
DESTINATION = ROOT / "src-tauri/resources/media-runtime"
VERSION = "9.0.2"
SOURCE = {
    "ffmpeg-9.0.2.tar.xz": "8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e",
    "ffmpeg-9.0.2.tar.xz.asc": "d617fd94ea354dadd2a8bb16243d37c44e1e9729b06b6ad58fe30bfb0fa943f2",
    "ffmpeg-devel.asc": "397b3becedcd5a98769967ff1ff8501ddc89f8368b8f766e4701377d7dbaabe5",
    "lame-4.0.tar.gz": "3df5124d5ad3a98312ffd7ba6a9b36230e4f8a3e66d3ce0f425e336c32d216eb",
    "zlib-1.3.2.tar.gz": "bb329a0a2cd0274d05519d61c667c062e06990d72e125ee2dfa8de64f0119d16",
}
RELEASE_SIGNING_FINGERPRINT = "FCF986EA15E6E293A5644F10B4322F04D67658D8"
FLAGS = [
    "--disable-autodetect", "--disable-gpl", "--disable-nonfree",
    "--disable-network", "--disable-devices", "--disable-hwaccels",
    "--disable-doc", "--disable-debug", "--disable-ffplay", "--disable-ffprobe",
    "--enable-static", "--disable-shared", "--enable-libmp3lame", "--enable-zlib",
]


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def host_target():
    system = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}[platform.system()]
    machine = platform.machine().lower()
    arch = {"arm64":"aarch64", "aarch64":"aarch64", "x86_64":"x64", "amd64":"x64"}.get(machine)
    if arch is None:
        raise ValueError(f"Unsupported media architecture: {machine}")
    return f"{system}-{arch}"


def validate(root, manifest, target):
    if manifest.get("schema_version") != 1 or manifest.get("ffmpeg_version") != VERSION:
        raise ValueError("Unsupported media runtime manifest")
    if manifest.get("sources") != SOURCE:
        raise ValueError("Pinned media source receipt mismatch")
    if digest(root / "build-recipe.py") != manifest["recipe_sha256"]:
        raise ValueError("Corresponding build recipe mismatch")
    entry = manifest["platforms"][target]
    executable = "ffmpeg.exe" if target.startswith("windows-") else "ffmpeg"
    if entry["path"] != f"{target}/{executable}":
        raise ValueError("Invalid decoder path")
    if any(flag not in entry["configure"] for flag in FLAGS) or any(
        flag in {"--enable-gpl", "--enable-nonfree"} or (flag.startswith("--enable-lib") and flag != "--enable-libmp3lame")
        for flag in entry["configure"]
    ):
        raise ValueError("Unapproved decoder build configuration")
    path = root / entry["path"]
    if path.is_symlink() or path.stat().st_size != entry["bytes"] or digest(path) != entry["sha256"]:
        raise ValueError("Decoder payload does not match its build receipt")
    header = path.read_bytes()[:64]
    if target.startswith("macos-"):
        expected = 0x0100000C if target.endswith("aarch64") else 0x01000007
        if len(header) < 8 or header[:4] != b'\xcf\xfa\xed\xfe' or struct.unpack_from("<I", header, 4)[0] != expected:
            raise ValueError("Decoder Mach-O architecture mismatch")
    for name, expected in SOURCE.items():
        if digest(root / "source" / name) != expected:
            raise ValueError(f"Corresponding source mismatch: {name}")
    return path


def seal_payload(staging, manifest):
    """Generate the complete receipt and corresponding build recipe together."""
    manifest["sources"] = SOURCE.copy()
    shutil.copy2(Path(__file__), staging / "build-recipe.py")
    manifest["recipe_sha256"] = digest(staging / "build-recipe.py")
    (staging / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    for target in manifest["platforms"]:
        validate(staging, manifest, target)


def activate(staging, destination):
    """A failed replacement restores the validated previous build payload."""
    backup = destination.with_name(destination.name + ".previous")
    if backup.exists():
        raise ValueError("A prior interrupted activation needs recovery before rebuilding")
    existed = destination.exists()
    if existed:
        destination.rename(backup)
    try:
        staging.rename(destination)
    except BaseException:
        if existed:
            backup.rename(destination)
        raise
    if existed:
        shutil.rmtree(backup)


def build(target, work, destination):
    system, arch = target.split("-")
    if system not in {"macos", "linux", "windows"} or arch not in {"x64", "aarch64"}:
        raise ValueError("Unsupported build target")
    if system != host_target().split("-")[0]:
        raise ValueError("Use a native target build host; no unverified cross toolchain is adopted")
    if system != "macos" and target != host_target():
        raise ValueError("A matching native architecture is required for this build recipe")
    for tool in ["make", "uv", "sh"]:
        if not shutil.which(tool):
            raise ValueError(f"Build tool missing: {tool}")
    if arch == "x64" and not shutil.which("nasm"):
        raise ValueError("Build tool missing: nasm (x86 SIMD must not be silently disabled)")
    downloads = work / "downloads"
    downloads.mkdir(parents=True, exist_ok=True)
    for name, expected in SOURCE.items():
        path = downloads / name
        if not path.exists():
            url = ("https://zlib.net/zlib-1.3.2.tar.gz" if name == "zlib-1.3.2.tar.gz" else
                   "https://downloads.sourceforge.net/project/lame/lame/4.0/lame-4.0.tar.gz" if name == "lame-4.0.tar.gz"
                   else "https://ffmpeg.org/" + (name if name == "ffmpeg-devel.asc" else "releases/" + name))
            with urllib.request.urlopen(url, timeout=90) as response:
                path.write_bytes(response.read())
        if digest(path) != expected:
            raise ValueError(f"Pinned FFmpeg source digest mismatch: {name}")
    verify = (
        "import pgpy,warnings;from pathlib import Path;"
        f"p=Path({str(downloads)!r});k,_=pgpy.PGPKey.from_file(str(p/'ffmpeg-devel.asc'));"
        f"assert str(k.fingerprint)=={RELEASE_SIGNING_FINGERPRINT!r};"
        "s=pgpy.PGPSignature.from_file(str(p/'ffmpeg-9.0.2.tar.xz.asc'));"
        "warnings.simplefilter('ignore');"
        "assert bool(k.verify((p/'ffmpeg-9.0.2.tar.xz').read_bytes(),s))"
    )
    subprocess.run(["uv", "run", "--with", "PGPy==0.6.0", "python", "-c", verify], check=True)
    destination.parent.mkdir(parents=True, exist_ok=True)
    # Autotools/FFmpeg builds cannot safely inherit a checkout path with spaces.
    # Downloads remain cached in work; compilation uses the OS temporary root.
    with tempfile.TemporaryDirectory(prefix="vox-jot-media-build-") as temporary:
        temporary = Path(temporary)
        with tarfile.open(downloads / "ffmpeg-9.0.2.tar.xz") as archive:
            archive.extractall(temporary, filter="data")
        source = temporary / f"ffmpeg-{VERSION}"
        with tarfile.open(downloads / "lame-4.0.tar.gz") as archive:
            archive.extractall(temporary, filter="data")
        lame = temporary / "lame-4.0"
        lame_prefix = temporary / "lame-install"
        lame_args = [f"--prefix={lame_prefix}", "--enable-static", "--disable-shared", "--disable-frontend", "--disable-decoder"]
        lame_env = os.environ.copy()
        if system == "macos":
            machine = "arm64" if arch == "aarch64" else "x86_64"
            minimum = "11.0" if arch == "aarch64" else "10.15"
            lame_env["CC"] = "clang"
            lame_env["CFLAGS"] = f"-O3 -arch {machine} -mmacosx-version-min={minimum}"
            lame_env["LDFLAGS"] = f"-arch {machine} -mmacosx-version-min={minimum}"
            if target != host_target():
                lame_args += ["--host=x86_64-apple-darwin"]
        subprocess.run(["sh", str(lame / "configure"), *lame_args], cwd=lame, env=lame_env, check=True)
        subprocess.run(["make", "-j4", "install"], cwd=lame, env=lame_env, check=True)
        with tarfile.open(downloads / "zlib-1.3.2.tar.gz") as archive:
            archive.extractall(temporary, filter="data")
        zlib = temporary / "zlib-1.3.2"
        subprocess.run(["sh", str(zlib / "configure"), "--static", f"--prefix={lame_prefix}"], cwd=zlib, env=lame_env, check=True)
        subprocess.run(["make", "-j4", "install"], cwd=zlib, env=lame_env, check=True)
        flags = FLAGS.copy()
        flags += ["--arch=" + ("aarch64" if arch == "aarch64" else "x86_64")]
        if system == "macos":
            minimum = "11.0" if arch == "aarch64" else "10.15"
            machine = "arm64" if arch == "aarch64" else "x86_64"
            extra = f"-arch {machine} -mmacosx-version-min={minimum}"
            flags += ["--target-os=darwin", "--cc=clang", f"--extra-cflags={extra} -I../lame-install/include", f"--extra-ldflags={extra} -L../lame-install/lib"]
            if target != host_target():
                flags += ["--enable-cross-compile"]
        else:
            flags += ["--target-os=" + ("mingw32" if system == "windows" else "linux")]
            flags += ["--extra-cflags=-I../lame-install/include", "--extra-ldflags=-L../lame-install/lib" + (" -static" if system == "windows" else "")]
        subprocess.run(["sh", str(source / "configure"), *flags], cwd=source, check=True)
        subprocess.run(["make", "-j4", "ffmpeg"], cwd=source, check=True)
        executable = "ffmpeg.exe" if system == "windows" else "ffmpeg"
        binary = source / executable
        native = target == host_target()
        if native:
            version = subprocess.check_output([str(binary), "-version"], text=True)
            if not version.startswith(f"ffmpeg version {VERSION} ") or "--enable-gpl" in version or "--enable-nonfree" in version:
                raise ValueError("The compiled decoder version/license does not match the recipe")
            expected = struct.pack("<4f", 0.25, -0.5, 0.75, 0.0) * 4000
            decoded = subprocess.run([str(binary), "-nostdin", "-hide_banner", "-loglevel", "error",
                                      "-f", "f32le", "-ar", "16000", "-ac", "1", "-i", "pipe:0",
                                      "-f", "f32le", "-acodec", "pcm_f32le", "-ac", "1", "-ar", "16000", "pipe:1"],
                                     input=expected, capture_output=True, check=True).stdout
            if decoded != expected:
                raise ValueError("The compiled decoder PCM fixture failed")
        staging = Path(tempfile.mkdtemp(prefix=".media-stage-", dir=destination.parent))
        try:
            manifest = {"schema_version": 1, "ffmpeg_version": VERSION, "sources": SOURCE.copy(), "platforms": {}}
            if destination.exists():
                shutil.copytree(destination, staging, dirs_exist_ok=True)
                manifest = json.loads((staging / "manifest.json").read_text())
                # A changed encoder recipe requires rebuilding the other target
                # artifacts too; do not retain a descriptor lacking the encoder.
                for existing in list(manifest["platforms"]):
                    if any(flag not in manifest["platforms"][existing]["configure"] for flag in FLAGS):
                        del manifest["platforms"][existing]
                        shutil.rmtree(staging / existing)
                    else:
                        validate(staging, manifest, existing)
            bundled = staging / target / executable
            bundled.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(binary, bundled)
            manifest["platforms"][target] = {"path": f"{target}/{executable}", "sha256": digest(bundled),
                                              "bytes": bundled.stat().st_size, "configure": flags,
                                              "validation": "native-pcm" if native else "cross-built"}
            source_dir = staging / "source"
            source_dir.mkdir(exist_ok=True)
            for name in SOURCE:
                shutil.copy2(downloads / name, source_dir / name)
            shutil.copy2(source / "COPYING.LGPLv2.1", staging / "COPYING.LGPLv2.1")
            (staging / "COPYING.LAME").write_text("\n".join(line.rstrip() for line in (lame / "COPYING").read_text().splitlines()) + "\n")
            shutil.copy2(zlib / "LICENSE", staging / "LICENSE.zlib")
            (staging / "NOTICE.txt").write_text(
                f"FFmpeg {VERSION}, LGPL-2.1-or-later, https://ffmpeg.org\n"
                "Built without GPL/nonfree codecs; LAME 4.0 is linked statically for MP3 export.\n"
                "zlib 1.3.2 is linked statically for compressed formats and PNG cover images.\n"
                "The exact FFmpeg and LAME sources, FFmpeg publisher signature and key\n"
                "accompany this executable in source/. LAME's notice/license is COPYING.LAME.\n"
                "Build recipe: scripts/build-media-runtime.py; configure flags: manifest.json.\n"
                "Rebuild independently: python3 build-recipe.py --work <build-cache> --destination <new-bundle>\n"
                "Payload digests are verified before app packaging. macOS packaging signs\n"
                "nested code; the signed app seal owns installed-file integrity afterwards.\n"
            )
            seal_payload(staging, manifest)
            activate(staging, destination)
        finally:
            if staging.exists():
                shutil.rmtree(staging)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", default=host_target())
    parser.add_argument("--work", type=Path, default=ROOT / "output/media-runtime-build")
    parser.add_argument("--destination", type=Path, default=DESTINATION)
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args()
    if args.verify:
        validate(args.destination, json.loads((args.destination / "manifest.json").read_text()), args.target)
    else:
        args.work.mkdir(parents=True, exist_ok=True)
        args.destination.parent.mkdir(parents=True, exist_ok=True)
        lock = args.destination.with_name(args.destination.name + ".build-lock")
        descriptor = os.open(lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        try:
            os.write(descriptor, str(os.getpid()).encode())
            build(args.target, args.work, args.destination)
        finally:
            os.close(descriptor)
            lock.unlink()
    print(f"Validated bundled decoder: {args.target}")


if __name__ == "__main__":
    main()
