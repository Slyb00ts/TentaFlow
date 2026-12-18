#!/usr/bin/env bash
# =============================================================================
# G3 lakehouse scenario (plan section 17 steps 2-3), run on the host by
# scripts/s3-gates.sh after `compose --profile lakehouse up` (postgres,
# lakekeeper, trino are running; spark and py run as one-off containers).
#
#   1. buckets `warehouse` and `landing`; Lakekeeper warehouse `tfs3` on
#      s3://warehouse with the S3 profile and Lakekeeper's own validation
#   2. Trino: table g3.t_trino, S3_G3_ROWS rows, MERGE, DELETE, optimize,
#      expire_snapshots, remove_orphan_files
#   3. Spark 4.1 + Iceberg S3FileIO: read, MERGE INTO, rewrite_data_files,
#      new table g3.t_spark
#   4. pyiceberg + PyArrow: read both, append to t_trino, new table g3.t_py
#   5. Spark with S3A (HadoopFileIO): read every table; Parquet through the
#      S3A magic committer to s3://landing
#   6. cross reads: every table read by the engines that did not write it.
#   7. STS (S3-6): warehouse `tfs3sts` with `sts-enabled`; Trino, Spark
#      (S3FileIO) and pyiceberg hold no S3 key and work on table g3s.t_sts
#      with the session credentials Lakekeeper vends; the session is refused
#      outside the table location. Steps 1-6 keep the service-key path.
#
# The fingerprint of a table (same SQL in every engine, exact integers):
#   count, sum(id), sum(grp), sum(amount), sum(length(name)),
#   sum(id*7919 + amount*31 + grp)
# After each step the next engine must see the same fingerprint. Every
# data-changing step (INSERT, MERGE, DELETE, optimize/expire/orphans, rewrite,
# CTAS, append) must also produce the fingerprint expect.py computes from
# S3_G3_ROWS and the change rules alone, so engines that agree on a wrong
# table (say a MERGE that inserts but skips its update) still fail.
# =============================================================================
set -uo pipefail
G="$TFS3_GATES/g3"
COMPOSE=(docker compose -f "$TFS3_GATES/compose.yaml" --project-directory "$TFS3_GATES" --profile lakehouse)
W="$TFS3_WORK/data/g3"
mkdir -p "$W"
chmod 0777 "$W"
ROWS="${S3_G3_ROWS:-10000000}"
FAILED_DEP=""

result() { echo "RESULT $1 $2 ${3:-}"; }
fp_line() { grep -E "^FP $1 " "$2" | tail -n 1 | cut -d' ' -f3-; }

trino() {   # SQL statements separated by ';'
    docker exec tf-s3-trino trino --output-format TSV --execute "$1"
}
trino_fp() {   # <table>
    trino "SELECT count(*), sum(id), sum(grp), sum(amount), sum(length(name)), sum(id*7919 + amount*31 + grp) FROM iceberg.g3.$1" \
        | tr '\t' ' '
}
py() { "${COMPOSE[@]}" run --rm -T py -c "$1"; }
spark() {   # <log> <job args...>
    local log="$1"
    shift
    "${COMPOSE[@]}" run --rm -T spark /gates/g3/spark.sh "$@" >"$log" 2>&1
}
need() {   # <scenario> <dependency scenario>... : FAIL early when a dependency failed
    local sid="$1" dep
    shift
    for dep in "$@"; do
        if [[ " $FAILED_DEP " == *" $dep "* ]]; then
            result "$sid" FAIL "skipped: $dep failed"
            FAILED_DEP+=" $sid"
            return 1
        fi
    done
}
fail() { result "$1" FAIL "${2:-}"; FAILED_DEP+=" $1"; }
FP_FIELDS=(count "sum(id)" "sum(grp)" "sum(amount)" "sum(length(name))" "sum(id*7919+amount*31+grp)")
fp_diff() {   # <fp> <fp>: names of the fields that differ
    local -a a b
    local i out=""
    read -r -a a <<<"$1"
    read -r -a b <<<"$2"
    for i in 0 1 2 3 4 5; do
        [[ "${a[i]:-}" != "${b[i]:-}" ]] && out+=", ${FP_FIELDS[i]}"
    done
    echo "${out#, }"
}
fpf() { echo "$2" | cut -d' ' -f"$1"; }   # <field 1-6> <fp>
same() {   # <scenario> <expected fp> <got fp> <what>
    if [[ -n "$2" && "$2" == "$3" ]]; then
        return 0
    fi
    fail "$1" "$4: expected [$2] got [$3]${2:+ (differs: $(fp_diff "$2" "$3"))}"
    return 1
}

# Expected fingerprints, computed on the host from S3_G3_ROWS and the change
# rules alone (expect.py), never from what an engine read.
EXP="$W/expected.txt"
# A step without its expectation (expect.py refused this S3_G3_ROWS) fails.
python3 "$G/expect.py" "$ROWS" >"$EXP" 2>"$W/expect.log" || true
exp_info() { grep -E "^INFO $1 " "$EXP" | tail -n 1 | cut -d' ' -f3; }
check() {   # <scenario> <expect.py label> <got fp> <what>: the step produced the computed fingerprint
    local want
    want="$(fp_line "$2" "$EXP")"
    if [[ -z "$want" ]]; then
        fail "$1" "$4: no computed expectation $2 for S3_G3_ROWS=$ROWS: $(tail -n 1 "$W/expect.log")"
        return 1
    fi
    same "$1" "$want" "$3" "$4 vs computed expectation $2"
}

# ---- 0. the closed-form model against plain row enumeration ----------------
# Small row counts only: enumeration of S3_G3_ROWS itself would take minutes.
sid=g3.expected-model
if out="$(python3 "$G/expect_check.py" 50000 59999 2>&1)"; then
    result $sid PASS "$out"
else
    fail $sid "$(echo "$out" | tail -n 1 | cut -c1-400)"
fi

# ---- 1. buckets and the Lakekeeper warehouse --------------------------------
sid=g3.lakekeeper-warehouse
if py "python3 /gates/g3/lakekeeper_setup.py" >"$W/lakekeeper.log" 2>&1; then
    result $sid PASS "$(grep -E '^OK ' "$W/lakekeeper.log" | tail -n 1 | cut -c4-)"
else
    fail $sid "$(tail -n 3 "$W/lakekeeper.log" | tr '\n' ' ' | cut -c1-400)"
fi

# ---- 2. Trino writes -------------------------------------------------------
sid=g3.trino-write
if need $sid g3.lakekeeper-warehouse; then
    outer=$((ROWS / 10000))
    if trino "CREATE SCHEMA IF NOT EXISTS iceberg.g3;
        CREATE TABLE iceberg.g3.t_trino (id BIGINT, grp INTEGER, amount BIGINT, name VARCHAR)
            WITH (format = 'PARQUET', partitioning = ARRAY['grp']);
        INSERT INTO iceberg.g3.t_trino
            SELECT id, CAST(id % 16 AS INTEGER), (id * 37) % 100003, 'n' || CAST(id % 1000 AS VARCHAR)
            FROM (SELECT a.x * 10000 + b.y + 1 AS id
                  FROM UNNEST(sequence(0, $((outer - 1)))) a(x) CROSS JOIN UNNEST(sequence(0, 9999)) b(y))" \
        >"$W/trino-write.log" 2>&1; then
        FP_W="$(trino_fp t_trino 2>>"$W/trino-write.log")"
        if check $sid write "$FP_W" "Trino read after INSERT"; then
            result $sid PASS "$((outer * 10000)) rows, fingerprint [$FP_W] as computed"
        fi
    else
        fail $sid "$(tail -n 5 "$W/trino-write.log" | tr '\n' ' ' | cut -c1-400)"
    fi
fi

# MERGE, DELETE and the maintenance run as separate statements so that each
# result is checked against its own computed fingerprint.
sid=g3.trino-maintenance
FP_T=""
if need $sid g3.trino-write; then
    log="$W/trino-maint.log"
    : >"$log"
    if ! trino "MERGE INTO iceberg.g3.t_trino t
            USING (SELECT $((ROWS - 49999)) + a.x * 10000 + b.y AS id
                   FROM UNNEST(sequence(0, 9)) a(x) CROSS JOIN UNNEST(sequence(0, 9999)) b(y)) s
            ON t.id = s.id
            WHEN MATCHED THEN UPDATE SET amount = t.amount + 1
            WHEN NOT MATCHED THEN INSERT VALUES (s.id, CAST(s.id % 16 AS INTEGER), (s.id * 37) % 100003, 'm' || CAST(s.id % 1000 AS VARCHAR))" \
        >>"$log" 2>&1; then
        fail $sid "MERGE: $(tail -n 5 "$log" | tr '\n' ' ' | cut -c1-400)"
    elif ! check $sid trino.merge "$(trino_fp t_trino 2>>"$log")" "Trino read after MERGE"; then
        :
    elif ! trino "DELETE FROM iceberg.g3.t_trino WHERE id % 97 = 0" >>"$log" 2>&1; then
        fail $sid "DELETE: $(tail -n 5 "$log" | tr '\n' ' ' | cut -c1-400)"
    elif ! check $sid trino.delete "$(trino_fp t_trino 2>>"$log")" "Trino read after DELETE id % 97 = 0"; then
        :
    elif ! trino "ALTER TABLE iceberg.g3.t_trino EXECUTE optimize;
        SET SESSION iceberg.expire_snapshots_min_retention = '0s';
        ALTER TABLE iceberg.g3.t_trino EXECUTE expire_snapshots(retention_threshold => '0s');
        SET SESSION iceberg.remove_orphan_files_min_retention = '0s';
        ALTER TABLE iceberg.g3.t_trino EXECUTE remove_orphan_files(retention_threshold => '0s')" \
        >>"$log" 2>&1; then
        fail $sid "optimize, expire_snapshots, remove_orphan_files: $(tail -n 5 "$log" | tr '\n' ' ' | cut -c1-400)"
    else
        FP_T="$(trino_fp t_trino 2>>"$log")"
        snaps="$(trino 'SELECT count(*) FROM iceberg.g3."t_trino$snapshots"' 2>>"$log")"
        if ! check $sid trino.maintenance "$FP_T" "Trino read after optimize, expire_snapshots, remove_orphan_files"; then
            :
        elif [[ "$snaps" != "1" ]]; then
            fail $sid "snapshots after expire [$snaps], expected 1"
        else
            result $sid PASS "MERGE, DELETE, optimize, expire_snapshots (1 snapshot left), remove_orphan_files, each as computed; [$FP_T]"
        fi
    fi
fi

# ---- 3. Spark + S3FileIO ---------------------------------------------------
if need g3.spark-s3fileio-read g3.trino-maintenance; then
    spark "$W/spark1.log" s3fileio step1
    got="$(fp_line t_trino.before "$W/spark1.log")"
    if same g3.spark-s3fileio-read "$FP_T" "$got" "Spark S3FileIO read of the Trino table"; then
        result g3.spark-s3fileio-read PASS "[$got]"
    fi
    merged="$(fp_line t_trino.merged "$W/spark1.log")"
    FP_S="$(fp_line t_trino.after "$W/spark1.log")"
    FP_SPARK="$(fp_line t_spark "$W/spark1.log")"
    if grep -qE '^STEP merge-rewrite OK' "$W/spark1.log" && [[ -n "$FP_S" && -n "$FP_SPARK" ]]; then
        if check g3.spark-merge-rewrite spark.merge "$merged" "Spark read after MERGE INTO" \
            && check g3.spark-merge-rewrite spark.rewrite "$FP_S" "Spark read after rewrite_data_files" \
            && check g3.spark-merge-rewrite t_spark "$FP_SPARK" "Spark read of t_spark (CTAS, grp < 8)"; then
            result g3.spark-merge-rewrite PASS "MERGE INTO, rewrite_data_files, CTAS t_spark, each as computed; [$FP_S]"
        fi
    else
        fail g3.spark-merge-rewrite "$(grep -E 'Exception|Error' "$W/spark1.log" | head -n 3 | tr '\n' ' ' | cut -c1-400)"
    fi
else
    need g3.spark-merge-rewrite g3.spark-s3fileio-read
fi

sid=g3.trino-reads-spark
if need $sid g3.spark-merge-rewrite; then
    a="$(trino_fp t_trino 2>"$W/trino-reads-spark.log")"
    b="$(trino_fp t_spark 2>>"$W/trino-reads-spark.log")"
    if same $sid "$FP_S" "$a" "Trino read of t_trino after Spark" && same $sid "$FP_SPARK" "$b" "Trino read of t_spark"; then
        result $sid PASS
    fi
fi

# ---- 4. pyiceberg ----------------------------------------------------------
if need g3.pyiceberg-read g3.spark-merge-rewrite; then
    py "python3 /gates/g3/pyiceberg_job.py" >"$W/pyiceberg.log" 2>&1
    a="$(fp_line t_trino.before "$W/pyiceberg.log")"
    b="$(fp_line t_spark "$W/pyiceberg.log")"
    if same g3.pyiceberg-read "$FP_S" "$a" "pyiceberg read of t_trino" \
        && same g3.pyiceberg-read "$FP_SPARK" "$b" "pyiceberg read of t_spark"; then
        result g3.pyiceberg-read PASS "[$a]"
    fi
    FP_P="$(fp_line t_trino.after "$W/pyiceberg.log")"
    FP_PY="$(fp_line t_py "$W/pyiceberg.log")"
    if grep -qE '^STEP append OK' "$W/pyiceberg.log" && [[ -n "$FP_P" && -n "$FP_PY" ]]; then
        if check g3.pyiceberg-append py.append "$FP_P" "pyiceberg read after append to t_trino" \
            && check g3.pyiceberg-append t_py "$FP_PY" "pyiceberg read of t_py"; then
            result g3.pyiceberg-append PASS "append to t_trino, new table t_py, both as computed; [$FP_P]"
        fi
    else
        fail g3.pyiceberg-append "$(grep -E 'Error|Exception' "$W/pyiceberg.log" | tail -n 3 | tr '\n' ' ' | cut -c1-400)"
    fi
else
    need g3.pyiceberg-append g3.pyiceberg-read
fi

sid=g3.trino-reads-pyiceberg
if need $sid g3.pyiceberg-append; then
    a="$(trino_fp t_trino 2>"$W/trino-reads-py.log")"
    b="$(trino_fp t_py 2>>"$W/trino-reads-py.log")"
    if same $sid "$FP_P" "$a" "Trino read of t_trino after pyiceberg" && same $sid "$FP_PY" "$b" "Trino read of t_py"; then
        result $sid PASS
    fi
fi

# ---- 5. Spark S3FileIO reads the pyiceberg table; Spark S3A reads everything
sid=g3.spark-reads-pyiceberg
if need $sid g3.pyiceberg-append; then
    spark "$W/spark2.log" s3fileio step2
    a="$(fp_line t_py "$W/spark2.log")"
    b="$(fp_line t_trino.before "$W/spark2.log")"
    if same $sid "$FP_PY" "$a" "Spark S3FileIO read of t_py" && same $sid "$FP_P" "$b" "Spark S3FileIO read of t_trino"; then
        result $sid PASS
    fi
fi

sid=g3.spark-s3a-read
if need $sid g3.pyiceberg-append; then
    spark "$W/spark-s3a.log" s3a all
    a="$(fp_line t_trino.before "$W/spark-s3a.log")"
    b="$(fp_line t_spark "$W/spark-s3a.log")"
    c="$(fp_line t_py "$W/spark-s3a.log")"
    if same $sid "$FP_P" "$a" "S3A read of t_trino" && same $sid "$FP_SPARK" "$b" "S3A read of t_spark" \
        && same $sid "$FP_PY" "$c" "S3A read of t_py"; then
        result $sid PASS "HadoopFileIO over S3A, three tables"
    fi
    if grep -qE '^STEP magic-committer OK' "$W/spark-s3a.log"; then
        result g3.spark-s3a-magic-committer PASS "$(grep -E '^STEP magic-committer OK' "$W/spark-s3a.log" | cut -d' ' -f4-)"
    else
        fail g3.spark-s3a-magic-committer "$(grep -E 'Exception|Error' "$W/spark-s3a.log" | head -n 3 | tr '\n' ' ' | cut -c1-400)"
    fi
else
    need g3.spark-s3a-magic-committer g3.spark-s3a-read
fi

# ---- 7. STS: vended credentials (S3-6) ----------------------------------------
STS_ROWS=$(( ROWS / 1000000 ))
(( STS_ROWS < 1 )) && STS_ROWS=1
STS_OUTER=$STS_ROWS
STS_ROWS=$(( STS_ROWS * 10000 ))
trino_sts_fp() {
    trino "SELECT count(*), sum(id), sum(grp), sum(amount), sum(length(name)), sum(id*7919 + amount*31 + grp) FROM iceberg_sts.g3s.t_sts" \
        | tr '\t' ' '
}
# Explicit growth checks of the STS MERGE and append, from the fingerprints
# observed before and after the step. Called after `check` accepted both, so
# every field is an integer. The MERGE note lands in STS_MERGE_NOTE.
STS_MERGE_NOTE=""
sts_merge_grew() {   # <scenario> <fp before> <fp after>
    local upd ins ins_amt growth rows amt
    upd="$(exp_info sts.merge.updated)"
    ins="$(exp_info sts.merge.inserted)"
    ins_amt="$(exp_info sts.merge.inserted-amount)"
    growth="$(exp_info sts.merge.amount-growth)"
    if [[ -z "$upd" || -z "$ins" || -z "$ins_amt" || -z "$growth" ]]; then
        fail "$1" "no computed MERGE growth for S3_G3_ROWS=$ROWS"
        return 1
    fi
    rows=$(( $(fpf 1 "$3") - $(fpf 1 "$2") ))
    # sum(amount) after - before - the computed amounts of the inserted rows
    amt=$(( $(fpf 4 "$3") - $(fpf 4 "$2") - ins_amt ))
    if (( rows != ins || amt != growth )); then
        fail "$1" "MERGE INTO added $rows rows (expected $ins inserted); sum(amount) of the rows that existed before grew by $amt (expected $growth = 7 x $upd updated rows)"
        return 1
    fi
    STS_MERGE_NOTE="$upd updated, sum(amount) of the existing rows +$amt = 7 x $upd; $rows inserted"
}
sts_append_grew() {   # <scenario> <fp before> <fp after>
    local want rows
    want="$(exp_info sts.append.rows)"
    rows=$(( $(fpf 1 "$3") - $(fpf 1 "$2") ))
    if [[ -z "$want" || "$rows" != "$want" ]]; then
        fail "$1" "append added $rows rows, expected ${want:-?}"
        return 1
    fi
}

sid=g3.sts-warehouse
if py "python3 /gates/g3/lakekeeper_setup.py sts" >"$W/lakekeeper-sts.log" 2>&1; then
    result $sid PASS "$(grep -E '^OK ' "$W/lakekeeper-sts.log" | tail -n 1 | cut -c4-)"
else
    fail $sid "$(tail -n 3 "$W/lakekeeper-sts.log" | tr '\n' ' ' | cut -c1-400)"
fi

sid=g3.sts-trino-write
FP_STS_T=""
if need $sid g3.sts-warehouse; then
    log="$W/trino-sts.log"
    : >"$log"
    if ! trino "CREATE SCHEMA IF NOT EXISTS iceberg_sts.g3s;
        CREATE TABLE iceberg_sts.g3s.t_sts (id BIGINT, grp INTEGER, amount BIGINT, name VARCHAR)
            WITH (format = 'PARQUET', partitioning = ARRAY['grp']);
        INSERT INTO iceberg_sts.g3s.t_sts
            SELECT id, CAST(id % 16 AS INTEGER), (id * 37) % 100003, 'n' || CAST(id % 1000 AS VARCHAR)
            FROM (SELECT a.x * 10000 + b.y + 1 AS id
                  FROM UNNEST(sequence(0, $((STS_OUTER - 1)))) a(x) CROSS JOIN UNNEST(sequence(0, 9999)) b(y))" \
        >>"$log" 2>&1; then
        fail $sid "$(tail -n 5 "$log" | tr '\n' ' ' | cut -c1-400)"
    elif ! check $sid sts.write "$(trino_sts_fp 2>>"$log")" "Trino (vended) read after INSERT"; then
        :
    elif ! trino "DELETE FROM iceberg_sts.g3s.t_sts WHERE id % 97 = 0" >>"$log" 2>&1; then
        fail $sid "DELETE: $(tail -n 5 "$log" | tr '\n' ' ' | cut -c1-400)"
    else
        FP_STS_T="$(trino_sts_fp 2>>"$log")"
        if check $sid sts.delete "$FP_STS_T" "Trino (vended) read after DELETE id % 97 = 0"; then
            result $sid PASS "vended credentials only: CREATE, INSERT $STS_ROWS rows, DELETE $(( STS_ROWS - $(fpf 1 "$FP_STS_T") )), each as computed; [$FP_STS_T]"
        fi
    fi
fi

sid=g3.sts-spark-merge
FP_STS_S=""
if need $sid g3.sts-trino-write; then
    spark "$W/spark-sts.log" vended merge
    got="$(fp_line t_sts.before "$W/spark-sts.log")"
    FP_STS_S="$(fp_line t_sts.after "$W/spark-sts.log")"
    if same $sid "$FP_STS_T" "$got" "Spark (vended) read of the Trino table"; then
        if grep -qE '^STEP merge OK' "$W/spark-sts.log" && [[ -n "$FP_STS_S" ]]; then
            if check $sid sts.merge "$FP_STS_S" "Spark (vended) read after MERGE INTO" \
                && sts_merge_grew $sid "$got" "$FP_STS_S"; then
                result $sid PASS "S3FileIO without keys: read, MERGE INTO ($STS_MERGE_NOTE) as computed; [$FP_STS_S]"
            fi
        else
            fail $sid "$(grep -E 'Exception|Error' "$W/spark-sts.log" | head -n 3 | tr '\n' ' ' | cut -c1-400)"
        fi
    fi
fi

sid=g3.sts-pyiceberg-append
FP_STS_P=""
if need $sid g3.sts-spark-merge; then
    py "python3 /gates/g3/sts_job.py" >"$W/pyiceberg-sts.log" 2>&1
    got="$(fp_line t_sts.before "$W/pyiceberg-sts.log")"
    FP_STS_P="$(fp_line t_sts.after "$W/pyiceberg-sts.log")"
    if same $sid "$FP_STS_S" "$got" "pyiceberg (vended) read after Spark"; then
        if grep -qE '^STEP append OK' "$W/pyiceberg-sts.log" && [[ -n "$FP_STS_P" ]]; then
            if check $sid sts.append "$FP_STS_P" "pyiceberg (vended) read after append" \
                && sts_append_grew $sid "$got" "$FP_STS_P"; then
                result $sid PASS "PyArrowFileIO without keys: read, append +$(exp_info sts.append.rows) rows as computed; [$FP_STS_P]"
            fi
        else
            fail $sid "$(grep -E 'Error|Exception' "$W/pyiceberg-sts.log" | tail -n 3 | tr '\n' ' ' | cut -c1-400)"
        fi
    fi
fi

sid=g3.sts-scope
if need $sid g3.sts-pyiceberg-append; then
    if grep -qE '^STEP scope OK' "$W/pyiceberg-sts.log"; then
        result $sid PASS "$(grep -E '^STEP scope OK' "$W/pyiceberg-sts.log" | cut -d' ' -f4-)"
    else
        fail $sid "$(grep -E 'STEP scope|Error|Exception' "$W/pyiceberg-sts.log" | tail -n 3 | tr '\n' ' ' | cut -c1-400)"
    fi
fi

sid=g3.sts-trino-reads
if need $sid g3.sts-pyiceberg-append; then
    got="$(trino_sts_fp 2>"$W/trino-sts-reads.log")"
    if same $sid "$FP_STS_P" "$got" "Trino (vended) read after pyiceberg"; then
        result $sid PASS "[$got]"
    fi
fi

# Logs of the steps next to the gate logs.
cp -r "$W" "$(dirname "$TFS3_WORK")/g3" 2>/dev/null || true
