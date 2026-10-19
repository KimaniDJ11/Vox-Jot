import importlib.util
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest

spec=importlib.util.spec_from_file_location("runtime_notices",Path(__file__).resolve().parents[2]/"scripts/collect-python-runtime-notices.py")
notices=importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)


class NoticeTests(unittest.TestCase):
    def test_recorded_bytecode_never_replaces_or_breaks_required_attribution(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            original=Path("pkg.dist-info/licenses/AUTHORS.py")
            cache=Path("pkg.dist-info/licenses/__pycache__/AUTHORS.cpython-311.pyc")
            license=Path("pkg.dist-info/licenses/LICENSE.txt")
            for path,content in [(original,b"Author credit"),(cache,b"\0compiled"),(license,b"License credit")]:
                target=root/path;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(content)
            distribution=SimpleNamespace(files=[original,cache,license],locate_file=lambda path:root/path)
            docs=notices.distribution_notice_files(distribution)
            self.assertEqual(docs,[(original.as_posix(),"Author credit"),(license.as_posix(),"License credit")])
            self.assertEqual(notices.find_notice_files(root),[root/original,root/license])

    def test_compiled_notices_outside_cache_directories_are_also_excluded(self):
        self.assertFalse(notices.is_notice_path(Path("AUTHORS.pyc")))
        self.assertFalse(notices.is_notice_path(Path("LICENSE.pyo")))
        self.assertFalse(notices.is_notice_path(Path(".git/COPYING")))
        self.assertTrue(notices.is_notice_path(Path("licenses/COPYING")))


if __name__ == "__main__":
    unittest.main()
