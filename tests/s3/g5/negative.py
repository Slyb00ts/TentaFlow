"""G5 negative cases the engine supports today (plan 11.2).

Every request is built by hand (SigV4 below) so that the clock, the key and
the headers can be wrong on purpose. Cases needing later waves are listed in
tests/s3/scenarios.txt as BLOCKED with the wave. Cases that need the core's
authorization (bucket ACL, key lifecycle) run only against the TentaFlow
binary (S3_SERVER_KIND=tentaflow); scenarios.txt marks them `ONLY tentaflow`.
"""
import datetime
import hashlib
import hmac
import http.client
import os
import ssl
import sys
import time
import urllib.parse
import uuid

import boto3
import requests
from botocore.config import Config

EP = os.environ["S3_ENDPOINT"]
REGION = os.environ.get("S3_REGION", "us-east-1")
AK, SK = os.environ["S3_MAIN_AK"], os.environ["S3_MAIN_SK"]
u = urllib.parse.urlparse(EP)
CTX = ssl.create_default_context(cafile="/certs/ca.pem")


def sign(method, path, ak, sk, when=None, body=b"", extra=None):
    when = when or datetime.datetime.now(datetime.timezone.utc)
    amz = when.strftime("%Y%m%dT%H%M%SZ")
    day = amz[:8]
    payload = hashlib.sha256(body).hexdigest()
    headers = {"host": u.netloc, "x-amz-content-sha256": payload, "x-amz-date": amz}
    headers.update(extra or {})
    names = sorted(headers)
    canon = "\n".join([
        method, path, "",
        "".join(f"{n}:{headers[n]}\n" for n in names),
        ";".join(names), payload,
    ])
    scope = f"{day}/{REGION}/s3/aws4_request"
    sts = "\n".join(["AWS4-HMAC-SHA256", amz, scope, hashlib.sha256(canon.encode()).hexdigest()])
    k = ("AWS4" + sk).encode()
    for part in (day, REGION, "s3", "aws4_request"):
        k = hmac.new(k, part.encode(), hashlib.sha256).digest()
    sig = hmac.new(k, sts.encode(), hashlib.sha256).hexdigest()
    headers["authorization"] = (
        f"AWS4-HMAC-SHA256 Credential={ak}/{scope}, SignedHeaders={';'.join(names)}, Signature={sig}"
    )
    return headers


def send(method, path, headers, body=b"", dup_auth=None):
    c = http.client.HTTPSConnection(u.hostname, u.port, context=CTX, timeout=30)
    c.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
    for n, v in headers.items():
        c.putheader(n, v)
    if dup_auth:
        c.putheader("authorization", dup_auth)
    c.putheader("content-length", str(len(body)))
    c.endheaders(body)
    r = c.getresponse()
    data = r.read().decode(errors="replace")
    c.close()
    return r.status, data


def expect(sid, status, body, want_status, want_code):
    if status == want_status and f"<Code>{want_code}</Code>" in body:
        print(f"RESULT {sid} PASS {status} {want_code}")
    else:
        print(f"RESULT {sid} FAIL got {status} {body[:200]!r}, want {want_status} {want_code}")


s3 = boto3.client("s3", endpoint_url=EP, region_name=REGION, aws_access_key_id=AK,
                  aws_secret_access_key=SK,
                  config=Config(signature_version="s3v4", s3={"addressing_style": "path"}))
bucket = f"g5-{uuid.uuid4().hex[:12]}"
s3.create_bucket(Bucket=bucket)
s3.put_object(Bucket=bucket, Key="o.txt", Body=b"secret data")
path = f"/{bucket}/o.txt"

# Control: the hand-made signature is accepted. Without it the signature
# cases below would pass on a broken signer, so they are failed instead.
st, body = send("GET", path, sign("GET", path, AK, SK))
if st != 200 or body != "secret data":
    for sid in ("g5.bad-secret", "g5.unknown-key", "g5.stale-signature", "g5.double-authorization"):
        print(f"RESULT {sid} FAIL control request with a correct signature failed: {st} {body[:200]!r}")
    sys.exit(0)

expect("g5.bad-secret", *send("GET", path, sign("GET", path, AK, SK + "x")), 403, "SignatureDoesNotMatch")
expect("g5.unknown-key", *send("GET", path, sign("GET", path, "NOSUCHKEY0000000", SK)), 403, "InvalidAccessKeyId")
old = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(minutes=20)
expect("g5.stale-signature", *send("GET", path, sign("GET", path, AK, SK, when=old)), 403, "RequestTimeTooSkewed")

url = s3.generate_presigned_url("get_object", Params={"Bucket": bucket, "Key": "o.txt"}, ExpiresIn=1)
time.sleep(3)
r = requests.get(url, verify="/certs/ca.pem", timeout=30)
expect("g5.expired-presign", r.status_code, r.text, 403, "AccessDenied")

r = requests.get(f"{EP}{path}", verify="/certs/ca.pem", timeout=30)
expect("g5.anonymous-get", r.status_code, r.text, 403, "AccessDenied")
r = requests.put(f"{EP}/{bucket}/anon.txt", data=b"x", verify="/certs/ca.pem", timeout=30)
expect("g5.anonymous-put", r.status_code, r.text, 403, "AccessDenied")

h = sign("GET", path, AK, SK)
expect("g5.double-authorization", *send("GET", path, h, dup_auth=h["authorization"]), 400, "InvalidArgument")

if os.environ.get("S3_SERVER_KIND") == "tentaflow":
    # Another service key without an ACL grant on MAIN's bucket: no read, no
    # write, no listing (default deny, plan 7.3 step 4).
    alt_ak, alt_sk = os.environ["S3_ALT_AK"], os.environ["S3_ALT_SK"]
    outcomes = [
        send("GET", path, sign("GET", path, alt_ak, alt_sk)),
        send("PUT", f"/{bucket}/alt.txt", sign("PUT", f"/{bucket}/alt.txt", alt_ak, alt_sk, body=b"x"), body=b"x"),
        send("GET", f"/{bucket}", sign("GET", f"/{bucket}", alt_ak, alt_sk)),
    ]
    bad = [(st, b[:120]) for st, b in outcomes if not (st == 403 and "<Code>AccessDenied</Code>" in b)]
    if bad:
        print(f"RESULT g5.foreign-bucket FAIL {bad!r}, want 403 AccessDenied for GET, PUT and list")
    else:
        print("RESULT g5.foreign-bucket PASS 403 AccessDenied (get, put, list)")
    # A key the operator switched off: a correctly signed request is refused
    # as an unknown key (the core hides whether the id ever existed).
    dis_ak, dis_sk = os.environ["S3_DISABLED_AK"], os.environ["S3_DISABLED_SK"]
    expect("g5.disabled-key", *send("GET", "/", sign("GET", "/", dis_ak, dis_sk)), 403, "InvalidAccessKeyId")

s3.delete_object(Bucket=bucket, Key="o.txt")
s3.delete_bucket(Bucket=bucket)

# Object Lock (S3-4): a version under GOVERNANCE retention and one under legal
# hold refuse every deletion path without the bypass; the hold also with it.
lb = f"g5-lock-{uuid.uuid4().hex[:8]}"
s3.create_bucket(Bucket=lb, ObjectLockEnabledForBucket=True)
until = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=1)
g = s3.put_object(Bucket=lb, Key="g", Body=b"g", ObjectLockMode="GOVERNANCE",
                  ObjectLockRetainUntilDate=until)["VersionId"]
h = s3.put_object(Bucket=lb, Key="h", Body=b"h", ObjectLockLegalHoldStatus="ON")["VersionId"]
failures = []
for key, vid, bypass in (("g", g, False), ("h", h, False), ("h", h, True)):
    try:
        s3.delete_object(Bucket=lb, Key=key, VersionId=vid, BypassGovernanceRetention=bypass)
        failures.append(f"DELETE {key} bypass={bypass} succeeded")
    except s3.exceptions.ClientError as e:
        if e.response["Error"]["Code"] != "AccessDenied":
            failures.append(f"DELETE {key} bypass={bypass}: {e.response['Error']['Code']}")
res = s3.delete_objects(Bucket=lb, Delete={"Objects": [{"Key": "g", "VersionId": g}, {"Key": "h", "VersionId": h}]})
if res.get("Deleted") or len(res.get("Errors", [])) != 2:
    failures.append(f"DeleteObjects: {res.get('Deleted')} {res.get('Errors')}")
try:
    s3.delete_bucket(Bucket=lb)
    failures.append("DeleteBucket succeeded")
except s3.exceptions.ClientError as e:
    if e.response["Error"]["Code"] != "BucketNotEmpty":
        failures.append(f"DeleteBucket: {e.response['Error']['Code']}")
if failures:
    print(f"RESULT g5.object-lock FAIL {'; '.join(failures)[:300]}")
else:
    print("RESULT g5.object-lock PASS DELETE, DeleteObjects and DeleteBucket refused (403/409)")
s3.put_object_legal_hold(Bucket=lb, Key="h", VersionId=h, LegalHold={"Status": "OFF"})
for key, vid in (("g", g), ("h", h)):
    s3.delete_object(Bucket=lb, Key=key, VersionId=vid, BypassGovernanceRetention=True)
s3.delete_bucket(Bucket=lb)

# Quota (S3-5): bucket g5-quota has 1 MiB (provisioned on the binary, the
# devserver's --bucket-quota). A second 600 KiB object is refused, and so is
# an overwrite under versioning (the old version still counts).
qb = "g5-quota"
try:
    s3.create_bucket(Bucket=qb)
except s3.exceptions.ClientError as e:
    if e.response["Error"]["Code"] != "BucketAlreadyOwnedByYou":
        raise
s3.put_bucket_versioning(Bucket=qb, VersioningConfiguration={"Status": "Enabled"})
blob = os.urandom(600 * 1024)
failures = []
try:
    s3.put_object(Bucket=qb, Key="a", Body=blob)
except s3.exceptions.ClientError as e:
    failures.append(f"first PUT refused: {e.response['Error']['Code']}")
for key in ("b", "a"):
    try:
        s3.put_object(Bucket=qb, Key=key, Body=blob)
        failures.append(f"PUT {key} over the quota succeeded")
    except s3.exceptions.ClientError as e:
        st, code = e.response["ResponseMetadata"]["HTTPStatusCode"], e.response["Error"]["Code"]
        if (st, code) != (403, "QuotaExceeded"):
            failures.append(f"PUT {key}: {st} {code}")
if failures:
    print(f"RESULT g5.quota FAIL {'; '.join(failures)[:300]}")
else:
    print("RESULT g5.quota PASS 403 QuotaExceeded (new key and overwrite under versioning)")
for v in s3.list_object_versions(Bucket=qb).get("Versions", []):
    s3.delete_object(Bucket=qb, Key=v["Key"], VersionId=v["VersionId"])
