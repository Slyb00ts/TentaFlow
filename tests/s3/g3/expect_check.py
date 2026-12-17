"""Checks expect.py against plain enumeration of the rows.

expect.py computes every fingerprint in closed form (floor sums over
arithmetic progressions), which is fast but easy to get subtly wrong at piece
boundaries. This script replays the same change rules row by row on a dict and
compares every FP and INFO line expect.py prints. Small row counts keep it to
a few seconds; 50000 (the smallest accepted count, base exactly N) and 59999
(base rounded down, MERGE ranges off the 10000 grid) cover both shapes of the
tfs3 table.

Usage: expect_check.py <S3_G3_ROWS>... Prints one line and exits 1 on the
first difference.
"""
import os
import subprocess
import sys

EXPECT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "expect.py")


def row(i, tag):
    return [i % 16, (i * 37) % 100003, f"{tag}{i % 1000}"]


def fingerprint(t, grps=range(16)):
    keep = set(grps)
    count = ids = grp = amount = name = 0
    for i, (g, a, n) in t.items():
        if g in keep:
            count += 1
            ids += i
            grp += g
            amount += a
            name += len(n)
    return (count, ids, grp, amount, name, ids * 7919 + amount * 31 + grp)


def insert(t, lo, hi, tag):
    for i in range(lo, hi + 1):
        assert i not in t, f"insert overlaps id {i}"
        t[i] = row(i, tag)


def delete_mult(t):
    for i in [i for i in t if i % 97 == 0]:
        del t[i]


def merge(t, lo, hi, add, tag):
    updated = inserted = inserted_amount = 0
    for i in range(lo, hi + 1):
        if i in t:
            t[i][1] += add
            updated += 1
        else:
            t[i] = row(i, tag)
            inserted += 1
            inserted_amount += t[i][1]
    return updated, inserted, inserted_amount


def enumerate_lines(rows):
    out = []

    def fp(label, f):
        out.append(f"FP {label} " + " ".join(str(v) for v in f))

    s = max(1, rows // 1_000_000) * 10000
    t = {}
    insert(t, 1, s, "n")
    fp("sts.write", fingerprint(t))
    delete_mult(t)
    fp("sts.delete", fingerprint(t))
    upd, ins, ins_amt = merge(t, s - 4999, s + 5000, 7, "s")
    fp("sts.merge", fingerprint(t))
    out.append(f"INFO sts.merge.updated {upd}")
    out.append(f"INFO sts.merge.inserted {ins}")
    out.append(f"INFO sts.merge.inserted-amount {ins_amt}")
    out.append(f"INFO sts.merge.amount-growth {7 * upd}")
    before = len(t)
    insert(t, s + 100001, s + 110000, "p")
    fp("sts.append", fingerprint(t))
    out.append(f"INFO sts.append.rows {len(t) - before}")

    n = (rows // 10000) * 10000
    t = {}
    insert(t, 1, n, "n")
    fp("write", fingerprint(t))
    merge(t, rows - 49999, rows + 50000, 1, "m")
    fp("trino.merge", fingerprint(t))
    delete_mult(t)
    fp("trino.delete", fingerprint(t))
    fp("trino.maintenance", fingerprint(t))
    merge(t, rows + 40001, rows + 70000, 7, "s")
    fp("spark.merge", fingerprint(t))
    fp("spark.rewrite", fingerprint(t))
    fp("t_spark", fingerprint(t, grps=range(8)))
    insert(t, rows + 100001, rows + 200000, "p")
    fp("py.append", fingerprint(t))
    py = {}
    insert(py, 1, 200000, "y")
    fp("t_py", fingerprint(py))
    return out


def main():
    checked = 0
    for arg in sys.argv[1:]:
        rows = int(arg)
        model = subprocess.run([sys.executable, EXPECT, str(rows)], capture_output=True, text=True, check=True)
        got = model.stdout.splitlines()
        want = enumerate_lines(rows)
        for w, g in zip(want, got):
            if w != g:
                sys.exit(f"S3_G3_ROWS={rows}: expect.py printed [{g}], enumeration gives [{w}]")
        if len(want) != len(got):
            sys.exit(f"S3_G3_ROWS={rows}: expect.py printed {len(got)} lines, enumeration {len(want)}")
        checked += len(want)
    print(f"expect.py equals plain enumeration for S3_G3_ROWS {', '.join(sys.argv[1:])} ({checked} lines)")


if __name__ == "__main__":
    main()
