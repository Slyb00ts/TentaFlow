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
# After each step the next engine must see the same fingerprint.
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
same() {   # <scenario> <expected fp> <got fp> <what>
    if [[ -n "$2" && "$2" == "$3" ]]; then
        return 0
    fi
    fail "$1" "$4: expected [$2] got [$3]"
    return 1
}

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
        n=$((outer * 10000))
        want_count_sum="$n $((n * (n + 1) / 2))"
        if [[ "$(echo "$FP_W" | cut -d' ' -f1-2)" == "$want_count_sum" ]]; then
            result $sid PASS "$n rows, fingerprint [$FP_W]"
        else
            fail $sid "count/sum(id) [$FP_W], expected [$want_count_sum]"
        fi
    else
        fail $sid "$(tail -n 5 "$W/trino-write.log" | tr '\n' ' ' | cut -c1-400)"
    fi
fi

sid=g3.trino-maintenance
FP_T=""
if need $sid g3.trino-write; then
    if trino "MERGE INTO iceberg.g3.t_trino t
            USING (SELECT $((ROWS - 49999)) + a.x * 10000 + b.y AS id
                   FROM UNNEST(sequence(0, 9)) a(x) CROSS JOIN UNNEST(sequence(0, 9999)) b(y)) s
            ON t.id = s.id
            WHEN MATCHED THEN UPDATE SET amount = t.amount + 1
            WHEN NOT MATCHED THEN INSERT VALUES (s.id, CAST(s.id % 16 AS INTEGER), (s.id * 37) % 100003, 'm' || CAST(s.id % 1000 AS VARCHAR));
        DELETE FROM iceberg.g3.t_trino WHERE id % 97 = 0;
        ALTER TABLE iceberg.g3.t_trino EXECUTE optimize;
        SET SESSION iceberg.expire_snapshots_min_retention = '0s';
        ALTER TABLE iceberg.g3.t_trino EXECUTE expire_snapshots(retention_threshold => '0s');
        SET SESSION iceberg.remove_orphan_files_min_retention = '0s';
        ALTER TABLE iceberg.g3.t_trino EXECUTE remove_orphan_files(retention_threshold => '0s')" \
        >"$W/trino-maint.log" 2>&1; then
        FP_T="$(trino_fp t_trino 2>>"$W/trino-maint.log")"
        snaps="$(trino 'SELECT count(*) FROM iceberg.g3."t_trino$snapshots"' 2>>"$W/trino-maint.log")"
        if [[ -n "$FP_T" && "$snaps" == "1" ]]; then
            result $sid PASS "MERGE, DELETE, optimize, expire_snapshots (1 snapshot left), remove_orphan_files; [$FP_T]"
        else
            fail $sid "fingerprint [$FP_T], snapshots after expire [$snaps]"
        fi
    else
        fail $sid "$(tail -n 5 "$W/trino-maint.log" | tr '\n' ' ' | cut -c1-400)"
    fi
fi

# ---- 3. Spark + S3FileIO ---------------------------------------------------
if need g3.spark-s3fileio-read g3.trino-maintenance; then
    spark "$W/spark1.log" s3fileio step1
    got="$(fp_line t_trino.before "$W/spark1.log")"
    if same g3.spark-s3fileio-read "$FP_T" "$got" "Spark S3FileIO read of the Trino table"; then
        result g3.spark-s3fileio-read PASS "[$got]"
    fi
    FP_S="$(fp_line t_trino.after "$W/spark1.log")"
    FP_SPARK="$(fp_line t_spark "$W/spark1.log")"
    if grep -qE '^STEP merge-rewrite OK' "$W/spark1.log" && [[ -n "$FP_S" && -n "$FP_SPARK" ]]; then
        result g3.spark-merge-rewrite PASS "MERGE INTO, rewrite_data_files, CTAS t_spark; [$FP_S]"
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
        result g3.pyiceberg-append PASS "append to t_trino, new table t_py; [$FP_P]"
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

sid=g3.sts-warehouse
if py "python3 /gates/g3/lakekeeper_setup.py sts" >"$W/lakekeeper-sts.log" 2>&1; then
    result $sid PASS "$(grep -E '^OK ' "$W/lakekeeper-sts.log" | tail -n 1 | cut -c4-)"
else
    fail $sid "$(tail -n 3 "$W/lakekeeper-sts.log" | tr '\n' ' ' | cut -c1-400)"
fi

sid=g3.sts-trino-write
FP_STS_T=""
if need $sid g3.sts-warehouse; then
    if trino "CREATE SCHEMA IF NOT EXISTS iceberg_sts.g3s;
        CREATE TABLE iceberg_sts.g3s.t_sts (id BIGINT, grp INTEGER, amount BIGINT, name VARCHAR)
            WITH (format = 'PARQUET', partitioning = ARRAY['grp']);
        INSERT INTO iceberg_sts.g3s.t_sts
            SELECT id, CAST(id % 16 AS INTEGER), (id * 37) % 100003, 'n' || CAST(id % 1000 AS VARCHAR)
            FROM (SELECT a.x * 10000 + b.y + 1 AS id
                  FROM UNNEST(sequence(0, $((STS_OUTER - 1)))) a(x) CROSS JOIN UNNEST(sequence(0, 9999)) b(y));
        DELETE FROM iceberg_sts.g3s.t_sts WHERE id % 97 = 0" \
        >"$W/trino-sts.log" 2>&1; then
        FP_STS_T="$(trino_sts_fp 2>>"$W/trino-sts.log")"
        if [[ "$(echo "$FP_STS_T" | cut -d' ' -f1)" == "$(( STS_ROWS - STS_ROWS / 97 ))" ]]; then
            result $sid PASS "vended credentials only: CREATE, INSERT $STS_ROWS rows, DELETE; [$FP_STS_T]"
        else
            fail $sid "fingerprint [$FP_STS_T], expected $(( STS_ROWS - STS_ROWS / 97 )) rows"
        fi
    else
        fail $sid "$(tail -n 5 "$W/trino-sts.log" | tr '\n' ' ' | cut -c1-400)"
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
            result $sid PASS "S3FileIO without keys: read, MERGE INTO; [$FP_STS_S]"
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
            result $sid PASS "PyArrowFileIO without keys: read, append; [$FP_STS_P]"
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
