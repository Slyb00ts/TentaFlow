#!/usr/bin/env python3
"""Measure a standalone SQLite FTS5 reference over a synthetic N5 corpus."""

import argparse
import gzip
import json
import runpy
import sqlite3
import tempfile
from math import ceil
from pathlib import Path
from time import perf_counter

corpus = runpy.run_path(str(Path(__file__).with_name("notes-n5-corpus.py")))
CASES = corpus["CASES"]
USERS = corpus["USERS"]
NOTES = corpus["NOTES"]
TOPICS = corpus["TOPICS"]
check = corpus["check"]
K = 10


def index(db, path):
    db.executescript("""
        CREATE VIRTUAL TABLE docs USING fts5(title, body, content='',
            tokenize='unicode61 remove_diacritics 2');
        CREATE TABLE policy(id INTEGER PRIMARY KEY, private, mixed, narrow, full);
        CREATE TABLE allowed(viewer INTEGER, class INTEGER, PRIMARY KEY(viewer,class))
            WITHOUT ROWID;
    """)
    classes = {}
    directory = corpus["principals"]()
    masks = {case: [] for case in CASES}
    short = [[] for _ in range(USERS)]
    with gzip.open(path, "rb") as stream, db:
        for i, line in enumerate(stream):
            row = json.loads(line)
            owner = row["owner"]
            if len(short[owner]) < K and len(row["content"].split()) == 30:
                short[owner].append((row["marker"], i))
            db.execute("INSERT INTO docs(rowid,title,body) VALUES(?,?,?)",
                       (i, row["title"], row["content"]))
            policy = []
            for case in CASES:
                # The SQL path gets classes built from grants. Only the exact
                # reference uses the checked reader bitmap stored in the corpus.
                readers = corpus["readers"](owner, row["grants"][case], directory)
                policy.append(classes.setdefault(readers, len(classes)))
                masks[case].append(int(row["readers"][case], 16))
            db.execute("INSERT INTO policy VALUES(?,?,?,?,?)", (i, *policy))
        db.executemany("INSERT INTO allowed VALUES(?,?)",
                       ((user, key) for mask, key in classes.items()
                        for user in range(USERS) if mask & (1 << user)))
        db.execute("INSERT INTO docs(docs) VALUES('optimize')")
    return masks, short


def query(db, case, viewer, term):
    # Apply visibility before truncation, with the same tie order as the oracle.
    return [row[0] for row in db.execute(f"""
        SELECT docs.rowid FROM docs CROSS JOIN policy p ON p.id=docs.rowid
        WHERE docs MATCH ? AND p.{case} IN (SELECT class FROM allowed WHERE viewer=?)
        ORDER BY bm25(docs),docs.rowid LIMIT ?
    """, (term, viewer, K))]


def times(samples):
    ordered = sorted(samples)
    return dict(n=len(samples), **{
        f"p{p}_ms": round(1000 * ordered[ceil(len(samples)*p/100) - 1], 4)
        for p in (50, 95, 99)
    })


def measure(db, masks, short):
    # BM25 uses one fixed corpus. Enumerate all matches once per topic to get
    # a reference ranking before applying each viewer's reader bitmap.
    postings = {term: [r[0] for r in db.execute(
        "SELECT rowid FROM docs WHERE docs MATCH ? ORDER BY bm25(docs),rowid", (term,)
    )] for term in TOPICS}
    check(sum(map(len, postings.values())) == USERS * NOTES, "topic counts")
    results = {}
    for case in CASES:
        rare, broad = [], []
        total = visible = post_limit = 0
        for viewer in range(USERS):
            check(len(short[viewer]) == K, viewer)
            for marker, expected in short[viewer]:
                start = perf_counter()
                hits = query(db, case, viewer, marker)
                rare.append(perf_counter() - start)
                check(hits == [expected], (case, viewer, marker))
            term = TOPICS[viewer % len(TOPICS)]
            bit = 1 << viewer
            ranked = postings[term]
            allowed = [i for i in ranked if masks[case][i] & bit]
            total += len(ranked)
            visible += len(allowed)
            post_limit += sum(bool(masks[case][i] & bit) for i in ranked[:K])
            start = perf_counter()
            hits = query(db, case, viewer, term)
            broad.append(perf_counter() - start)
            check(len(allowed) >= K and hits == allowed[:K], (case, viewer, term))
        results[case] = dict(rare=times(rare), broad=times(broad), matches=total,
                             visible=visible, visible_fraction=visible / total,
                             recall_if_filter_after_limit=post_limit / (K * USERS))
    pairs = 0
    for owner in range(USERS):
        for viewer in range(USERS):
            if owner == viewer:
                continue
            for slot in (0, NOTES - 1):
                i = owner * NOTES + slot
                expected = [i] if slot else []
                check(query(db, "mixed", viewer, f"znacznik{i:06d}") == expected,
                      (owner, viewer, slot))
            pairs += 1
    return dict(cases=results, mixed_pairs=pairs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("corpus", type=Path)
    args = parser.parse_args()
    checked = corpus["verify"](args.corpus)
    with tempfile.TemporaryDirectory(prefix="notes-n5-fts-") as directory:
        db = sqlite3.connect(Path(directory) / "reference.db")
        try:
            start = perf_counter()
            masks, short = index(db, args.corpus)
            seconds = perf_counter() - start
            result = measure(db, masks, short)
            print(json.dumps(dict(sqlite=sqlite3.sqlite_version,
                                  sha256_jsonl=checked["sha256_jsonl"],
                                  index_seconds=round(seconds, 3), **result), indent=2))
        finally:
            db.close()
