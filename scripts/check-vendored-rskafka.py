#!/usr/bin/env python3
# =============================================================================
# File: check-vendored-rskafka.py
# Purpose: Compares vendor/crates/rskafka with rskafka-0.6.0 from the .crate
#          archive in the Cargo registry cache (not the editable registry/src copy). Allowed differences: the patched files listed in PATCHES,
#          PATCHES.md, and the files that were removed on purpose (REMOVED).
#          Any other difference (a file changed, added or missing) is an error.
#          Every patched file must still carry a "TentaFlow patch Pn" marker
#          and every patch P1..P15 must be marked in at least one file.
# Example: python3 scripts/check-vendored-rskafka.py
# Exit code: 0 consistent, 1 a difference that is not allowed, 3 the .crate
#            archive is missing (cargo fetch).
# =============================================================================

import os
from pathlib import Path
import re
import sys
import tarfile

VERSION = "0.6.0"

# Files with TentaFlow patches. Every one must be named in PATCHES.md.
PATCHED = {
    "Cargo.toml",
    "Cargo.toml.orig",
    "src/client/consumer.rs",
    "src/client/error.rs",
    "src/client/metadata_cache.rs",
    "src/client/mod.rs",
    "src/client/partition.rs",
    "src/client/producer.rs",
    "src/client/producer/aggregator.rs",
    "src/connection.rs",
    "src/connection/topology.rs",
    "src/connection/transport/sasl.rs",
    "src/connection/transport.rs",
    "src/lib.rs",
    "src/messenger.rs",
    "src/protocol/frame.rs",
    "src/protocol/messages/metadata.rs",
    "src/protocol/primitives.rs",
    "src/protocol/record.rs",
    "src/protocol/vec_builder.rs",
    "src/record.rs",
    "src/throttle.rs",
}
ADDED = {"PATCHES.md", "tests/tentaflow_live.rs"}

# Removed on purpose: the integration tests and benchmarks need a live broker and the dev dependencies rdkafka, j4rs,
# criterion; the toolchain file would make a standalone `cargo test` install Rust 1.85; the CI files are not used.
REMOVED_PREFIXES = ("tests/", "benches/", ".circleci/", ".github/")
REMOVED = {"rust-toolchain.toml", "Cargo.lock", ".cargo-ok"}

# Created by a standalone `cargo test` in the vendored directory, not tracked by git.
IGNORED = {"Cargo.lock", "target", ".cargo-ok"}

PATCHES = [f"P{n}" for n in range(1, 16)]


def archive_copy():
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    for path in sorted((cargo_home / "registry" / "cache").glob(f"*/rskafka-{VERSION}.crate")):
        return path
    return None


def upstream_files(archive):
    prefix = f"rskafka-{VERSION}/"
    out = {}
    with tarfile.open(archive, "r:gz") as tar:
        for member in tar.getmembers():
            if member.isfile() and member.name.startswith(prefix):
                out[member.name[len(prefix):]] = tar.extractfile(member).read()
    return out


def vendored_files(root):
    return {
        str(p.relative_to(root)): p.read_bytes()
        for p in root.rglob("*")
        if p.is_file()
        and ".git" not in p.parts
        and p.relative_to(root).parts[0] not in IGNORED
    }


def is_removed(name):
    return name in REMOVED or name.startswith(REMOVED_PREFIXES)


def main():
    root = Path(__file__).resolve().parent.parent
    vendored_dir = root / "vendor" / "crates" / "rskafka"
    archive = archive_copy()
    if archive is None:
        print(f"rskafka-{VERSION}.crate is not in the Cargo registry cache; run `cargo fetch`.")
        return 3

    errors = []
    upstream = upstream_files(archive)
    vendored = vendored_files(vendored_dir)
    for name in sorted((set(vendored) | set(upstream)) - PATCHED - ADDED):
        if name in vendored and name not in upstream:
            errors.append(f"{name}: only in vendor")
        elif name in upstream and name not in vendored:
            if not is_removed(name):
                errors.append(f"{name}: missing in vendor")
        elif vendored[name] != upstream[name]:
            errors.append(f"{name}: differs from the .crate archive")
    for name in sorted(PATCHED):
        if name not in vendored:
            errors.append(f"{name}: missing in vendor")
        elif vendored[name] == upstream.get(name):
            errors.append(f"{name}: listed as patched but identical to the .crate archive")
    for name in sorted(ADDED):
        if name not in vendored:
            errors.append(f"{name}: missing in vendor")

    notes = vendored.get("PATCHES.md", b"").decode("utf-8")
    for name in sorted(PATCHED | (ADDED - {"PATCHES.md"})):
        if name not in notes:
            errors.append(f"{name}: changed but not named in PATCHES.md")
    for patch in PATCHES:
        if not re.search(rf"^## {patch}\b", notes, re.MULTILINE):
            errors.append(f"PATCHES.md has no `## {patch}` section")

    marked = set()
    for name in sorted(PATCHED - {"Cargo.toml", "Cargo.toml.orig"}):
        marked |= set(re.findall(r"TentaFlow patch (P1[0-5]|P[1-9])", vendored.get(name, b"").decode("utf-8")))
    for patch in PATCHES:
        if patch not in marked:
            errors.append(f"patch {patch} has no `TentaFlow patch {patch}` marker in the sources")

    if errors:
        print(f"vendor/crates/rskafka differs from rskafka-{VERSION}.crate beyond the allowed files:")
        for error in errors:
            print(f"  {error}")
        return 1
    print(f"vendor/crates/rskafka matches rskafka-{VERSION}.crate except: {', '.join(sorted(PATCHED | ADDED))}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
