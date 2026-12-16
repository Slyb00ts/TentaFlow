"""G5 negative cases the engine supports today (plan 11.2).

Every request is built by hand (SigV4 below) so that the clock, the key and
the headers can be wrong on purpose. Cases needing later waves are listed in
tests/s3/scenarios.txt as BLOCKED with the wave. Cases that need the core's
authorization (bucket ACL, key lifecycle) run only against the TentaFlow
binary (S3_SERVER_KIND=tentaflow); scenarios.txt marks them `ONLY tentaflow`.

S3-6 adds bucket policies (explicit Deny over the owner, validation at save,
a grant to another key), the bucket's Public Access Block (the gates run with
the instance switch "Blokuj dostęp publiczny" off, so ceph/s3-tests can set
policies for everyone), SSE-S3 by default, SSE-C over TLS only, and STS
sessions (session policy, broken token, no role chaining, presigned URLs).
"""
import datetime
import hashlib
import hmac
import http.client
import json
import os
import ssl
import sys
import time
import urllib.parse
import uuid

import boto3
import requests
from botocore.config import Config
from botocore.exceptions import ClientError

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


# ---- S3-6: bucket policies, Public Access Block, SSE, STS -------------------
def err(e):
    return e.response["ResponseMetadata"]["HTTPStatusCode"], e.response["Error"]["Code"]


def refused(fn, want=(403, "AccessDenied")):
    """None when `fn` fails with `want`, otherwise what happened instead."""
    try:
        fn()
        return "succeeded"
    except ClientError as e:
        return None if err(e) == want else f"{err(e)}"


def client(ak, sk, token=None, endpoint=EP, service="s3"):
    return boto3.client(service, endpoint_url=endpoint, region_name=REGION, aws_access_key_id=ak,
                        aws_secret_access_key=sk, aws_session_token=token,
                        config=Config(signature_version="s3v4", s3={"addressing_style": "path"}))


def report(sid, failures, ok):
    if failures:
        print(f"RESULT {sid} FAIL {'; '.join(failures)[:400]}")
    else:
        print(f"RESULT {sid} PASS {ok}")


pb = f"g5-pol-{uuid.uuid4().hex[:8]}"
s3.create_bucket(Bucket=pb)
for k in ("locked/a", "public/a", "shared/a", "x/a", "y/a"):
    s3.put_object(Bucket=pb, Key=k, Body=b"data")
arn = f"arn:aws:s3:::{pb}"

# An explicit Deny binds the bucket owner too; outside it the owner keeps
# its rights, and deleting the policy restores them.
deny = {"Version": "2012-10-17", "Statement": [{
    "Effect": "Deny", "Principal": "*", "Action": ["s3:GetObject", "s3:DeleteObject"],
    "Resource": f"{arn}/locked/*"}]}
f = []
s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(deny))
for what, fn in (("GET", lambda: s3.get_object(Bucket=pb, Key="locked/a")),
                 ("DELETE", lambda: s3.delete_object(Bucket=pb, Key="locked/a"))):
    if (r := refused(fn)) is not None:
        f.append(f"owner {what} locked/a under a Deny: {r}")
if (r := refused(lambda: s3.get_object(Bucket=pb, Key="x/a"), want=None)) != "succeeded":
    f.append(f"owner GET x/a outside the Deny: {r}")
if json.loads(s3.get_bucket_policy(Bucket=pb)["Policy"]) != deny:
    f.append("GetBucketPolicy does not return the stored policy")
s3.delete_bucket_policy(Bucket=pb)
if s3.get_object(Bucket=pb, Key="locked/a")["Body"].read() != b"data":
    f.append("owner GET locked/a after DeleteBucketPolicy")
report("g5.policy-deny", f, "explicit Deny refuses the owner (GET, DELETE), policy round trip")

# A policy the evaluator would not understand is refused when saved.
bad = {"Version": "2012-10-17", "Statement": [{
    "Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": f"{arn}/*",
    "Condition": {"StringFoo": {"s3:prefix": "a"}}}]}
r = refused(lambda: s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(bad)), want=(400, "MalformedPolicy"))
report("g5.policy-malformed", [r] if r else [], "400 MalformedPolicy (unknown condition operator)")

# The bucket's own Public Access Block (the instance switch is off here).
public = {"Version": "2012-10-17", "Statement": [{
    "Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": f"{arn}/public/*"}]}
flags = lambda **on: {k: on.get(k, False) for k in  # noqa: E731
                      ("BlockPublicAcls", "IgnorePublicAcls", "BlockPublicPolicy", "RestrictPublicBuckets")}
anon = lambda key: requests.get(f"{EP}/{pb}/{key}", verify="/certs/ca.pem", timeout=30)  # noqa: E731
f = []
s3.put_public_access_block(Bucket=pb, PublicAccessBlockConfiguration=flags(BlockPublicPolicy=True))
if (r := refused(lambda: s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(public)))) is not None:
    f.append(f"public policy under BlockPublicPolicy: {r}")
s3.put_public_access_block(Bucket=pb, PublicAccessBlockConfiguration=flags())
s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(public))
if (a := anon("public/a")).status_code != 200 or a.content != b"data":
    f.append(f"anonymous GET public/a under a public policy: {a.status_code}")
if (a := anon("x/a")).status_code != 403:
    f.append(f"anonymous GET x/a outside the policy: {a.status_code}")
s3.put_public_access_block(Bucket=pb, PublicAccessBlockConfiguration=flags(RestrictPublicBuckets=True))
if (a := anon("public/a")).status_code != 403:
    f.append(f"anonymous GET public/a under RestrictPublicBuckets: {a.status_code}")
got = s3.get_public_access_block(Bucket=pb)["PublicAccessBlockConfiguration"]
if got != flags(RestrictPublicBuckets=True):
    f.append(f"GetPublicAccessBlock: {got}")
s3.delete_public_access_block(Bucket=pb)
s3.delete_bucket_policy(Bucket=pb)
report("g5.public-access-block", f,
       "BlockPublicPolicy refuses the policy, anonymous read only while allowed and not restricted")

if os.environ.get("S3_SERVER_KIND") == "tentaflow":
    # ALT has no ACL grant on MAIN's bucket; an Allow naming its key grants
    # exactly that and nothing more (plan 7.4, Grant::NeedsPolicy).
    alt = client(os.environ["S3_ALT_AK"], os.environ["S3_ALT_SK"])
    grant = {"Version": "2012-10-17", "Statement": [{
        "Effect": "Allow", "Principal": {"AWS": [os.environ["S3_ALT_ARN"]]},
        "Action": "s3:GetObject", "Resource": f"{arn}/shared/*"}]}
    f = []
    if (r := refused(lambda: alt.get_object(Bucket=pb, Key="shared/a"))) is not None:
        f.append(f"ALT GET shared/a before the grant: {r}")
    s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(grant))
    if alt.get_object(Bucket=pb, Key="shared/a")["Body"].read() != b"data":
        f.append("ALT GET shared/a through the policy")
    for what, fn in (("GET x/a", lambda: alt.get_object(Bucket=pb, Key="x/a")),
                     ("PUT shared/b", lambda: alt.put_object(Bucket=pb, Key="shared/b", Body=b"x"))):
        if (r := refused(fn)) is not None:
            f.append(f"ALT {what} outside the grant: {r}")
    s3.delete_bucket_policy(Bucket=pb)
    report("g5.policy-grant", f, "Allow for another key: shared/* readable, nothing else")

# SSE-S3 by default (plan decision P5): no header, still encrypted at rest.
f = []
r = s3.put_object(Bucket=pb, Key="sse/default", Body=b"plain")
if r.get("ServerSideEncryption") != "AES256":
    f.append(f"PUT without headers: ServerSideEncryption={r.get('ServerSideEncryption')}")
if s3.head_object(Bucket=pb, Key="sse/default").get("ServerSideEncryption") != "AES256":
    f.append("HEAD does not report AES256")
if (r := refused(lambda: s3.get_bucket_encryption(Bucket=pb),
                 want=(404, "ServerSideEncryptionConfigurationNotFoundError"))) is not None:
    f.append(f"GetBucketEncryption without a configuration: {r}")
if (r := refused(lambda: s3.put_object(Bucket=pb, Key="sse/kms", Body=b"x", ServerSideEncryption="aws:kms"),
                 want=(501, "NotImplemented"))) is not None:
    f.append(f"SSE-KMS: {r}")
report("g5.sse-s3-default", f, "AES256 without headers, SSE-KMS 501 NotImplemented")

# SSE-C: the key only over TLS, and never served without it.
ck = os.urandom(32)
sse_c = {"SSECustomerAlgorithm": "AES256", "SSECustomerKey": ck}
f = []
s3.put_object(Bucket=pb, Key="sse/c", Body=b"customer", **sse_c)
if s3.get_object(Bucket=pb, Key="sse/c", **sse_c)["Body"].read() != b"customer":
    f.append("GET with the key")
for what, kw in (("without a key", {}),
                 ("with another key", {"SSECustomerAlgorithm": "AES256", "SSECustomerKey": os.urandom(32)})):
    if (r := refused(lambda: s3.get_object(Bucket=pb, Key="sse/c", **kw), want=(400, "InvalidRequest"))) is not None:
        f.append(f"GET {what}: {r}")
plain = os.environ.get("S3_ENDPOINT_PLAIN", "")
if plain:
    p3 = client(AK, SK, endpoint=plain)
    if (r := refused(lambda: p3.put_object(Bucket=pb, Key="sse/plain", Body=b"x", **sse_c),
                     want=(400, "InvalidRequest"))) is not None:
        f.append(f"SSE-C PUT over plain HTTP: {r}")
else:
    f.append("no plain HTTP endpoint to check the TLS rule")
report("g5.sse-c", f, "key needed (400 without or with another), refused over plain HTTP")

# STS AssumeRole: session = parent's rights intersected with the session policy.
sts = client(AK, SK, service="sts")
session_policy = {"Version": "2012-10-17", "Statement": [{
    "Effect": "Allow", "Action": ["s3:GetObject", "s3:ListBucket"],
    "Resource": [arn, f"{arn}/x/*"]}]}
c = sts.assume_role(RoleArn="arn:aws:iam::000000000000:role/g5", RoleSessionName="g5-session",
                    Policy=json.dumps(session_policy), DurationSeconds=900)["Credentials"]
ss3 = client(c["AccessKeyId"], c["SecretAccessKey"], c["SessionToken"])
f = []
if not c["AccessKeyId"].startswith("TS"):
    f.append(f"session key {c['AccessKeyId'][:4]}...")
if ss3.get_object(Bucket=pb, Key="x/a")["Body"].read() != b"data":
    f.append("session GET x/a")
for what, fn in (("GET y/a", lambda: ss3.get_object(Bucket=pb, Key="y/a")),
                 ("PUT x/b", lambda: ss3.put_object(Bucket=pb, Key="x/b", Body=b"x"))):
    if (r := refused(fn)) is not None:
        f.append(f"session {what} outside its policy: {r}")
url = ss3.generate_presigned_url("get_object", Params={"Bucket": pb, "Key": "x/a"}, ExpiresIn=300)
if "X-Amz-Security-Token" not in url or (g := requests.get(url, verify="/certs/ca.pem", timeout=30)).content != b"data":
    f.append("presigned GET with session credentials")
report("g5.sts-session-policy", f, "session policy narrows the parent; presigned URL with the token")

tok = c["SessionToken"]
broken = tok[:20] + ("A" if tok[20] != "A" else "B") + tok[21:]
r = refused(lambda: client(c["AccessKeyId"], c["SecretAccessKey"], broken).get_object(Bucket=pb, Key="x/a"),
            want=(400, "InvalidToken"))
r2 = refused(lambda: client(c["AccessKeyId"], c["SecretAccessKey"]).get_object(Bucket=pb, Key="x/a"),
             want=(400, "InvalidToken"))
report("g5.sts-bad-token", [x for x in (r and f"changed token: {r}", r2 and f"no token: {r2}") if x],
       "400 InvalidToken (changed token, missing token)")

try:
    client(c["AccessKeyId"], c["SecretAccessKey"], c["SessionToken"], service="sts").assume_role(
        RoleArn="arn:aws:iam::000000000000:role/g5", RoleSessionName="chain")
    report("g5.sts-no-chaining", ["a session assumed a role"], "")
except ClientError as e:
    report("g5.sts-no-chaining", [] if err(e) == (403, "AccessDenied") else [f"{err(e)}"],
           "403 AccessDenied for session credentials")

for v in s3.list_object_versions(Bucket=pb).get("Versions", []):
    s3.delete_object(Bucket=pb, Key=v["Key"], VersionId=v["VersionId"])
s3.delete_bucket(Bucket=pb)

