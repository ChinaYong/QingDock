"""Non-executing checks for release-package completeness and identity."""
from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from zipfile import ZipFile

spec = importlib.util.spec_from_file_location("verify_portable", Path(__file__).with_name("verify-portable.py"))
portable = importlib.util.module_from_spec(spec)
spec.loader.exec_module(portable)
COMMIT = "a" * 40


class PortableTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.asset = Path(temp.name) / "QingDock-win-x64.zip"
        self.sidecar = self.asset.with_suffix(".zip.sha256")
        self.files = {
            portable.INFO: json.dumps({"version": "0.7.9", "commit": COMMIT}),
            portable.EXE: b"MZ sample only",
            portable.FLAG: b"",
            portable.PLUGIN: json.dumps({"ApiVersion": 1, "Actions": [{
                "Id": "inspect", "Run": {"Kind": "Process", "Path": "url-inspect.exe"},
            }]}),
            portable.PLUGIN_EXE: b"MZ sample only",
        }

    def write(self):
        with ZipFile(self.asset, "w") as archive:
            for name, content in self.files.items():
                archive.writestr(name, content)
        digest = hashlib.sha256(self.asset.read_bytes()).hexdigest()
        self.sidecar.write_text(f"{digest}  {self.asset.name}\n", encoding="ascii")

    def test_valid_complete_bundle(self):
        self.write()
        with redirect_stdout(io.StringIO()) as output:
            portable.verify(self.asset, COMMIT, "v0.7.9")
        self.assertIn("Verified v0.7.9", output.getvalue())

    def test_missing_members_even_with_correct_hash(self):
        for required in portable.REQUIRED:
            with self.subTest(required=required):
                value = self.files.pop(required)
                self.write()
                with self.assertRaisesRegex(ValueError, "missing, duplicate"):
                    portable.verify(self.asset, COMMIT, None)
                self.files[required] = value

    def test_case_collision(self):
        self.files[portable.EXE.lower()] = self.files[portable.EXE]
        self.write()
        with self.assertRaisesRegex(ValueError, "missing, duplicate"):
            portable.verify(self.asset, COMMIT, None)

    def test_manifest_must_reference_the_shipped_plugin(self):
        self.files[portable.PLUGIN] = '{"ApiVersion": 1, "Actions": []}'
        self.write()
        with self.assertRaisesRegex(ValueError, "example manifest"):
            portable.verify(self.asset, COMMIT, None)

    def test_wrong_commit_and_wrong_tag(self):
        self.write()
        with self.assertRaisesRegex(ValueError, "checked-out commit"):
            portable.verify(self.asset, "b" * 40, None)
        with self.assertRaisesRegex(ValueError, "release tag"):
            portable.verify(self.asset, COMMIT, "v1.0.0")

    def test_wrong_sidecar(self):
        self.write()
        self.sidecar.write_text("0" * 64 + f"  {self.asset.name}", encoding="ascii")
        with self.assertRaisesRegex(ValueError, "checksum"):
            portable.verify(self.asset, COMMIT, None)


if __name__ == "__main__":
    unittest.main()
