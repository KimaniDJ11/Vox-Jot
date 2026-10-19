import contextlib
import importlib.util
import io
import json
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock


ROOT = Path(__file__).resolve().parents[2]


def load_script(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "scripts" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


builder = load_script("build-speech-runtime")
verifier = load_script("verify-speech-runtime-artifacts")


def add_file(archive, name, contents=b"test fixture"):
    member = tarfile.TarInfo(name)
    member.size = len(contents)
    archive.addfile(member, io.BytesIO(contents))


class RuntimeArtifactTest(unittest.TestCase):
    def test_declared_payload_excludes_developer_secrets_caches_and_environments(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "source"
            source.mkdir()
            for name in builder.SOURCE_FILES:
                (source / name).write_text("declared source fixture")
            (source / "runtime").mkdir()
            (source / "runtime/app.py").write_text("declared module fixture")
            for name in (".env", "output/private.txt", ".venv/private.txt", "runtime/private.json"):
                path = source / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("private fixture")
            staging = root / "staging"
            with mock.patch.object(builder, "SOURCE", source):
                builder.copy_runtime_sources(staging)
            self.assertEqual({p.relative_to(staging).as_posix() for p in staging.rglob("*") if p.is_file()},
                             {*builder.SOURCE_FILES, "runtime/app.py"})

    def test_interpreter_aliases_are_copied_and_terminal_database_is_excluded(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "python.tar.gz"
            with tarfile.open(archive, "w:gz") as output:
                add_file(output, "python/bin/python3.11", b"executable fixture")
                alias = tarfile.TarInfo("python/bin/python3")
                alias.type, alias.linkname = tarfile.SYMTYPE, "python3.11"
                output.addfile(alias)
                terminal = tarfile.TarInfo("python/share/terminfo/cycle")
                terminal.type, terminal.linkname = tarfile.SYMTYPE, "cycle"
                output.addfile(terminal)
            target = root / "extracted"
            target.mkdir()
            builder.extract_interpreter(archive, target)
            self.assertEqual((target / "python/bin/python3").read_bytes(), b"executable fixture")
            self.assertFalse((target / "python/bin/python3").is_symlink())
            self.assertFalse((target / "python/share/terminfo").exists())

    def test_interpreter_aliases_cannot_escape_or_form_executable_cycles(self):
        for destination in ("../../outside", "/absolute", "python3"):
            with self.subTest(destination=destination), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                archive = root / "python.tar.gz"
                with tarfile.open(archive, "w:gz") as output:
                    alias = tarfile.TarInfo("python/bin/python3")
                    alias.type, alias.linkname = tarfile.SYMTYPE, destination
                    output.addfile(alias)
                target = root / "extracted"
                target.mkdir()
                with self.assertRaises(RuntimeError):
                    builder.extract_interpreter(archive, target)

    def test_wheel_staging_rejects_cross_platform_path_escape(self):
        for name in ("../../outside", "/outside", "..\\outside", "C:/outside", "package.data/scripts/setup"):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                wheel = root / "bad.whl"
                with zipfile.ZipFile(wheel, "w") as archive:
                    archive.writestr(name, "must never extract")
                with self.assertRaises(RuntimeError):
                    builder.extract_wheel(wheel, root / "site-packages")
                self.assertFalse((root / "site-packages").exists())

    def artifact(self, root, extra=None):
        source = root / "source/runtime"
        source.mkdir(parents=True)
        for name in ("app.py", "session.py", "worker_host.py"):
            (source / name).write_bytes(b"current source fixture")
        filename = f"speech-runtime-{verifier.PROTOCOL['adapter_version']}-linux-x64.tar.gz"
        artifact = root / filename
        manifest = {**verifier.PROTOCOL, "platform_id": "linux-x64", "python_unix": ".python/bin/python3"}
        with tarfile.open(artifact, "w:gz") as archive:
            add_file(archive, "voxjot-speech-runtime.json", json.dumps(manifest).encode())
            add_file(archive, "protocol.json", json.dumps(verifier.PROTOCOL).encode())
            add_file(archive, ".python/bin/python3")
            add_file(archive, "THIRD_PARTY_NOTICES.txt")
            for path in source.iterdir():
                add_file(archive, "runtime/" + path.name, path.read_bytes())
            if extra is not None:
                add_file(archive, extra)
        return artifact, source.parent

    def test_verifier_rejects_source_drift_duplicate_metadata_and_developer_venvs(self):
        for extra in ("runtime/app.py", "._metadata", ".venv/bin/python", "..\\outside"):
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as directory:
                artifact, source = self.artifact(Path(directory), extra)
                with mock.patch.object(verifier, "SOURCE", source), self.assertRaises(ValueError):
                    verifier.validate(artifact, False)
        with tempfile.TemporaryDirectory() as directory:
            artifact, source = self.artifact(Path(directory))
            with mock.patch.object(verifier, "SOURCE", source):
                self.assertEqual(verifier.validate(artifact, False)["files"], 7)
                (source / "runtime/app.py").write_text("changed source")
                with self.assertRaisesRegex(ValueError, "source is stale"):
                    verifier.validate(artifact, False)

    def test_publisher_verification_rejects_bad_checksums_and_incomplete_platforms(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            _, source = self.artifact(root)
            with mock.patch.object(verifier, "SOURCE", source), contextlib.redirect_stdout(io.StringIO()):
                with mock.patch("sys.argv", ["verify", str(root), "--refresh-checksums"]):
                    verifier.main()
                with mock.patch("sys.argv", ["verify", str(root), "--require-all"]), self.assertRaisesRegex(ValueError, "Missing"):
                    verifier.main()
                checksum = next(root.glob("*.sha256"))
                checksum.write_text("wrong digest")
                with mock.patch("sys.argv", ["verify", str(root)]), self.assertRaisesRegex(ValueError, "checksum is stale"):
                    verifier.main()
