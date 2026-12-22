"""pyiceberg + PyArrow steps of G3 on the STS warehouse `tfs3sts` (S3-6).

The catalog gets no S3 key: every object request signs with the session
credentials Lakekeeper vended for the table (TentaFlow STS, parent key LK,
session policy scoped to the table location). Steps:

  1. read t_sts (written by Trino, merged by Spark), append rows
  2. scope: the vended credentials work inside the table location and are
     refused (403 AccessDenied) outside it - a sibling prefix that shares the
     name, the parent namespace, the static warehouse `lk/`, a bucket listing
     without the table prefix and another bucket

Prints `FP <label> ...`, `STEP append OK` and `STEP scope OK <summary>`.
"""
import os
import subprocess

# PyArrow's S3 client (AWS SDK C++ over curl) trusts the system store.
subprocess.run(["cp", "/certs/ca.pem", "/usr/local/share/ca-certificates/tfs3.crt"], check=True)
subprocess.run(["update-ca-certificates"], check=True, capture_output=True)

import boto3  # noqa: E402
import pyarrow as pa  # noqa: E402
import pyarrow.compute as pc  # noqa: E402
from botocore.config import Config  # noqa: E402
from botocore.exceptions import ClientError  # noqa: E402
from pyiceberg.catalog import load_catalog  # noqa: E402

EP = os.environ["S3_ENDPOINT"]
REGION = os.environ["S3_REGION"]
rows = int(os.environ.get("S3_G3_ROWS", "10000000"))
sts_rows = max(1, rows // 1_000_000) * 10000
cat = load_catalog(
    "lks",
    **{
        "type": "rest",
        "uri": "http://tf-s3-lakekeeper:8181/catalog",
        "warehouse": "tfs3sts",
        "header.X-Iceberg-Access-Delegation": "vended-credentials",
        "py-io-impl": "pyiceberg.io.pyarrow.PyArrowFileIO",
    },
)


def load(name):
    t = cat.load_table(name)
    assert type(t.io).__name__ == "PyArrowFileIO", f"{name}: FileIO {type(t.io).__name__}"
    p = t.io.properties
    assert p.get("s3.session-token"), f"{name}: the catalog vended no session credentials"
    return t


def fp(label):
    cols = ["id", "grp", "amount", "name"]
    tbl = load("g3s.t_sts").scan(selected_fields=tuple(cols)).to_arrow()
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


fp("t_sts.before")
t = load("g3s.t_sts")
# expect.py restates this append (10 000 rows, tag p) for run.sh's checks.
lo, hi = sts_rows + 100001, sts_rows + 110001
ids = pa.array(range(lo, hi), pa.int64())
t.append(pa.table({
    "id": ids,
    "grp": pa.array([i % 16 for i in range(lo, hi)], pa.int32()),
    "amount": pa.array([(i * 37) % 100003 for i in range(lo, hi)], pa.int64()),
    "name": pa.array([f"p{i % 1000}" for i in range(lo, hi)], pa.string()),
}).cast(t.schema().as_arrow()))
print("STEP append OK", flush=True)
fp("t_sts.after")

# ---- scope of the vended credentials ----------------------------------------
t = load("g3s.t_sts")
p = t.io.properties
cfg = Config(s3={"addressing_style": "path"}, retries={"max_attempts": 1})
vended = boto3.client("s3", endpoint_url=p.get("s3.endpoint", EP), region_name=REGION,
                      aws_access_key_id=p["s3.access-key-id"], aws_secret_access_key=p["s3.secret-access-key"],
                      aws_session_token=p["s3.session-token"], config=cfg)
static = boto3.client("s3", endpoint_url=EP, region_name=REGION, aws_access_key_id=os.environ["S3_PY_AK"],
                      aws_secret_access_key=os.environ["S3_PY_SK"], config=cfg)
bucket, _, key = t.location().removeprefix("s3://").partition("/")
key = key.rstrip("/")
meta_key = t.metadata_location.removeprefix(f"s3://{bucket}/")
parent = key.rsplit("/", 1)[0]

# Inside the table location: read its metadata and list it.
vended.get_object(Bucket=bucket, Key=meta_key)["Body"].read()
listed = vended.list_objects_v2(Bucket=bucket, Prefix=key + "/").get("KeyCount", 0)
assert listed > 0, "listing of the table location is empty"

# Objects the session must not reach, written with the static key of PY.
probe = "scope-probe/secret.txt"
static.put_object(Bucket=bucket, Key=probe, Body=b"secret")
refused = []


def must_refuse(what, call):
    try:
        call()
    except ClientError as e:
        code = e.response.get("Error", {}).get("Code")
        status = e.response.get("ResponseMetadata", {}).get("HTTPStatusCode")
        if status == 403 and code == "AccessDenied":
            refused.append(what)
            return
        raise SystemExit(f"STEP scope FAIL {what}: {status} {code}")
    raise SystemExit(f"STEP scope FAIL {what}: allowed with the vended credentials")


try:
    must_refuse("put-sibling-prefix", lambda: vended.put_object(Bucket=bucket, Key=f"{key}-escape/x", Body=b"x"))
    must_refuse("put-parent", lambda: vended.put_object(Bucket=bucket, Key=f"{parent}/forbidden-write-test", Body=b"x"))
    must_refuse("get-outside", lambda: vended.get_object(Bucket=bucket, Key=probe))
    must_refuse("delete-outside", lambda: vended.delete_object(Bucket=bucket, Key=probe))
    must_refuse("list-static-warehouse", lambda: vended.list_objects_v2(Bucket=bucket, Prefix="lk/"))
    must_refuse("list-bucket", lambda: vended.list_objects_v2(Bucket=bucket))
    must_refuse("get-other-bucket", lambda: vended.get_object(Bucket="landing", Key="any"))
    must_refuse("create-bucket", lambda: vended.create_bucket(Bucket="g3-sts-escape"))
finally:
    static.delete_object(Bucket=bucket, Key=probe)
print(f"STEP scope OK session {p['s3.access-key-id'][:2]}..., inside: get+list ({listed} keys); "
      f"refused: {', '.join(refused)}", flush=True)
