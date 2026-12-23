# ============ File: odtworz_proby.py - Rebuild measurement sets 16 and 17 byte for byte from two local files. ============
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

PUBLIC_SHA = "dc58778a7200d7fbc2be0440d1fd93b8bbdd9cb81e7e4a2f653ca37340c55a25"
OWN_SHA = "d7f0a19695871d73c008308d5572617c682e8999ca2b29781cef32d676976520"
EXTENDED_SHA = "75385f1b05fc5e4d84d4554e9ae013605c3c892879a659f23cd139b60b3e7799"
POLISH_SHA = "6bc76487e184ca266be92eaf1c4a742f91f71130e93d6ce83d201604a80bfdd5"

INSERT_AFTER = 1830
FAMILY_FIRST = {"vietnamese", "chinese"}
TOWN = re.compile(r" ([^\n|,.]+?)(?= \||[,.\n]|$)")


class Refused(Exception):
    pass


def digest(data):
    return hashlib.sha256(data).hexdigest()


def order(value):
    return digest(value.encode("utf-8"))


def verified(data, expected, name):
    if digest(data) != expected:
        raise Refused(f"{name} ma inną sumę SHA-256 niż oczekiwana {expected}")
    return data


def line(row, separators=None):
    return json.dumps(row, ensure_ascii=False, separators=separators).encode("utf-8") + b"\n"


def names(own):
    """Every given and family name of a spelling group, combined in the order used by the original set."""
    given, family = {}, {}
    for row in map(json.loads, own[:1000]):
        group, (i, j), form = row["id"].rsplit("-", 2)
        # Only this form keeps both parts of a name in separate fields, so it is the key to all combinations.
        if form == "p5":
            (a, b, _), (c, d, _) = row["spans"]
            family[group, int(j)] = row["text"][a:b]
            given[group, int(i)] = row["text"][c:d]
    keys = [(group, i, j) for group, i in given for j in range(10)]
    for group, i, j in sorted(keys, key=lambda key: order(repr(key))):
        parts = [given[group, i], family[group, j]]
        if group in FAMILY_FIRST:
            parts.reverse()
        yield ("" if group == "chinese" else " ").join(parts)


def renamed(document, name):
    """The text with its person replaced, and the annotations moved to the new offsets."""
    source, text, start, spans = document["text"], "", 0, []
    for entity in sorted(document["entities"], key=lambda e: (e["start"], e["end"])):
        value = name if entity["label"] == "PERSON" else source[entity["start"]:entity["end"]]
        text += source[start:entity["start"]]
        spans.append([len(text), len(text) + len(value), entity["label"]])
        text += value
        start = entity["end"]
    return text + source[start:], spans


def with_towns(text, spans):
    """The public set annotates the town of only some addresses. Here every town after a postal code counts."""
    tagged = {start for start, _, kind in spans if kind == "ADDRESS"}
    towns = [TOWN.match(text, end).span(1) for _, end, kind in spans
             if kind == "POSTAL" and end + 1 not in tagged]
    return sorted(spans + [[a, b, "ADDRESS"] for a, b in towns])


def extended(own, polish):
    held = sorted(polish, key=lambda d: order(d["id"]))[300:]
    people = [d for d in held if any(e["label"] == "PERSON" for e in d["entities"])][1000:]
    controls = [d for d in held if not d["entities"]][100:]
    added = []
    for document, name in zip(people, names(own)):
        text, spans = renamed(document, name)
        added.append(line({"group": document["template"], "id": "bind/" + document["id"], "text": text,
                           "spans": with_towns(text, spans)}))
    for document in controls:
        added.append(line({"group": "control", "id": "bind/" + document["id"], "text": document["text"],
                           "spans": []}))
    return b"".join(own[:INSERT_AFTER] + added + own[INSERT_AFTER:])


def public(polish):
    # The original of set 17 was written as compact JSON, unlike set 16.
    return b"".join(line({"id": d["id"], "group": d["template"], "text": d["text"],
                          "spans": [[e["start"], e["end"], e["label"]] for e in d["entities"]]}, (",", ":"))
                    for d in polish)


def rebuild(public_file, own_file, target):
    if target.exists() or target.is_symlink():
        raise Refused(f"{target} już istnieje, podaj nowy katalog")
    source = verified(public_file.read_bytes(), PUBLIC_SHA, public_file)
    # Bytes split only at real line ends, so separators such as U+2028 stay inside their record.
    own = verified(own_file.read_bytes(), OWN_SHA, own_file).splitlines(keepends=True)
    polish = [d for d in map(json.loads, source.splitlines()) if d["language"] == "pl"]
    results = {
        "16-rozszerzony.jsonl": verified(extended(own, polish), EXTENDED_SHA, "Odtworzona próba 16"),
        "17-publiczny.jsonl": verified(public(polish), POLISH_SHA, "Odtworzona próba 17"),
    }
    target.mkdir()
    for name, data in results.items():
        with (target / name).open("xb") as handle:
            handle.write(data)
        print(f"{digest(data)}  {name}")


def main():
    parser = argparse.ArgumentParser(description="Odtwarza próby 16 i 17 z dwóch lokalnych plików. Niczego nie pobiera.")
    parser.add_argument("publiczny", type=Path, help="pl_pii_v1.jsonl z przypiętej rewizji")
    parser.add_argument("wlasny", type=Path, help="14-wlasne.jsonl z folderu Pomiary")
    parser.add_argument("katalog", type=Path, help="nowy katalog na wyniki, nie może istnieć")
    args = parser.parse_args()
    try:
        rebuild(args.publiczny, args.wlasny, args.katalog)
    except (OSError, Refused) as error:
        print(f"Nie odtworzono prób. {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
