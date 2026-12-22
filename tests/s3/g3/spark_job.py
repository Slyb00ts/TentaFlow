"""Spark steps of G3. Prints `FP <label> <fingerprint>` and `STEP <name> OK ...`.

The MERGE sources and rules here are restated in expect.py, which computes
the fingerprint run.sh expects after each step: keep the two in step."""
import os
import sys

from pyspark.sql import SparkSession

mode, step = sys.argv[1], sys.argv[2]
rows = int(os.environ.get("S3_G3_ROWS", "10000000"))
# Rows of the STS table t_sts (run.sh uses the same formula).
sts_rows = max(1, rows // 1_000_000) * 10000
spark = SparkSession.builder.appName(f"g3-{mode}-{step}").getOrCreate()
spark.sparkContext.setLogLevel("WARN")


def fp(table, label, ns="g3"):
    r = spark.sql(
        "SELECT count(*), sum(id), sum(grp), sum(amount), sum(length(name)), "
        f"sum(id*7919 + amount*31 + grp) FROM lk.{ns}.{table}"
    ).collect()[0]
    print(f"FP {label} " + " ".join(str(x) for x in r), flush=True)


if mode == "s3fileio" and step == "step1":
    fp("t_trino", "t_trino.before")
    spark.range(rows + 40001, rows + 70001).createOrReplaceTempView("src")
    spark.sql("""
        MERGE INTO lk.g3.t_trino t USING src s ON t.id = s.id
        WHEN MATCHED THEN UPDATE SET amount = t.amount + 7
        WHEN NOT MATCHED THEN INSERT (id, grp, amount, name)
            VALUES (s.id, CAST(s.id % 16 AS INT), (s.id * 37) % 100003, concat('s', CAST(s.id % 1000 AS STRING)))
    """)
    # run.sh checks MERGE and rewrite_data_files separately against expect.py.
    fp("t_trino", "t_trino.merged")
    spark.sql("CALL lk.system.rewrite_data_files(table => 'g3.t_trino', options => map('rewrite-all', 'true'))").show()
    print("STEP merge-rewrite OK", flush=True)
    fp("t_trino", "t_trino.after")
    spark.sql("CREATE TABLE lk.g3.t_spark USING iceberg PARTITIONED BY (grp) AS "
              "SELECT * FROM lk.g3.t_trino WHERE grp < 8")
    fp("t_spark", "t_spark")
elif mode == "s3fileio" and step == "step2":
    fp("t_py", "t_py")
    fp("t_trino", "t_trino.before")
elif mode == "vended" and step == "merge":
    # No S3 key in this JVM: every object request signs with the session
    # credentials Lakekeeper vended for the table.
    fp("t_sts", "t_sts.before", ns="g3s")
    spark.range(sts_rows - 4999, sts_rows + 5001).createOrReplaceTempView("src")
    spark.sql("""
        MERGE INTO lk.g3s.t_sts t USING src s ON t.id = s.id
        WHEN MATCHED THEN UPDATE SET amount = t.amount + 7
        WHEN NOT MATCHED THEN INSERT (id, grp, amount, name)
            VALUES (s.id, CAST(s.id % 16 AS INT), (s.id * 37) % 100003, concat('s', CAST(s.id % 1000 AS STRING)))
    """)
    print("STEP merge OK", flush=True)
    fp("t_sts", "t_sts.after", ns="g3s")
elif mode == "s3a":
    fp("t_trino", "t_trino.before")
    fp("t_spark", "t_spark")
    fp("t_py", "t_py")
    out = "s3a://landing/g3/magic"
    spark.range(0, 2_000_000).selectExpr("id", "id % 7 AS k").repartition(8).write.mode("overwrite").parquet(out)
    n = spark.read.parquet(out).count()
    # Spark's readers skip "_" files; read the S3A commit summary directly.
    jvm = spark._jvm
    path = jvm.org.apache.hadoop.fs.Path(out + "/_SUCCESS")
    stream = path.getFileSystem(spark._jsc.hadoopConfiguration()).open(path)
    try:
        success = jvm.org.apache.commons.io.IOUtils.toString(stream, "UTF-8")
    finally:
        stream.close()
    committer = "magic" if '"magic"' in success.replace(" ", "") or "MagicS3GuardCommitter" in success else "unknown"
    if n == 2_000_000 and committer == "magic":
        print(f"STEP magic-committer OK rows={n} committer={committer}", flush=True)
    else:
        print(f"STEP magic-committer FAIL rows={n} _SUCCESS={success[:300]}", flush=True)
else:
    raise SystemExit(f"unknown {mode} {step}")
spark.stop()
