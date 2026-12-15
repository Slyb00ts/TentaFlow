"""G2 boto3: one scenario per (scheme, checksum mode).

Usage: boto3_g2.py <scenario-id> <https|http>. The checksum mode comes from
AWS_REQUEST_CHECKSUM_CALCULATION (unset = SDK default `when_supported`).
Over HTTP the SDK sends signed aws-chunked bodies; over HTTPS unsigned trailers.
"""
import hashlib
import os
import sys
import uuid

import boto3
import requests
from boto3.s3.transfer import TransferConfig
from botocore.config import Config

sid, scheme = sys.argv[1], sys.argv[2]
endpoint = os.environ["S3_ENDPOINT"] if scheme == "https" else os.environ["S3_ENDPOINT_PLAIN"]
if not endpoint:
    print(f"RESULT {sid} BLOCKED server has no {scheme} endpoint")
    sys.exit(0)

s3 = boto3.client(
    "s3",
    endpoint_url=endpoint,
    region_name=os.environ.get("S3_REGION", "us-east-1"),
    aws_access_key_id=os.environ["S3_MAIN_AK"],
    aws_secret_access_key=os.environ["S3_MAIN_SK"],
    # Presigned URLs default to SigV2 query auth in boto3, which the server
    # refuses on purpose (plan 7.2); s3v4 is what clients must configure.
    config=Config(signature_version="s3v4", s3={"addressing_style": "path"}, retries={"max_attempts": 1}),
)
bucket = f"g2-boto3-{uuid.uuid4().hex[:12]}"
work = f"/work/g2-boto3-{sid}"
os.makedirs(work, exist_ok=True)


def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def check(cond, what):
    if not cond:
        raise AssertionError(what)


try:
    s3.create_bucket(Bucket=bucket)
    # Multipart upload_file / download_file (s3transfer, 8 MiB parts, 10 threads).
    big = os.path.join(work, "big.bin")
    with open(big, "wb") as f:
        f.write(os.urandom(48 << 20) + b"tail")
    tc = TransferConfig(multipart_threshold=8 << 20, multipart_chunksize=8 << 20, max_concurrency=10)
    s3.upload_file(big, bucket, "dir/big.bin", Config=tc)
    head = s3.head_object(Bucket=bucket, Key="dir/big.bin")
    check(head["ContentLength"] == os.path.getsize(big), "size after multipart")
    check(head["ETag"].strip('"').endswith("-7"), f"multipart ETag {head['ETag']}")
    back = os.path.join(work, "big.back")
    s3.download_file(bucket, "dir/big.bin", back, Config=tc)
    check(sha(back) == sha(big), "sha256 of the downloaded file")

    # Small objects: put/get/head, metadata, range, copy, list, delete_objects.
    body = b"hello tentaflow-s3 " * 100
    s3.put_object(Bucket=bucket, Key="dir/a.txt", Body=body, Metadata={"k": "v"})
    o = s3.get_object(Bucket=bucket, Key="dir/a.txt")
    check(o["Body"].read() == body and o["Metadata"] == {"k": "v"}, "get small")
    r = s3.get_object(Bucket=bucket, Key="dir/a.txt", Range="bytes=6-15")
    check(r["Body"].read() == body[6:16], "range")
    s3.copy_object(Bucket=bucket, Key="dir/b.txt", CopySource={"Bucket": bucket, "Key": "dir/a.txt"})
    check(s3.get_object(Bucket=bucket, Key="dir/b.txt")["Body"].read() == body, "copy")
    keys = [c["Key"] for c in s3.list_objects_v2(Bucket=bucket, Prefix="dir/")["Contents"]]
    check(keys == ["dir/a.txt", "dir/b.txt", "dir/big.bin"], f"list {keys}")

    # Presigned GET (SigV4 query) fetched with a plain HTTP client.
    url = s3.generate_presigned_url("get_object", Params={"Bucket": bucket, "Key": "dir/a.txt"}, ExpiresIn=300)
    resp = requests.get(url, timeout=30)
    check(resp.status_code == 200 and resp.content == body, f"presigned GET {resp.status_code}")

    s3.delete_objects(Bucket=bucket, Delete={"Objects": [{"Key": k} for k in keys]})
    s3.delete_bucket(Bucket=bucket)
    mode = os.environ.get("AWS_REQUEST_CHECKSUM_CALCULATION", "when_supported")
    print(f"RESULT {sid} PASS {scheme}, checksums {mode}")
except Exception as e:  # noqa: BLE001 - every failure is the verdict
    print(f"RESULT {sid} FAIL {type(e).__name__}: {e}")
