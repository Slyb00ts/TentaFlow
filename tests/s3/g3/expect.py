"""Expected fingerprints of the G3 tables, computed from S3_G3_ROWS alone.

run.sh compares every data-changing step with these numbers, so engines that
agree with each other on a wrong table (a MERGE that inserts but skips its
update, a DELETE that removes other rows, a rewrite that drops a file) still
fail. Nothing here reads a table: the model replays the change rules of
run.sh, spark_job.py, pyiceberg_job.py and sts_job.py:

  generator  grp = id % 16, amount = (id * 37) % 100003,
             name = <tag> || (id % 1000), tag n (Trino INSERT), m (Trino
             MERGE), s (Spark MERGE), p (pyiceberg append), y (t_py)
  MERGE      source ids lo..hi ON t.id = s.id: matched rows amount + k,
             the other source ids inserted with the generator
  R = S3_G3_ROWS, N = (R // 10000) * 10000
  tfs3       Trino INSERT ids 1..N (n); MERGE R-49999..R+50000, +1 (m);
             DELETE id % 97 = 0; optimize, expire_snapshots,
             remove_orphan_files: no change; Spark MERGE R+40001..R+70000,
             +7 (s); rewrite_data_files: no change; t_spark = t_trino WHERE
             grp < 8; pyiceberg append R+100001..R+200000 (p);
             t_py = ids 1..200000 (y)
  tfs3sts    S = max(1, R // 1000000) * 10000: Trino INSERT ids 1..S (n);
             DELETE id % 97 = 0; Spark MERGE S-4999..S+5000, +7 (s);
             pyiceberg append S+100001..S+110000 (p)

Every sum is closed form (arithmetic series and floor sums over arithmetic
progressions), so 10 million rows take milliseconds.

Usage: expect.py <S3_G3_ROWS>. Prints per step
  FP <label> <count> <sum(id)> <sum(grp)> <sum(amount)> <sum(length(name))> <sum(id*7919 + amount*31 + grp)>
and `INFO <name> <value>` for the explicit checks of the STS MERGE and append.
Below S3_G3_ROWS = 50000 it prints only the tfs3sts lines and exits 1.
"""
import sys

GRP_MOD = 16                     # grp = id % 16
AMT_MUL, AMT_MOD = 37, 100003    # amount = (id * 37) % 100003
NAME_MOD = 1000                  # name = tag || (id % 1000)
DEL_MOD = 97                     # DELETE ... WHERE id % 97 = 0
ZERO = (0, 0, 0, 0, 0)           # count, sum(id), sum(grp), sum(amount), sum(length(name))


def floor_sum(n, m, a, b):
    """sum(floor((a*i + b) / m) for i in range(n)) for a, b >= 0, m >= 1."""
    total = 0
    while n > 0:
        if a >= m:
            total += (a // m) * n * (n - 1) // 2
            a %= m
        if b >= m:
            total += (b // m) * n
            b %= m
        y = a * n + b
        if y < m:
            break
        n, b, m, a = y // m, y % m, a, m
    return total


def mod_sum(n, m, a, b):
    """sum((a*i + b) % m for i in range(n))."""
    return a * n * (n - 1) // 2 + b * n - m * floor_sum(n, m, a, b)


def count_ge(n, m, a, b, t):
    """Number of i in range(n) with (a*i + b) % m >= t, for 0 < t <= m."""
    return floor_sum(n, m, a, b + m - t) - floor_sum(n, m, a, b)


def plus(x, y):
    return tuple(a + b for a, b in zip(x, y))


def minus(x, y):
    return tuple(a - b for a, b in zip(x, y))


def progression(lo, hi, mod, rem, tag, bump):
    """Sums over the generated rows with ids lo..hi and id % mod == rem."""
    first = lo + (rem - lo) % mod
    if first > hi:
        return ZERO
    n = (hi - first) // mod + 1
    ids = first * n + mod * n * (n - 1) // 2
    grp = mod_sum(n, GRP_MOD, mod, first)
    amount = mod_sum(n, AMT_MOD, AMT_MUL * mod, AMT_MUL * first) + bump * n
    # length(name) = len(tag) + len(str(id % 1000)), the digits being
    # 1 + [id % 1000 >= 10] + [id % 1000 >= 100]
    name = (len(tag) + 1) * n + count_ge(n, NAME_MOD, mod, first, 10) + count_ge(n, NAME_MOD, mod, first, 100)
    return (n, ids, grp, amount, name)


def mult_rem(g):
    """The residue mod 16*97 of the multiples of 97 with id % 16 == g."""
    return next(c for c in range(0, GRP_MOD * DEL_MOD, DEL_MOD) if c % GRP_MOD == g)


def piece_sums(piece, grps):
    lo, hi, kind, tag, bump = piece
    total = ZERO
    for g in grps:
        every = progression(lo, hi, GRP_MOD, g, tag, bump)
        mult = progression(lo, hi, GRP_MOD * DEL_MOD, mult_rem(g), tag, bump)
        total = plus(total, {"all": every, "kept": minus(every, mult), "mult": mult}[kind])
    return total


class Table:
    """Rows as pieces (lo, hi, kind, tag, bump): ids lo..hi, either all of them
    (kind "all"), only those with id % 97 != 0 ("kept") or only the multiples
    of 97 ("mult"); each row as generated, amount raised by bump."""

    def __init__(self):
        self.pieces = []

    def sums(self, pieces=None, grps=range(GRP_MOD)):
        total = ZERO
        for p in self.pieces if pieces is None else pieces:
            total = plus(total, piece_sums(p, grps))
        return total

    def fingerprint(self, grps=range(GRP_MOD)):
        count, ids, grp, amount, name = self.sums(grps=grps)
        return (count, ids, grp, amount, name, ids * 7919 + amount * 31 + grp)

    def insert(self, lo, hi, tag):
        """INSERT or append of new ids lo..hi."""
        assert all(phi < lo or plo > hi for plo, phi, *_ in self.pieces), "insert overlaps existing ids"
        self.pieces.append((lo, hi, "all", tag, 0))

    def delete_mult(self):
        """DELETE ... WHERE id % 97 = 0."""
        self.pieces = [(lo, hi, "kept", tag, bump) for lo, hi, kind, tag, bump in self.pieces if kind != "mult"]

    def merge(self, lo, hi, add, tag):
        """MERGE with source ids lo..hi: matched rows amount + add, missing ids
        inserted. Returns (sums of the matched rows before the update, sums of
        the inserted rows)."""
        out, matched = [], []
        for plo, phi, kind, ptag, pbump in self.pieces:
            if plo < lo:
                out.append((plo, min(phi, lo - 1), kind, ptag, pbump))
            if phi > hi:
                out.append((max(plo, hi + 1), phi, kind, ptag, pbump))
            a, b = max(plo, lo), min(phi, hi)
            if a <= b:
                matched.append((a, b, kind, ptag, pbump))
                out.append((a, b, kind, ptag, pbump + add))
        # Split lo..hi where a piece starts or ends; every elementary interval
        # is then covered by whole pieces only.
        cuts = sorted({lo, hi + 1} | {x for plo, phi, *_ in self.pieces for x in (plo, phi + 1) if lo < x <= hi})
        inserted = []
        for a, b in zip(cuts, cuts[1:]):
            kinds = {kind for plo, phi, kind, *_ in self.pieces if plo <= a and b - 1 <= phi}
            if "all" in kinds or {"kept", "mult"} <= kinds:
                continue
            missing = "mult" if "kept" in kinds else "kept" if "mult" in kinds else "all"
            inserted.append((a, b - 1, missing, tag, 0))
        self.pieces = out + inserted
        return self.sums(matched), self.sums(inserted)


def show(label, fp):
    print(f"FP {label} " + " ".join(str(v) for v in fp))


def main():
    rows = int(sys.argv[1])
    sts(rows)
    if rows < 50000:
        # Ids <= 0 would enter t_trino, and Trino's % keeps the sign.
        sys.exit(f"S3_G3_ROWS={rows}: the Trino MERGE source starts at S3_G3_ROWS - 49999, "
                 "the expectation of warehouse tfs3 needs S3_G3_ROWS >= 50000")
    service_keys(rows)


def service_keys(rows):
    """Warehouse tfs3 (service keys): t_trino, t_spark, t_py."""
    n = (rows // 10000) * 10000
    t = Table()
    t.insert(1, n, "n")
    show("write", t.fingerprint())
    t.merge(rows - 49999, rows + 50000, 1, "m")
    show("trino.merge", t.fingerprint())
    t.delete_mult()
    show("trino.delete", t.fingerprint())
    show("trino.maintenance", t.fingerprint())          # optimize, expire, orphans
    t.merge(rows + 40001, rows + 70000, 7, "s")
    show("spark.merge", t.fingerprint())
    show("spark.rewrite", t.fingerprint())              # rewrite_data_files
    show("t_spark", t.fingerprint(grps=range(8)))       # CTAS ... WHERE grp < 8
    t.insert(rows + 100001, rows + 200000, "p")
    show("py.append", t.fingerprint())
    py = Table()
    py.insert(1, 200000, "y")
    show("t_py", py.fingerprint())


def sts(rows):
    """Warehouse tfs3sts (vended STS credentials): g3s.t_sts."""
    s = max(1, rows // 1_000_000) * 10000
    t = Table()
    t.insert(1, s, "n")
    show("sts.write", t.fingerprint())
    t.delete_mult()
    show("sts.delete", t.fingerprint())
    upd, ins = t.merge(s - 4999, s + 5000, 7, "s")
    show("sts.merge", t.fingerprint())
    print(f"INFO sts.merge.updated {upd[0]}")
    print(f"INFO sts.merge.inserted {ins[0]}")
    print(f"INFO sts.merge.inserted-amount {ins[3]}")
    print(f"INFO sts.merge.amount-growth {7 * upd[0]}")  # of the rows that existed before
    before = t.fingerprint()[0]
    t.insert(s + 100001, s + 110000, "p")
    show("sts.append", t.fingerprint())
    print(f"INFO sts.append.rows {t.fingerprint()[0] - before}")


if __name__ == "__main__":
    main()
