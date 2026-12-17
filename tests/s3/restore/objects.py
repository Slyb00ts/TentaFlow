"""Restore stage, S3 side (plan section 18.3; run by scripts/s3-gates.sh).

`seed` (against the first node, keys of tests/s3/tentaflow_provision.py):
  buckets with Object Lock, an archive bucket (plan decision P4) holding a
  COMPLIANCE version, a version under legal hold, one under GOVERNANCE, an
  overwritten key (two versions), a multipart object, an SSE-C object and an
  upload still in progress at the copy; every other object is SSE-S3 (the
  instance default). Exports the key bundle
  through the node API and writes the bundle, its passphrase and a manifest
  of every version (with its SHA-256) under /work/restore.

`verify` (against the restored node, with the key the restore made the
  owner of the re-registered buckets, S3_RESTORE_AK/SK): every version reads
  back with the same bytes, legal hold and retention are what they were, the
  locked versions still refuse deletion, and the upload started before the
  copy completes on the restored node.

Prints RESULT lines for tests/s3/scenarios.txt.
"""
import datetime
import hashlib
import json
import os
import sys
import uuid

import boto3
from botocore.config import Config
from botocore.exceptions import ClientError

EP = os.environ["S3_ENDPOINT"]
REGION = os.environ.get("S3_REGION", "us-east-1")
OUT = "/work/restore"
SSE_C_KEY = hashlib.sha256(b"tf-s3 restore gate customer key").digest()


def client(ak, sk):
    return boto3.client("s3", endpoint_url=EP, region_name=REGION, aws_access_key_id=ak,
                        aws_secret_access_key=sk,
                        config=Config(signature_version="s3v4", s3={"addressing_style": "path"}))


def node_api():
    sys.path.insert(0, "/gates")
    from tentaflow_provision import Ws, login  # noqa: PLC0415
    host, port = os.environ["S3_TF_API"].rsplit(":", 1)
    jwt, _ = login(host, int(port), "admin", os.environ["S3_TF_ADMIN_PASSWORD"])
    return Ws(host, int(port), jwt)


def sse_c():
    return {"SSECustomerAlgorithm": "AES256", "SSECustomerKey": SSE_C_KEY}


def seed():
    s3 = client(os.environ["S3_MAIN_AK"], os.environ["S3_MAIN_SK"])
    inst = os.environ["S3_TF_INSTANCE"]
    api = node_api()
    suffix = uuid.uuid4().hex[:8]
    lock, archive = f"restore-lock-{suffix}", f"restore-archive-{suffix}"
    s3.create_bucket(Bucket=lock, ObjectLockEnabledForBucket=True)
    s3.create_bucket(Bucket=archive, ObjectLockEnabledForBucket=True)
    api.s3("BucketSetArchiveRequest", {"instance_id": inst, "bucket": archive, "archive": True})
    until = (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=3)).replace(microsecond=0)
    versions = []

    def put(bucket, key, body, **kw):
        extra = dict(kw)
        c = extra.pop("sse_c", False)
        if c:
            extra.update(sse_c())
        vid = s3.put_object(Bucket=bucket, Key=key, Body=body, **extra)["VersionId"]
        versions.append({"bucket": bucket, "key": key, "version_id": vid,
                         "sha256": hashlib.sha256(body).hexdigest(), "sse_c": c,
                         "legal_hold": extra.get("ObjectLockLegalHoldStatus", "OFF"),
                         "mode": extra.get("ObjectLockMode"),
                         "until": until.isoformat() if "ObjectLockMode" in extra else None})

    put(lock, "held", os.urandom(4096), ObjectLockLegalHoldStatus="ON")
    put(lock, "governed", os.urandom(1000), ObjectLockMode="GOVERNANCE", ObjectLockRetainUntilDate=until)
    put(lock, "twice", b"first version")
    put(lock, "twice", b"second version")
    put(lock, "customer", os.urandom(2048), sse_c=True)
    put(archive, "kept", os.urandom(3000), ObjectLockMode="COMPLIANCE", ObjectLockRetainUntilDate=until)

    # Multipart: two parts, 5 MiB and a tail.
    body = os.urandom(5 * 1024 * 1024 + 4321)
    up = s3.create_multipart_upload(Bucket=lock, Key="multipart")["UploadId"]
    parts = []
    for n, chunk in enumerate((body[:5 * 1024 * 1024], body[5 * 1024 * 1024:]), start=1):
        etag = s3.upload_part(Bucket=lock, Key="multipart", UploadId=up, PartNumber=n, Body=chunk)["ETag"]
        parts.append({"PartNumber": n, "ETag": etag})
    vid = s3.complete_multipart_upload(Bucket=lock, Key="multipart", UploadId=up,
                                       MultipartUpload={"Parts": parts})["VersionId"]
    versions.append({"bucket": lock, "key": "multipart", "version_id": vid,
                     "sha256": hashlib.sha256(body).hexdigest(), "sse_c": False,
                     "legal_hold": "OFF", "mode": None, "until": None})

    # An upload in progress when the volume is copied: its parts and its data
    # key (wrapped by the source KEK) must survive the restore and the
    # sweeper, and it completes on the restored node.
    pending = os.urandom(5 * 1024 * 1024 + 1234)
    pup = s3.create_multipart_upload(Bucket=lock, Key="pending")["UploadId"]
    pparts = []
    for n, chunk in enumerate((pending[:5 * 1024 * 1024], pending[5 * 1024 * 1024:]), start=1):
        etag = s3.upload_part(Bucket=lock, Key="pending", UploadId=pup, PartNumber=n, Body=chunk)["ETag"]
        pparts.append({"PartNumber": n, "ETag": etag})

    passphrase = "restore gate " + uuid.uuid4().hex
    b = api.s3("KeyBundleExportRequest", {"instance_id": inst, "passphrase": passphrase})
    # The bucket ids, so the gate names exact paths on the copy (review
    # S3-6-3 D8) and marks an interrupted delete of one bucket (B4).
    bucket_ids = {x["name"]: x["bucket_id"]
                  for x in api.s3("BucketListRequest", {"instance_id": inst})["buckets"]}
    api.close()
    os.makedirs(OUT, exist_ok=True)
    with open(f"{OUT}/bundle.txt", "w") as f:
        f.write(b["bundle"])
    with open(f"{OUT}/passphrase.txt", "w") as f:
        f.write(passphrase)
    with open(f"{OUT}/manifest.json", "w") as f:
        json.dump({"source_instance": inst, "buckets": [lock, archive], "kek_ids": b["key_ids"],
                   "bucket_ids": {lock: bucket_ids.get(lock), archive: bucket_ids.get(archive)},
                   "versions": versions, "completed_uploads": [up],
                   "pending_upload": {"bucket": lock, "key": "pending", "upload_id": pup, "parts": pparts,
                                      "sha256": hashlib.sha256(pending).hexdigest()}}, f, indent=1)
    bad = [k for k in b["key_ids"] if not k.startswith("kek:")]
    if bad:
        print(f"RESULT restore.seed FAIL the bundle names keys other than KEKs: {bad}")
    elif not bucket_ids.get(lock) or not bucket_ids.get(archive):
        print(f"RESULT restore.seed FAIL the bucket list names no id for {lock} or {archive}: {bucket_ids}")
    else:
        print(f"RESULT restore.seed PASS {len(versions)} versions in 2 buckets, an upload in progress, "
              f"bundle of {len(b['key_ids'])} KEK(s)")


def verify():
    s3 = client(os.environ["S3_RESTORE_AK"], os.environ["S3_RESTORE_SK"])
    m = json.load(open(f"{OUT}/manifest.json"))
    names = {b["Name"] for b in s3.list_buckets()["Buckets"]}
    read_fail, lock_fail = [], []
    if not set(m["buckets"]) <= names:
        read_fail.append(f"buckets {m['buckets']} not all listed: {sorted(names)}")
    for v in m["versions"]:
        extra = sse_c() if v["sse_c"] else {}
        where = f"{v['bucket']}/{v['key']}@{v['version_id']}"
        try:
            body = s3.get_object(Bucket=v["bucket"], Key=v["key"], VersionId=v["version_id"],
                                 **extra)["Body"].read()
            if hashlib.sha256(body).hexdigest() != v["sha256"]:
                read_fail.append(f"{where}: other bytes")
        except ClientError as e:
            read_fail.append(f"{where}: {e.response['Error']['Code']}")
            continue
        if v["legal_hold"] == "ON":
            st = s3.get_object_legal_hold(Bucket=v["bucket"], Key=v["key"],
                                          VersionId=v["version_id"])["LegalHold"]["Status"]
            if st != "ON":
                lock_fail.append(f"{where}: legal hold {st}")
        if v["mode"]:
            r = s3.get_object_retention(Bucket=v["bucket"], Key=v["key"],
                                        VersionId=v["version_id"])["Retention"]
            want = datetime.datetime.fromisoformat(v["until"])
            if r["Mode"] != v["mode"] or r["RetainUntilDate"] != want:
                lock_fail.append(f"{where}: retention {r['Mode']} {r['RetainUntilDate']}")
        if v["legal_hold"] == "ON" or v["mode"]:
            try:
                s3.delete_object(Bucket=v["bucket"], Key=v["key"], VersionId=v["version_id"],
                                 BypassGovernanceRetention=v["mode"] != "GOVERNANCE")
                lock_fail.append(f"{where}: deleted")
            except ClientError as e:
                if e.response["Error"]["Code"] != "AccessDenied":
                    lock_fail.append(f"{where}: delete {e.response['Error']['Code']}")
    for b in m["buckets"]:
        held = {(v["key"], v["version_id"]) for v in m["versions"] if v["bucket"] == b}
        listed = {(x["Key"], x["VersionId"]) for x in s3.list_object_versions(Bucket=b).get("Versions", [])}
        if listed != held:
            read_fail.append(f"{b}: versions {sorted(listed)} != {sorted(held)}")
    if read_fail:
        print(f"RESULT restore.read FAIL {'; '.join(read_fail)[:400]}")
    else:
        print(f"RESULT restore.read PASS {len(m['versions'])} versions read back with the same bytes "
              "(SSE-S3 under the imported KEK, SSE-C, multipart, older versions)")
    if lock_fail:
        print(f"RESULT restore.locks FAIL {'; '.join(lock_fail)[:400]}")
    else:
        print("RESULT restore.locks PASS legal hold ON, GOVERNANCE and COMPLIANCE retention as "
              "before, the locked versions refuse deletion")

    # After the version listing above: completing the upload adds a version.
    u = m["pending_upload"]
    try:
        uploads = [x["UploadId"] for x in s3.list_multipart_uploads(Bucket=u["bucket"]).get("Uploads", [])]
        parts = [{"PartNumber": p["PartNumber"], "ETag": p["ETag"]} for p in
                 s3.list_parts(Bucket=u["bucket"], Key=u["key"], UploadId=u["upload_id"]).get("Parts", [])]
        if u["upload_id"] not in uploads or parts != u["parts"]:
            up_fail = f"upload listed: {u['upload_id'] in uploads}, parts {parts} != {u['parts']}"
        else:
            vid = s3.complete_multipart_upload(Bucket=u["bucket"], Key=u["key"], UploadId=u["upload_id"],
                                               MultipartUpload={"Parts": u["parts"]})["VersionId"]
            body = s3.get_object(Bucket=u["bucket"], Key=u["key"], VersionId=vid)["Body"].read()
            up_fail = "" if hashlib.sha256(body).hexdigest() == u["sha256"] else "completed with other bytes"
    except ClientError as e:
        up_fail = f"{e.response['Error']['Code']}: {e.response['Error'].get('Message', '')}"
    if up_fail:
        print(f"RESULT restore.upload FAIL {up_fail[:400]}")
    else:
        print("RESULT restore.upload PASS the upload started before the copy listed its 2 parts, "
              "completed and read back with the same bytes")


if __name__ == "__main__":
    {"seed": seed, "verify": verify}[sys.argv[1]]()
