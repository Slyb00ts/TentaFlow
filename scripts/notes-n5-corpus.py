#!/usr/bin/env python3
"""Generate and verify an isolated Notes N5 corpus and its ACL reference."""

import argparse
import gzip
import json
import random
from collections import Counter
from hashlib import sha256
from pathlib import Path

SEED = 501
EXPECTED_SHA256 = "1585f241cb0d5270af3383d7547512db50f0f91b23a329624a29c692593bd81f"
USERS = 200
NOTES = 1000
GROUP = 10
ALL = (1 << USERS) - 1
CASES = ("private", "mixed", "narrow", "full")
LENGTHS = {30: 600, 250: 350, 2000: 50}
ACCESS = {"private": (1000, 0), "mixed": (800, 5000),
          "narrow": (0, 2000), "full": (0, 200000)}
TOPICS = ("Żółw", "Łąka", "Źródło", "Północ", "Gdańsk", "Śląsk", "Rzeka", "Jesień")
PARAGRAPH = ("Zespół omawia postęp prac i harmonogram dostaw. "
             "Kolejny przegląd obejmie koszty, obciążenie i jakość obsługi.").split()


def principals():
    groups = {"org": ALL}
    for user in range(USERS):
        groups[f"user/{user}"] = 1 << user
        group = f"group/{user // GROUP}"
        groups[group] = groups.get(group, 0) | (1 << user)
    return groups


def readers(owner, grants, directory, deleted=False):
    """Only live, verified, in-scope grants participate in the union."""
    if deleted:
        return 0
    mask = 1 << owner
    for grant in grants:
        if grant.get("valid") is True and grant.get("revoked") is False:
            mask |= directory.get(grant["principal"], 0)
    return mask


def policies(owner, slot):
    direct = f"user/{(owner + 1) % USERS}"
    mixed = None
    if slot >= 980:
        mixed = "org"
    elif slot >= 900:
        mixed = f"group/{owner // GROUP}"
    elif slot >= 800:
        mixed = direct
    return dict(zip(CASES, (None, mixed, direct, "org")))


def grant(principal):
    return {"principal": principal, "valid": True, "revoked": False}


def generate(path):
    rng = random.Random(SEED)
    directory = principals()
    # Do not encode the output path or wall clock in the gzip header.
    with path.open("xb") as raw, gzip.GzipFile(
        filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=1
    ) as out:
        for owner in range(USERS):
            lengths = [size for size, count in LENGTHS.items() for _ in range(count)]
            rng.shuffle(lengths)
            for slot, length in enumerate(lengths):
                key = f"{owner:03d}{slot:03d}"
                marker = f"znacznik{key}"
                entity = f"Obiekt{key}"
                topic = rng.choice(TOPICS)
                fact = f"{entity} obsługuje projekt {topic}."
                head = f"{marker} {fact} Właściciel prowadzi dziennik zmian."
                remaining = length - len(head.split())
                copies, extra = divmod(remaining, len(PARAGRAPH))
                body = head + "\n\n" + (" ".join(PARAGRAPH) + "\n\n") * copies
                body += " ".join(PARAGRAPH[:extra])
                grants = {name: [grant(p)] if p else []
                          for name, p in policies(owner, slot).items()}
                row = dict(source="addon:notes-00000501/notes", doc_id=f"n{key}",
                           owner=owner, title=f"{topic} {key}", content=body.rstrip(),
                           marker=marker, fact=fact, entity=entity, grants=grants,
                           readers={name: format(readers(owner, g, directory), "050x")
                                    for name, g in grants.items()})
                out.write((json.dumps(row, ensure_ascii=False, separators=(",", ":")) + "\n").encode())


def check(ok, label):
    if not ok:
        raise ValueError(label)


def check_transitions():
    directory = principals()
    direct = grant("user/1")
    group = grant("group/0")
    shares = [direct, group, {**grant("org"), "valid": False}, grant("group/999")]
    direct["revoked"] = True
    check(readers(0, shares, directory) == 1023, "overlapping grants")
    directory["group/0"] &= ~(1 << 1)
    check(readers(0, shares, directory) == 1021, "membership removed")
    group["revoked"] = True
    check(readers(0, shares, directory) == 1, "last grant revoked")
    check(readers(0, [grant("org")], directory, deleted=True) == 0, "trash")


def verify(path):
    check_transitions()
    directory = principals()
    digest = sha256()
    # Construct expected sets from viewer-side ranges independently of the grants.
    by_case = {name: Counter() for name in CASES}
    count = 0
    pairs = 0
    with gzip.open(path, "rb") as stream:
        for owner in range(USERS):
            lengths = Counter()
            adjacent = (owner + 1) % USERS
            team = sum(1 << i for i in range(USERS) if i // GROUP == owner // GROUP)
            private = 1 << owner
            narrow = private | (1 << adjacent)
            mixed = [private] * 800 + [narrow] * 100 + [team] * 80 + [ALL] * 20
            observed = []
            for slot in range(NOTES):
                line = next(stream, b"")
                digest.update(line)
                key = f"{owner:03d}{slot:03d}"
                check(line, f"missing {key}")
                row = json.loads(line)
                check(row["doc_id"] == f"n{key}" and row["owner"] == owner, key)
                words = row["content"].split()
                lengths[len(words)] += 1
                check(words[0] == row["marker"] == f"znacznik{key}" and
                      words[1] == row["entity"] == f"Obiekt{key}" and
                      row["fact"] in row["content"], key)
                expected = (private, mixed[slot], narrow, ALL)
                for case, mask in zip(CASES, expected):
                    actual = readers(owner, row["grants"][case], directory)
                    check(actual == mask == int(row["readers"][case], 16), (key, case))
                    by_case[case][actual, actual != private] += 1
                observed.append(int(row["readers"]["mixed"], 16))
                count += 1
            check(lengths == LENGTHS, (owner, lengths))
            # The first and last mixed markers are a negative and a positive
            # control for every other viewer, including the wraparound pair.
            for viewer in range(USERS):
                if viewer != owner:
                    bit = 1 << viewer
                    check(not (observed[0] & bit) and observed[-1] & bit, (owner, viewer))
                    pairs += 1
        check(not stream.read(1), "trailing records")
    check(digest.hexdigest() == EXPECTED_SHA256, "unexpected JSONL digest")
    totals = {}
    for case, counts in by_case.items():
        for viewer in range(USERS):
            visible = tuple(sum(n for (mask, shared), n in counts.items()
                                if shared == store and mask & (1 << viewer))
                            for store in (False, True))
            check(visible == ACCESS[case], (case, viewer, visible))
        totals[case] = dict(private=sum(n for (_, shared), n in counts.items() if not shared),
                            shared=sum(n for (_, shared), n in counts.items() if shared),
                            per_viewer=ACCESS[case])
    return dict(notes=count, pairs=pairs, visibility_checks=count * USERS * len(CASES),
                seed=SEED, sha256_jsonl=digest.hexdigest(), cases=totals)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("generate", "verify"))
    parser.add_argument("corpus", type=Path)
    args = parser.parse_args()
    if args.action == "generate":
        generate(args.corpus)
    print(json.dumps(verify(args.corpus), indent=2))
