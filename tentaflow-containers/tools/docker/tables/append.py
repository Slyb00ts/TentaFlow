"""Adds the rows of one CSV or Parquet file to a table of "Tabele i zapytania".

TentaFlow writes this file beside the settings of Spark and runs it in the
`jobs` container with `spark-submit` (tentaflow-tables/src/jobs.rs). Nobody else
gives Spark anything to run: its key reaches every table. The file lies in a
directory of this job alone. One line on the standard output says how it ended:

    TABLES-JOB {"added": 12052, "rows": 48210}
    TABLES-JOB {"refused": "extra_column", "column": "lekarz_id"}

The columns of the file meet the columns of the table by name, whatever the case
of the letters; without names in the first line, in their order. A column of the
table the file does not have stays empty. A column of the file the table does
not have, a value that does not fit its column, or a required column left empty
stops the job before anything is written. The rows go in as one commit of
Iceberg: a failure leaves the table as it was.
"""

import argparse
import json
import os
import shutil
import sys

MARK = "TABLES-JOB "
# A refusal of the file, as opposed to a failure of the job.
REFUSED = 3
SEPARATORS = [";", ",", "\t", "|"]
# Enough of the beginning of a file to see how it is written.
SAMPLE = 64 * 1024
# A value shown back to the person who sent the file.
EXAMPLE_LETTERS = 40


class Refused(Exception):
    def __init__(self, code, **params):
        super().__init__(code)
        self.code = code
        self.params = {k: str(v) for k, v in params.items()}


def say(**what):
    print(MARK + json.dumps(what, ensure_ascii=False), flush=True)


def outside_quotes(line, mark):
    """How many times `mark` stands in `line` outside double quotes."""
    count, quoted = 0, False
    for letter in line:
        if letter == '"':
            quoted = not quoted
        elif letter == mark and not quoted:
            count += 1
    return count


def separator(head):
    """The separator of a CSV file: the one its first line has most of."""
    first = head.split("\n", 1)[0]
    counts = [(outside_quotes(first, mark), mark) for mark in SEPARATORS]
    best = max(counts, key=lambda c: c[0])
    # The first of equals wins: `max` keeps the first it found.
    return best[1] if best[0] > 0 else ","


def encoding_of(sample):
    """UTF-8, or else what Polish programs on Windows write."""
    try:
        sample.decode("utf-8")
    except UnicodeDecodeError as e:
        # A letter of two or more bytes cut by the end of the sample.
        if e.start < len(sample) - 3:
            return "windows-1250"
    return "UTF-8"


def in_utf8(path, encoding):
    """A copy of the file in UTF-8 in the work directory of the job: Spark 4
    reads CSV in UTF-8 and a few others, not in windows-1250. A byte the
    encoding has no letter for becomes U+FFFD, as Spark itself would read it."""
    copy = os.path.join(os.path.dirname(path), "work", "utf8-" + os.path.basename(path))
    with open(path, encoding=encoding, errors="replace", newline="") as source, open(
        copy, "w", encoding="utf-8", newline=""
    ) as into:
        shutil.copyfileobj(source, into, 1024 * 1024)
    return copy


def matched(file_columns, table_columns, header):
    """For each column of the table, the column of the file that fills it."""
    if not header:
        if len(file_columns) > len(table_columns):
            raise Refused(
                "too_many_columns", columns=len(file_columns), most=len(table_columns)
            )
        given = dict(zip(table_columns, file_columns))
        return [(t, given.get(t)) for t in table_columns]
    by_name = {}
    for at, column in enumerate(file_columns):
        name = column.strip().lower()
        if not name:
            raise Refused("unnamed_column", position=at + 1)
        if name in by_name:
            raise Refused("twice_named", column=column.strip())
        by_name[name] = column
    known = {t.lower() for t in table_columns}
    for name, column in by_name.items():
        if name not in known:
            raise Refused("extra_column", column=column.strip())
    return [(t, by_name.get(t.lower())) for t in table_columns]


def quoted(name):
    return "`" + name.replace("`", "``") + "`"


def fitted(value, kind, from_text):
    """The value in the type of its column; empty where it does not fit."""
    from pyspark.sql import functions as F
    from pyspark.sql.types import DecimalType, DoubleType, FloatType

    fits = value.try_cast(kind)
    if from_text and isinstance(kind, (DecimalType, DoubleType, FloatType)):
        # 18,4: a comma before the fraction, as Polish programs write it.
        dotted = F.regexp_replace(F.trim(value), r"^([+-]?[0-9]*),([0-9]+)$", "$1.$2")
        fits = F.coalesce(fits, dotted.try_cast(kind))
    return fits


def read(spark, path, form, header):
    """The rows of the file, and how a CSV file was read."""
    if form == "parquet":
        return spark.read.parquet(path), {}
    with open(path, "rb") as f:
        sample = f.read(SAMPLE)
    encoding = encoding_of(sample)
    head = sample.decode("utf-8" if encoding == "UTF-8" else "cp1250", errors="replace")
    head = head.lstrip("\ufeff")
    sep = separator(head)
    if encoding != "UTF-8":
        path = in_utf8(path, encoding)
    rows = spark.read.options(
        header="true" if header else "false",
        sep=sep,
        encoding="UTF-8",
        mode="FAILFAST",
    ).csv(path)
    first = rows.columns[0] if rows.columns else ""
    if first.startswith("\ufeff"):
        rows = rows.withColumnRenamed(first, first[1:])
    return rows, {"separator": sep, "encoding": encoding}


def append(spark, table, path, form, header):
    from pyspark.sql import functions as F

    target = spark.table(table).schema
    rows, how = read(spark, path, form, header)
    from_text = form == "csv"
    pairs = matched(rows.columns, [f.name for f in target.fields], header or not from_text)
    fields = {f.name: f for f in target.fields}
    out, checks = [], [F.count(F.lit(1)).alias("rows")]
    for at, (name, column) in enumerate(pairs):
        field = fields[name]
        if column is None:
            if not field.nullable:
                raise Refused("missing_column", column=name)
            out.append(F.lit(None).cast(field.dataType).alias(name))
            continue
        value = F.col(quoted(column))
        fits = fitted(value, field.dataType, from_text)
        out.append(fits.alias(name))
        bad = value.isNotNull() & fits.isNull()
        checks.append(F.sum(F.when(bad, 1).otherwise(0)).alias(f"bad{at}"))
        example = F.first(F.when(bad, value.cast("string")), ignorenulls=True)
        checks.append(example.alias(f"example{at}"))
        if not field.nullable:
            checks.append(F.sum(F.when(value.isNull(), 1).otherwise(0)).alias(f"empty{at}"))
    seen = rows.agg(*checks).collect()[0].asDict()
    for at, (name, column) in enumerate(pairs):
        if column is None:
            continue
        if seen.get(f"bad{at}"):
            example = (seen.get(f"example{at}") or "")[:EXAMPLE_LETTERS]
            raise Refused(
                "bad_value",
                column=column.strip(),
                kind=fields[name].dataType.simpleString(),
                rows=seen[f"bad{at}"],
                example=example,
            )
        if seen.get(f"empty{at}"):
            raise Refused("empty_value", column=column.strip(), rows=seen[f"empty{at}"])
    added = seen["rows"]
    if added == 0:
        raise Refused("no_rows")
    rows.select(*out).writeTo(table).append()
    return {"added": added, "rows": spark.table(table).count(), **how}


def main():
    asked = argparse.ArgumentParser()
    for name in ("--schema", "--table", "--file"):
        asked.add_argument(name, required=True)
    asked.add_argument("--format", choices=["csv", "parquet"], required=True)
    asked.add_argument("--header", choices=["yes", "no"], required=True)
    a = asked.parse_args()

    from pyspark.sql import SparkSession

    spark = SparkSession.builder.appName("tentaflow-append").getOrCreate()
    table = f"{quoted(a.schema)}.{quoted(a.table)}"
    try:
        said = append(spark, table, a.file, a.format, a.header == "yes")
    except Refused as r:
        say(refused=r.code, **r.params)
        spark.stop()
        sys.exit(REFUSED)
    say(**said)
    spark.stop()


if __name__ == "__main__":
    main()
