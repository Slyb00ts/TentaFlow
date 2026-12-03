#!/usr/bin/env python3
# =============================================================================
# Plik: check-vendored-rumqttc.py
# Opis: Porownuje vendor/crates/rumqttc z rumqttc-0.25.1 z rejestru Cargo.
#       Dozwolone roznice: src/eventloop.rs, src/v5/eventloop.rs, PATCHES.md,
#       LICENSE. Kazda inna roznica (plik zmieniony, dodany, brakujacy) to blad.
# Przyklad: python3 scripts/check-vendored-rumqttc.py
# Kod wyjscia: 0 zgodne, 1 niedozwolona roznica, 3 brak kopii z rejestru
#              (cargo fetch).
# =============================================================================

import filecmp
import os
from pathlib import Path
import sys

VERSION = "0.25.1"
ALLOWED = {"src/eventloop.rs", "src/v5/eventloop.rs", "PATCHES.md", "LICENSE"}


def registry_copy():
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    for path in sorted((cargo_home / "registry" / "src").glob(f"*/rumqttc-{VERSION}")):
        return path
    return None


def files(root):
    return {
        str(p.relative_to(root))
        for p in root.rglob("*")
        if p.is_file() and ".git" not in p.parts
    }


def main():
    root = Path(__file__).resolve().parent.parent
    vendored = root / "vendor" / "crates" / "rumqttc"
    upstream = registry_copy()
    if upstream is None:
        print(f"Brak rumqttc-{VERSION} w rejestrze Cargo; uruchom `cargo fetch`.")
        return 3
    errors = []
    names = files(vendored) | files(upstream)
    for name in sorted(names - ALLOWED):
        in_vendor, in_upstream = (vendored / name).is_file(), (upstream / name).is_file()
        if in_vendor != in_upstream:
            where = "tylko w vendor" if in_vendor else "tylko w rejestrze"
            errors.append(f"{name}: {where}")
        elif not filecmp.cmp(vendored / name, upstream / name, shallow=False):
            errors.append(f"{name}: rozni sie od rejestru")
    for name in sorted(ALLOWED - {"PATCHES.md", "LICENSE"}):
        if not (vendored / name).is_file():
            errors.append(f"{name}: brak w vendor")
    for name in ("PATCHES.md", "LICENSE"):
        if not (vendored / name).is_file():
            errors.append(f"{name}: brak w vendor")
    if errors:
        print("vendor/crates/rumqttc odbiega od rumqttc-%s poza dozwolonymi plikami:" % VERSION)
        for error in errors:
            print(f"  {error}")
        return 1
    print(f"vendor/crates/rumqttc zgodny z rumqttc-{VERSION} poza: {', '.join(sorted(ALLOWED))}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
