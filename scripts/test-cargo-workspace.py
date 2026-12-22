#!/usr/bin/env python3
# =============================================================================
# Plik: test-cargo-workspace.py
# Opis: Testy reguł centralizacji Cargo na izolowanych repozytoriach Git.
# Przykład: python3 scripts/test-cargo-workspace.py
# =============================================================================

import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("workspace_check", Path(__file__).with_name("check-cargo-workspace.py"))
workspace_check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(workspace_check)


class WorkspaceTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="tentaflow-workspace-test-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        subprocess.run(["git", "init", "-q", self.root], check=True)
        self.write("Cargo.toml", '[workspace]\nresolver="2"\nmembers=["app", "addons/[ps]*"]\n[workspace.dependencies]\nserde="1"\n[profile.release]\nlto="thin"\n')
        self.write("Cargo.lock", "version=4\n")
        self.write("app/Cargo.toml", '[package]\nname="app"\nversion="2.0.0"\n[dependencies]\nserde={workspace=true}\n')
        self.write("addons/public/Cargo.toml", '[package]\nname="public"\nversion="0.1.0"\n')
        self.write("app/src/lib.rs", "")
        self.write("addons/public/src/lib.rs", "")

    def write(self, name, contents):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents, encoding="utf-8")
        subprocess.run(["git", "add", "--", name], cwd=self.root, check=True)

    def errors(self):
        return workspace_check.validate(self.root)[0]


    def test_child_dependency_version_is_rejected(self):
        self.write("app/Cargo.toml", '[package]\nname="app"\n[dependencies]\nserde={workspace=true,version="1"}\n')
        self.assertTrue(any("powiela pola version" in error for error in self.errors()))


    def test_root_lockfile_must_remain_tracked(self):
        subprocess.run(["git", "rm", "--cached", "-q", "Cargo.lock"], cwd=self.root, check=True)
        self.assertTrue(any("musi być śledzony" in error for error in self.errors()))

    def test_generated_browser_outputs_are_local_even_when_ignored(self):
        paths = [
            "tentaflow-core/www/js/protocol/wasm_glue.js",
            "tentaflow-core/www/js/voxel/voxel_glue.js",
            "tentaflow-core/www/js/quantum/quantum_glue_bg.wasm",
            "tentaflow-core/www/js/generated/services-manifest.js",
        ]
        for name in paths:
            self.write(name, "lokalny wynik generatora")
        self.write(".gitignore", "tentaflow-core/www/js/\n")
        errors = self.errors()
        for name in paths:
            self.assertTrue(any(name in error for error in errors), name)
        subprocess.run(["git", "rm", "--cached", "-q", "--", *paths], cwd=self.root, check=True)
        self.assertEqual(self.errors(), [])
        for name in paths:
            self.assertEqual((self.root / name).read_text(encoding="utf-8"), "lokalny wynik generatora")


if __name__ == "__main__":
    unittest.main()
