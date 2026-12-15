"""pyiceberg 0.12 + PyArrow steps of G3: read t_trino and t_spark, append to
t_trino, create and fill t_py. Prints `FP <label> ...` and `STEP append OK`."""
import os
import subprocess

# PyArrow's S3 client (AWS SDK C++ over curl) trusts the system store.
subprocess.run(["cp", "/certs/ca.pem", "/usr/local/share/ca-certificates/tfs3.crt"], check=True)
subprocess.run(["update-ca-certificates"], check=True, capture_output=True)

import pyarrow as pa  # noqa: E402
import pyarrow.compute as pc  # noqa: E402
from pyiceberg.catalog import load_catalog  # noqa: E402
from pyiceberg.schema import Schema  # noqa: E402
from pyiceberg.types import IntegerType, LongType, NestedField, StringType  # noqa: E402

rows = int(os.environ.get("S3_G3_ROWS", "10000000"))
cat = load_catalog(
    "lk",
    **{
        "type": "rest",
        "uri": "http://tf-s3-lakekeeper:8181/catalog",
        "warehouse": "tfs3",
        "s3.endpoint": os.environ["S3_ENDPOINT"],
        "s3.access-key-id": os.environ["S3_PY_AK"],
        "s3.secret-access-key": os.environ["S3_PY_SK"],
        "s3.region": os.environ["S3_REGION"],
        "py-io-impl": "pyiceberg.io.pyarrow.PyArrowFileIO",
    },
)


def load(name):
    t = cat.load_table(name)
    # The gate is about PyArrow's S3 client; fail loudly if the catalog
    # switched the table to another FileIO.
    assert type(t.io).__name__ == "PyArrowFileIO", f"{name}: FileIO {type(t.io).__name__}"
    return t


def fp(t, label):
    cols = ["id", "grp", "amount", "name"]
    tbl = load(f"g3.{t}").scan(selected_fields=tuple(cols)).to_arrow()
    i64 = lambda c: pc.cast(tbl[c], pa.int64())  # noqa: E731
    mix = pc.add(pc.add(pc.multiply(i64("id"), 7919), pc.multiply(i64("amount"), 31)), i64("grp"))
    vals = [
        tbl.num_rows,
        pc.sum(i64("id")).as_py(),
        pc.sum(i64("grp")).as_py(),
        pc.sum(i64("amount")).as_py(),
        pc.sum(pc.utf8_length(tbl["name"])).as_py(),
        pc.sum(mix).as_py(),
    ]
    print(f"FP {label} " + " ".join(str(v) for v in vals), flush=True)


def batch(lo, hi, tag):
    ids = pa.array(range(lo, hi), pa.int64())
    return pa.table({
        "id": ids,
        "grp": pa.array([i % 16 for i in range(lo, hi)], pa.int32()),
        "amount": pa.array([(i * 37) % 100003 for i in range(lo, hi)], pa.int64()),
        "name": pa.array([f"{tag}{i % 1000}" for i in range(lo, hi)], pa.string()),
    })


fp("t_trino", "t_trino.before")
fp("t_spark", "t_spark")

t = load("g3.t_trino")
t.append(batch(rows + 100001, rows + 200001, "p").cast(t.schema().as_arrow()))
print("STEP append OK", flush=True)
fp("t_trino", "t_trino.after")

schema = Schema(
    NestedField(1, "id", LongType(), required=False),
    NestedField(2, "grp", IntegerType(), required=False),
    NestedField(3, "amount", LongType(), required=False),
    NestedField(4, "name", StringType(), required=False),
)
tp = cat.create_table("g3.t_py", schema=schema)
assert type(tp.io).__name__ == "PyArrowFileIO", f"t_py: FileIO {type(tp.io).__name__}"
tp.append(batch(1, 200001, "y").cast(tp.schema().as_arrow()))
fp("t_py", "t_py")
