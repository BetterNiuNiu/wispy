# SPDX-License-Identifier: GPL-3.0-or-later
import importlib.util
import io
from pathlib import Path
import unittest
import zipfile

spec = importlib.util.spec_from_file_location("audit_release", Path(__file__).parents[1] / "audit-release.py")
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)


class ReleaseAuditTests(unittest.TestCase):
    root = Path(__file__).resolve().parents[2]

    def test_root_and_other_drive_checkout_spellings_and_encodings(self):
        paths = [str(self.root), str(self.root).replace("\\", "/"),
                 "Z:\\other checkout\\" + self.root.name.upper() + "\\src\\main.rs"]
        for path in paths:
            for encoding, alignment in [("utf-8", b""), ("utf-16-le", b""), ("utf-16-le", b"x")]:
                with self.subTest(path=path, encoding=encoding, alignment=alignment):
                    self.assertTrue(audit.build_path_matches(alignment + path.encode(encoding), self.root))
        self.assertFalse(audit.build_path_matches(b"/wispy/apps/settings/src/engine.rs", self.root))
        url = ("https://example.com/" + self.root.name).encode()
        self.assertFalse(audit.build_path_matches(url, self.root))

    def test_checks_pe_payloads_regardless_of_extension_and_nested_archives(self):
        def pe(text):
            return b"MZ" + b"\0" * 58 + (64).to_bytes(4, "little") + b"PE\0\0" + text

        nested = io.BytesIO()
        with zipfile.ZipFile(nested, "w") as sample:
            sample.writestr("hidden.bin", pe(str(self.root).encode()))
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as bundle:
            bundle.writestr("cli.exe", pe(b"/wispy/src/main.rs"))
            bundle.writestr("settings.exe", pe(str(self.root).encode("utf-16-le")))
            bundle.writestr("sample.wisp", nested.getvalue())
        result = audit.audit_archive(archive, self.root)
        self.assertEqual(len(result["pe_files"]), 3)
        self.assertEqual({hit["path"] for hit in result["build_path_matches"]},
                         {"settings.exe", "sample.wisp!hidden.bin"})


if __name__ == "__main__":
    unittest.main()
