#!/usr/bin/env python3
# =============================================================================
# Plik: test-cargo-build.py
# Opis: Sprawdza retencję cache oraz współpracę wrappera z prawdziwym Cargo.
# Przykład: python3 scripts/test-cargo-build.py
# =============================================================================

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("cargo-build.py")
SPEC = importlib.util.spec_from_file_location("cargo_build", SCRIPT)
CACHE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CACHE)


class RetentionTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="tentaflow-cache-test-")
        self.addCleanup(self.temporary.cleanup)
        self.target = Path(self.temporary.name).resolve() / "target"
        self.target.mkdir()
        (self.target / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55", encoding="utf-8")
        (self.target / "debug").mkdir()
        (self.target / "debug/.cargo-lock").touch()
        self.config = dict(successful_builds=5, max_gib=0.000001, older_than_days=14, bootstrap_variants=1, incremental_max_gib=0.0000002, incremental_variants=2)


    def test_rejects_history_path_escape(self):
        (self.target / ".build-cache-history.json").write_text(json.dumps([{"artifacts": ["../source.rs"]}]), encoding="utf-8")
        with self.assertRaises(CACHE.CacheError):
            CACHE.prune(self.target, self.config, apply=True)


    def test_refuses_source_directory_as_target(self):
        (self.target / "Cargo.toml").write_text("[package]", encoding="utf-8")
        with self.assertRaises(CACHE.CacheError):
            CACHE.prune(self.target, self.config, apply=True)


if __name__ == "__main__":
    unittest.main()
