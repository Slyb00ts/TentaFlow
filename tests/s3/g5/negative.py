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

The S3-6 audit fixes add strict policy validation (W1), no lock bypass
through a policy (W2), STS only over TLS (W3), session revocation (W5),
ListParts of an SSE-C upload (W6), key bundles (P9) and the volume
encryption answer (P10). With S3_PAB=on the run uses the installation
default (the instance switch on) and checks it instead of the bucket flags.
Cases that change instance settings while they run use the scratch node's
API (S3_TF_API, through tests/s3/tentaflow_provision.py).
"""
import base64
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
TENTAFLOW = os.environ.get("S3_SERVER_KIND") == "tentaflow"
PAB_ON = os.environ.get("S3_PAB", "off") == "on"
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
# A person's key (the scratch node's admin, `s3.admin` of the bucket's
# organization): owner decision P18 lets only people remove a legal hold,
# never a service key such as MAIN. On the devserver the same as MAIN.
PERSON_AK = os.environ.get("S3_PERSON_AK") or AK
PERSON_SK = os.environ.get("S3_PERSON_SK") or SK
person = boto3.client("s3", endpoint_url=EP, region_name=REGION, aws_access_key_id=PERSON_AK,
                      aws_secret_access_key=PERSON_SK,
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
person.put_object_legal_hold(Bucket=lb, Key="h", VersionId=h, LegalHold={"Status": "OFF"})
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
if not PAB_ON:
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

if TENTAFLOW:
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

# ---- S3-6 audit fixes -------------------------------------------------------
def scenario(sid, ok, fn):
    """Runs one case; an exception is its failure, not the end of the run."""
    try:
        report(sid, fn(), ok)
    except Exception as e:  # noqa: BLE001
        print(f"RESULT {sid} FAIL {type(e).__name__}: {str(e)[:300]}")


def node_api():
    """The scratch node's API as its administrator (S3_SERVER=tentaflow)."""
    sys.path.insert(0, "/gates")
    from tentaflow_provision import Ws, login  # noqa: PLC0415
    host, port = os.environ["S3_TF_API"].rsplit(":", 1)
    jwt, _ = login(host, int(port), "admin", os.environ["S3_TF_ADMIN_PASSWORD"])
    return Ws(host, int(port), jwt)


INST = os.environ.get("S3_TF_INSTANCE", "")
ROLE = "arn:aws:iam::000000000000:role/g5"
FAKE_ARN = os.environ["S3_MAIN_ARN"].replace(AK, "TFNOSUCHKEY0000000")


def set_security(api, **changes):
    cur = api.s3("SecurityGetRequest", {"instance_id": INST})["settings"]
    want = {k: cur[k] for k in ("block_public_access", "sts_enabled", "sts_max_session_secs")}
    want.update(changes)
    return api.s3("SecuritySetRequest", {"instance_id": INST, "settings": want})["settings"]


def api_error(fn):
    """The text of the error `fn` gets from the node API, None on success."""
    try:
        fn()
        return None
    except RuntimeError as e:
        return str(e)


def policy_strict():
    # W1: what the evaluator would not apply as written is refused at save.
    stmt = lambda **kw: json.dumps({"Version": "2012-10-17", "Statement": [{  # noqa: E731
        "Effect": "Allow", "Principal": {"AWS": [os.environ["S3_MAIN_ARN"]]},
        "Action": "s3:GetObject", "Resource": f"{arn}/x/*", **kw}]})
    dup = ('{"Version": "2012-10-17", "Statement": [{"Effect": "Deny", "Effect": "Allow", '
           f'"Principal": {{"AWS": ["{os.environ["S3_MAIN_ARN"]}"]}}, "Action": "s3:GetObject", '
           f'"Resource": "{arn}/x/*"}}]}}')
    f = []
    for what, text in (
            ("a key given twice", dup),
            ("an unknown action", stmt(Action="s3:GetObjekt")),
            ("a resource of another bucket", stmt(Resource="arn:aws:s3:::some-other-bucket/*")),
            ("a malformed principal", stmt(Principal={"AWS": ["arn:aws:iam::"]})),
            ("a Deny naming no known caller",
             stmt(Effect="Deny", Principal={"AWS": [FAKE_ARN]})),
    ):
        if (r := refused(lambda: s3.put_bucket_policy(Bucket=pb, Policy=text),
                         want=(400, "MalformedPolicy"))) is not None:
            f.append(f"{what}: {r}")
    # A Deny naming a known key is stored.
    s3.put_bucket_policy(Bucket=pb, Policy=stmt(Effect="Deny", Resource=f"{arn}/locked/*"))
    s3.delete_bucket_policy(Bucket=pb)
    return f


scenario("g5.policy-strict",
         "400 MalformedPolicy: duplicate key, unknown action, other bucket, bad principal, unknown Deny",
         policy_strict)


def policy_no_lock_bypass():
    # W2: a policy grant never reaches object lock operations; only the
    # core's permissions do (P4: ensure_removable is the single check).
    lb2 = f"g5-lockpol-{uuid.uuid4().hex[:8]}"
    s3.create_bucket(Bucket=lb2, ObjectLockEnabledForBucket=True)
    soon = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=1)
    vid = s3.put_object(Bucket=lb2, Key="g", Body=b"g", ObjectLockMode="GOVERNANCE",
                        ObjectLockRetainUntilDate=soon)["VersionId"]
    larn = f"arn:aws:s3:::{lb2}"
    s3.put_bucket_policy(Bucket=lb2, Policy=json.dumps({"Version": "2012-10-17", "Statement": [{
        "Effect": "Allow", "Principal": {"AWS": [os.environ["S3_ALT_ARN"]]}, "Action": "s3:*",
        "Resource": [larn, f"{larn}/*"]}]}))
    alt = client(os.environ["S3_ALT_AK"], os.environ["S3_ALT_SK"])
    f = []
    try:
        if alt.get_object(Bucket=lb2, Key="g")["Body"].read() != b"g":
            f.append("ALT GET through the policy")
        earlier = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=5)
        for what, fn in (
                ("DELETE with BypassGovernanceRetention",
                 lambda: alt.delete_object(Bucket=lb2, Key="g", VersionId=vid, BypassGovernanceRetention=True)),
                ("PutObjectRetention with the bypass",
                 lambda: alt.put_object_retention(
                     Bucket=lb2, Key="g", VersionId=vid, BypassGovernanceRetention=True,
                     Retention={"Mode": "GOVERNANCE", "RetainUntilDate": earlier})),
                ("PutObjectLegalHold",
                 lambda: alt.put_object_legal_hold(Bucket=lb2, Key="g", VersionId=vid,
                                                   LegalHold={"Status": "ON"})),
                ("PutObjectLockConfiguration",
                 lambda: alt.put_object_lock_configuration(
                     Bucket=lb2, ObjectLockConfiguration={"ObjectLockEnabled": "Enabled"})),
        ):
            if (r := refused(fn)) is not None:
                f.append(f"ALT {what}: {r}")
        if s3.head_object(Bucket=lb2, Key="g", VersionId=vid).get("ObjectLockMode") != "GOVERNANCE":
            f.append("the version lost its retention")
    finally:
        s3.delete_bucket_policy(Bucket=lb2)
        s3.delete_object(Bucket=lb2, Key="g", VersionId=vid, BypassGovernanceRetention=True)
        s3.delete_bucket(Bucket=lb2)
    return f


if TENTAFLOW:
    scenario("g5.policy-no-lock-bypass",
             "s3:* for another key reads, but 403 for bypass, retention, legal hold, lock configuration",
             policy_no_lock_bypass)


def sse_c_encoded(key):
    """ListParts takes the customer key encoded: botocore encodes it only for
    the operations that read or write data."""
    return {"SSECustomerAlgorithm": "AES256", "SSECustomerKey": base64.b64encode(key).decode(),
            "SSECustomerKeyMD5": base64.b64encode(hashlib.md5(key).digest()).decode()}


def sse_c_list_parts():
    # W6: the part checksums of an SSE-C upload are shown only with its key.
    f = []
    uid = s3.create_multipart_upload(Bucket=pb, Key="sse/mpu", ChecksumAlgorithm="SHA256",
                                     **sse_c)["UploadId"]
    try:
        part = s3.upload_part(Bucket=pb, Key="sse/mpu", UploadId=uid, PartNumber=1,
                              Body=b"p" * 1024, ChecksumAlgorithm="SHA256", **sse_c)
        parts = lambda **kw: s3.list_parts(Bucket=pb, Key="sse/mpu", UploadId=uid, **kw)["Parts"]  # noqa: E731
        listed = parts()
        if len(listed) != 1 or listed[0].get("ChecksumSHA256"):
            f.append(f"without the key: {listed}")
        listed = parts(**sse_c_encoded(ck))
        if len(listed) != 1 or listed[0].get("ChecksumSHA256") != part.get("ChecksumSHA256"):
            f.append(f"with the key: {listed}, uploaded {part.get('ChecksumSHA256')}")
        if (r := refused(lambda: parts(**sse_c_encoded(os.urandom(32))),
                         want=(400, "InvalidRequest"))) is not None:
            f.append(f"with another key: {r}")
    finally:
        s3.abort_multipart_upload(Bucket=pb, Key="sse/mpu", UploadId=uid)
    return f


scenario("g5.sse-c-list-parts", "checksums only with the key, 400 with another key", sse_c_list_parts)


def sts_plain_http():
    # W3: the AssumeRole answer carries a secret, so plain HTTP is refused.
    if not plain:
        return ["no plain HTTP endpoint to check the TLS rule"]
    r = refused(lambda: client(AK, SK, endpoint=plain, service="sts").assume_role(
        RoleArn=ROLE, RoleSessionName="plain"))
    return [f"AssumeRole over plain HTTP: {r}"] if r else []


scenario("g5.sts-plain-http", "403 AccessDenied for AssumeRole over plain HTTP", sts_plain_http)


def session(name):
    c = sts.assume_role(RoleArn=ROLE, RoleSessionName=name, DurationSeconds=900)["Credentials"]
    return client(c["AccessKeyId"], c["SecretAccessKey"], c["SessionToken"])


def reads(cl):
    """None when the session reads x/a, otherwise (status, code)."""
    try:
        cl.get_object(Bucket=pb, Key="x/a")["Body"].read()
        return None
    except ClientError as e:
        return err(e)


def policy_rechecks():
    # The service checks the policy again where one request touches a second
    # object: the source of a copy, each key of a batch delete; a session
    # policy without s3:BypassGovernanceRetention keeps the bypass closed.
    f = []
    deny = {"Version": "2012-10-17", "Statement": [{
        "Effect": "Deny", "Principal": "*", "Action": ["s3:GetObject", "s3:DeleteObject"],
        "Resource": f"{arn}/locked/*"}]}
    s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(deny))
    try:
        src = {"Bucket": pb, "Key": "locked/a"}
        if (r := refused(lambda: s3.copy_object(Bucket=pb, Key="x/copy", CopySource=src))) is not None:
            f.append(f"CopyObject from a denied source: {r}")
        uid = s3.create_multipart_upload(Bucket=pb, Key="x/mpu")["UploadId"]
        try:
            if (r := refused(lambda: s3.upload_part_copy(Bucket=pb, Key="x/mpu", UploadId=uid, PartNumber=1,
                                                         CopySource=src))) is not None:
                f.append(f"UploadPartCopy from a denied source: {r}")
        finally:
            s3.abort_multipart_upload(Bucket=pb, Key="x/mpu", UploadId=uid)
        s3.put_object(Bucket=pb, Key="x/gone", Body=b"x")
        res = s3.delete_objects(Bucket=pb, Delete={"Objects": [{"Key": "locked/a"}, {"Key": "x/gone"}]})
        deleted = [d["Key"] for d in res.get("Deleted", [])]
        errors = [(e["Key"], e["Code"]) for e in res.get("Errors", [])]
        if deleted != ["x/gone"] or errors != [("locked/a", "AccessDenied")]:
            f.append(f"DeleteObjects: deleted {deleted}, errors {errors}")
    finally:
        s3.delete_bucket_policy(Bucket=pb)
    if s3.get_object(Bucket=pb, Key="locked/a")["Body"].read() != b"data":
        f.append("locked/a changed")

    lb3 = f"g5-lockses-{uuid.uuid4().hex[:8]}"
    s3.create_bucket(Bucket=lb3, ObjectLockEnabledForBucket=True)
    soon = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=1)
    vid = s3.put_object(Bucket=lb3, Key="g", Body=b"g", ObjectLockMode="GOVERNANCE",
                        ObjectLockRetainUntilDate=soon)["VersionId"]
    try:
        c = sts.assume_role(RoleArn=ROLE, RoleSessionName="no-bypass", DurationSeconds=900,
                            Policy=json.dumps({"Version": "2012-10-17", "Statement": [{
                                "Effect": "Allow",
                                "Action": ["s3:GetObject", "s3:DeleteObject", "s3:DeleteObjectVersion"],
                                "Resource": f"arn:aws:s3:::{lb3}/*"}]}))["Credentials"]
        ses = client(c["AccessKeyId"], c["SecretAccessKey"], c["SessionToken"])
        if (r := refused(lambda: ses.delete_object(Bucket=lb3, Key="g", VersionId=vid,
                                                   BypassGovernanceRetention=True))) is not None:
            f.append(f"session without s3:BypassGovernanceRetention deleted with the bypass: {r}")
        # A policy that speaks of some files lets a batch delete those, and
        # only those; the bypass is asked about for each.
        c = sts.assume_role(RoleArn=ROLE, RoleSessionName="one-folder", DurationSeconds=900,
                            Policy=json.dumps({"Version": "2012-10-17", "Statement": [{
                                "Effect": "Allow",
                                "Action": ["s3:DeleteObject", "s3:DeleteObjectVersion"],
                                "Resource": [f"arn:aws:s3:::{lb3}/in/*", f"arn:aws:s3:::{lb3}/g"]}]}))["Credentials"]
        ses = client(c["AccessKeyId"], c["SecretAccessKey"], c["SessionToken"])
        some = [{"Key": k, "VersionId": s3.put_object(Bucket=lb3, Key=k, Body=b"x")["VersionId"]}
                for k in ("in/a", "out/a")]
        res = ses.delete_objects(Bucket=lb3, BypassGovernanceRetention=True,
                                 Delete={"Objects": some + [{"Key": "g", "VersionId": vid}]})
        deleted = [d["Key"] for d in res.get("Deleted", [])]
        errors = sorted((e["Key"], e["Code"]) for e in res.get("Errors", []))
        if deleted != ["in/a"] or errors != [("g", "AccessDenied"), ("out/a", "AccessDenied")]:
            f.append(f"a batch of a session with one folder: deleted {deleted}, errors {errors}")
        s3.delete_object(Bucket=lb3, Key="out/a", VersionId=some[1]["VersionId"])
    finally:
        s3.delete_object(Bucket=lb3, Key="g", VersionId=vid, BypassGovernanceRetention=True)
        s3.delete_bucket(Bucket=lb3)
    return f


scenario("g5.policy-rechecks",
         "403 for a denied copy source (Copy, UploadPartCopy) and one denied key of DeleteObjects; "
         "no bypass from a session policy without it; a batch within a session's one folder", policy_rechecks)


def sse_c_plain_reads():
    # SSE-C keys never travel over plain HTTP, for reads and copies either;
    # a part of an SSE-C upload needs the key.
    if not plain:
        return ["no plain HTTP endpoint to check the TLS rule"]
    p3 = client(AK, SK, endpoint=plain)
    f = []
    for what, fn in (
            ("GET", lambda: p3.get_object(Bucket=pb, Key="sse/c", **sse_c)),
            ("HEAD", lambda: p3.head_object(Bucket=pb, Key="sse/c", **sse_c)),
            ("CopyObject from an SSE-C source", lambda: p3.copy_object(
                Bucket=pb, Key="sse/copy", CopySource={"Bucket": pb, "Key": "sse/c"},
                CopySourceSSECustomerAlgorithm="AES256", CopySourceSSECustomerKey=ck)),
    ):
        try:
            fn()
            f.append(f"{what} with a customer key over plain HTTP succeeded")
        except ClientError as e:
            if e.response["ResponseMetadata"]["HTTPStatusCode"] != 400:
                f.append(f"{what}: {err(e)}")
    uid = s3.create_multipart_upload(Bucket=pb, Key="x/plain-mpu")["UploadId"]
    try:
        p3.upload_part_copy(Bucket=pb, Key="x/plain-mpu", UploadId=uid, PartNumber=1,
                            CopySource={"Bucket": pb, "Key": "sse/c"},
                            CopySourceSSECustomerAlgorithm="AES256", CopySourceSSECustomerKey=ck)
        f.append("UploadPartCopy from an SSE-C source over plain HTTP succeeded")
    except ClientError as e:
        if e.response["ResponseMetadata"]["HTTPStatusCode"] != 400:
            f.append(f"UploadPartCopy from an SSE-C source over plain HTTP: {err(e)}")
    finally:
        s3.abort_multipart_upload(Bucket=pb, Key="x/plain-mpu", UploadId=uid)
    uid = s3.create_multipart_upload(Bucket=pb, Key="sse/mpu2", **sse_c)["UploadId"]
    try:
        if (r := refused(lambda: s3.upload_part(Bucket=pb, Key="sse/mpu2", UploadId=uid, PartNumber=1,
                                                Body=b"x"), want=(400, "InvalidRequest"))) is not None:
            f.append(f"UploadPart of an SSE-C upload without the key: {r}")
    finally:
        s3.abort_multipart_upload(Bucket=pb, Key="sse/mpu2", UploadId=uid)
    return f


scenario("g5.sse-c-plain-reads",
         "400 for GET, HEAD, CopyObject and UploadPartCopy with a customer key over HTTP, "
         "and for a part without the key",
         sse_c_plain_reads)


def sts_token_rules():
    # A token belongs to its session: not to a long-term key, not to another
    # session.
    f = []
    a = sts.assume_role(RoleArn=ROLE, RoleSessionName="token-a", DurationSeconds=900)["Credentials"]
    b = sts.assume_role(RoleArn=ROLE, RoleSessionName="token-b", DurationSeconds=900)["Credentials"]
    for what, cl in (
            ("a long-term key with a session token", client(AK, SK, a["SessionToken"])),
            ("the token of another session",
             client(a["AccessKeyId"], a["SecretAccessKey"], b["SessionToken"])),
    ):
        if (r := reads(cl)) != (400, "InvalidToken"):
            f.append(f"{what}: {r}")
    return f


scenario("g5.sts-token-rules", "400 InvalidToken for a long-term key with a token and a swapped token",
         sts_token_rules)


def sts_revoked(api):
    # W5: switching STS off and on, and revoking, ends older sessions for good.
    revoked = (400, "InvalidToken")
    f = []
    old = session("before-off")
    if (r := reads(old)) is not None:
        f.append(f"session before the switch: {r}")
    set_security(api, sts_enabled=False)
    try:
        if (r := reads(old)) != (403, "InvalidAccessKeyId"):
            f.append(f"session with STS off: {r}")
    finally:
        set_security(api, sts_enabled=True)
    if (r := reads(old)) != revoked:
        f.append(f"session from before STS off, after STS on again: {r}")
    # Sessions issued in the millisecond of a cutoff count as before it.
    time.sleep(0.05)
    new = session("after-on")
    if (r := reads(new)) is not None:
        f.append(f"session after STS on: {r}")
    api.s3("StsRevokeRequest", {"instance_id": INST, "parent_access_key_id": AK})
    if (r := reads(new)) != revoked:
        f.append(f"session of a key whose sessions were revoked: {r}")
    time.sleep(0.05)
    newer = session("after-revoke")
    if (r := reads(newer)) is not None:
        f.append(f"session made after the revocation: {r}")
    api.s3("StsRevokeRequest", {"instance_id": INST, "parent_access_key_id": None})
    if (r := reads(newer)) != revoked:
        f.append(f"session after revoking all: {r}")
    time.sleep(0.05)
    if (r := reads(session("final"))) is not None:
        f.append(f"session made after revoking all: {r}")

    # Disabling the parent key ends its sessions; enabling it again does not
    # bring them back.
    alt_ak, alt_sk = os.environ["S3_ALT_AK"], os.environ["S3_ALT_SK"]
    c = client(alt_ak, alt_sk, service="sts").assume_role(
        RoleArn=ROLE, RoleSessionName="alt", DurationSeconds=900)["Credentials"]
    alt_ses = client(c["AccessKeyId"], c["SecretAccessKey"], c["SessionToken"])

    def lists():
        try:
            alt_ses.list_buckets()
            return None
        except ClientError as e:
            return err(e)

    if (r := lists()) is not None:
        f.append(f"session of ALT: {r}")
    status = lambda on: api.s3("KeySetStatusRequest", {  # noqa: E731
        "instance_id": INST, "access_key_id": alt_ak, "active": on})
    status(False)
    try:
        if (r := lists()) is None:
            f.append("session of a disabled key still works")
    finally:
        status(True)
    if (r := lists()) != revoked:
        f.append(f"session of ALT after its key was enabled again: {r}")
    return f


def key_bundle(api):
    # P9, P15: every KEK sealed with a passphrase, no STS key; the import of
    # the same bundle finds every KEK already present and makes a new STS
    # key, so sessions issued before end; a wrong passphrase, a short one and
    # a damaged bundle are refused.
    f = []
    keys = api.s3("SecurityGetRequest", {"instance_id": INST})["keys"]
    ids = sorted(f"{k['kind']}:{k['key_id']}" for k in keys if k["kind"] == "kek")
    sts_before = [k["key_id"] for k in keys if k["kind"] == "sts" and k["current"]]
    before = session("before-import")
    pp = "g5 bundle " + uuid.uuid4().hex
    if (e := api_error(lambda: api.s3("KeyBundleExportRequest",
                                      {"instance_id": INST, "passphrase": "short"}))) is None:
        f.append("a short passphrase was accepted")
    b = api.s3("KeyBundleExportRequest", {"instance_id": INST, "passphrase": pp})
    text = b["bundle"]
    if not text.startswith("-----BEGIN TENTAFLOW S3 KEY BUNDLE-----") or sorted(b["key_ids"]) != ids:
        f.append(f"export: {text[:60]!r} {b['key_ids']} (instance keys {ids})")
    if pp in text:
        f.append("the passphrase is in the bundle")
    if (e := api_error(lambda: api.s3("KeyBundleImportRequest", {
            "instance_id": INST, "bundle": text, "passphrase": pp + "x"}))) is None \
            or "wrong passphrase" not in e:
        f.append(f"import with a wrong passphrase: {e}")
    lines = text.splitlines()
    mid = len(lines) // 2
    lines[mid] = ("B" if lines[mid][0] != "B" else "C") + lines[mid][1:]
    if api_error(lambda: api.s3("KeyBundleImportRequest", {
            "instance_id": INST, "bundle": "\n".join(lines), "passphrase": pp})) is None:
        f.append("a damaged bundle was imported")
    r = api.s3("KeyBundleImportRequest", {"instance_id": INST, "bundle": text, "passphrase": pp})
    if r["imported"] or r["replaced"] or sorted(r["already_present"]) != ids \
            or r["source_instance_id"] != INST or r["ignored_sts"] \
            or not r["sts_key_id"] or [r["sts_key_id"]] == sts_before:
        f.append(f"import into the same instance: {r} (STS key before {sts_before})")
    if (got := reads(before)) is None:
        f.append("a session issued before the import still reads")
    if (got := reads(session("after-import"))) is not None:
        f.append(f"session issued after the import: {got}")
    return f


def volume_encryption(api):
    # P10: the bucket security answer says whether the volume is encrypted,
    # and says `unknown` rather than guess; the KEK shows its data keys.
    f = []
    sec = api.s3("BucketSecurityGetRequest", {"instance_id": INST, "bucket": pb})["security"]
    state = sec.get("volume_encryption")
    if state not in ("encrypted", "not_encrypted", "unknown") or not sec.get("volume_encryption_detail"):
        f.append(f"volume encryption {state!r} ({sec.get('volume_encryption_detail')!r})")
    # N6: the access log lives in the node's home, not on the volume.
    logs = sec.get("data_dir_encryption")
    if logs not in ("encrypted", "not_encrypted", "unknown") or not sec.get("data_dir_encryption_detail"):
        f.append(f"access log directory encryption {logs!r} ({sec.get('data_dir_encryption_detail')!r})")
    keys = api.s3("SecurityGetRequest", {"instance_id": INST})["keys"]
    kek = [k for k in keys if k["kind"] == "kek" and k["current"]]
    if len(kek) != 1 or not isinstance(kek[0].get("data_keys_here"), int) or kek[0]["data_keys_here"] < 1:
        f.append(f"data keys under the current KEK: {kek}")
    sts_keys = [k for k in keys if k["kind"] == "sts"]
    if any(k.get("data_keys_here") is not None for k in sts_keys):
        f.append(f"STS keys with data keys: {sts_keys}")
    if not f:
        print(f"  volume of the gate: {state} ({sec['volume_encryption_detail']}); "
              f"access log: {logs} ({sec['data_dir_encryption_detail']})")
    return f


def legal_hold_removal(api):
    # P18 (refining P11): setting a legal hold is a write; removing it is for
    # people only (here the node's admin, `s3.admin` of the bucket's
    # organization), never for a service key: not with a write grant, not
    # with an ACL `admin` grant, not as the bucket's owner (MAIN), never
    # through a policy grant. An explicit Deny of s3:PutObjectLegalHold
    # still binds the person.
    f = []
    alt_ak, alt_sk = os.environ["S3_ALT_AK"], os.environ["S3_ALT_SK"]
    alt = client(alt_ak, alt_sk)
    lb = f"g5-hold-{uuid.uuid4().hex[:8]}"
    s3.create_bucket(Bucket=lb, ObjectLockEnabledForBucket=True)
    api.s3("AclSetRequest", {"instance_id": INST, "bucket": lb, "grant": {
        "subject_type": "key", "subject_id": alt_ak, "action": "write", "effect": "allow"}})
    vid = s3.put_object(Bucket=lb, Key="h", Body=b"h")["VersionId"]
    hold = lambda cl, st: cl.put_object_legal_hold(  # noqa: E731
        Bucket=lb, Key="h", VersionId=vid, LegalHold={"Status": st})
    try:
        try:
            hold(alt, "ON")
        except ClientError as e:
            f.append(f"setting the hold with a write grant: {err(e)}")
        if (r := refused(lambda: hold(alt, "OFF"))) is not None:
            f.append(f"removing it with a write grant: {r}")
        if (r := refused(lambda: hold(s3, "OFF"))) is not None:
            f.append(f"the owner, a service key, removing it: {r}")
        api.s3("AclSetRequest", {"instance_id": INST, "bucket": lb, "grant": {
            "subject_type": "key", "subject_id": alt_ak, "action": "admin", "effect": "allow"}})
        if (r := refused(lambda: hold(alt, "OFF"))) is not None:
            f.append(f"a service key with an ACL admin grant removing it: {r}")
        policy = {"Version": "2012-10-17", "Statement": [
            {"Effect": "Allow", "Principal": {"AWS": [os.environ["S3_ALT_ARN"]]},
             "Action": "s3:PutObjectLegalHold", "Resource": f"arn:aws:s3:::{lb}/*"},
            {"Effect": "Deny", "Principal": {"AWS": [os.environ["S3_PERSON_ARN"]]},
             "Action": "s3:PutObjectLegalHold", "Resource": f"arn:aws:s3:::{lb}/*"}]}
        s3.put_bucket_policy(Bucket=lb, Policy=json.dumps(policy))
        if (r := refused(lambda: hold(alt, "OFF"))) is not None:
            f.append(f"removing it with a policy grant: {r}")
        if (r := refused(lambda: hold(person, "OFF"))) is not None:
            f.append(f"a person removing it under an explicit Deny: {r}")
        s3.delete_bucket_policy(Bucket=lb)
        try:
            hold(person, "OFF")
        except ClientError as e:
            f.append(f"a person removing it: {err(e)}")
        st = s3.get_object_legal_hold(Bucket=lb, Key="h", VersionId=vid)["LegalHold"]["Status"]
        if st != "OFF":
            f.append(f"legal hold after a person removed it: {st}")
    finally:
        try:
            s3.delete_bucket_policy(Bucket=lb)
            hold(person, "OFF")
        except ClientError:
            pass
        s3.delete_object(Bucket=lb, Key="h", VersionId=vid)
        s3.delete_bucket(Bucket=lb)
    return f


if TENTAFLOW:
    api = node_api()
    scenario("g5.sts-revoked",
             "old sessions refused after STS off/on, revoking a key's or all sessions, "
             "and disabling the parent key (also once enabled again)",
             lambda: sts_revoked(api))
    scenario("g5.key-bundle",
             "bundle of every KEK and no STS key; same bundle imports as already present with a new STS "
             "key that ends older sessions; bad passphrase or bundle refused",
             lambda: key_bundle(api))
    scenario("g5.volume-encryption",
             "encrypted | not_encrypted | unknown for the volume and the access log, data keys per KEK",
             lambda: volume_encryption(api))
    scenario("g5.legal-hold-off",
             "a write grant sets a legal hold; no service key removes it (write or ACL admin grant, "
             "owner), nor a policy grant; a person can, unless an explicit Deny says otherwise",
             lambda: legal_hold_removal(api))


def pab_instance_default():
    # Installation default: the instance switch on. The bucket's own flags
    # cannot lift it; a policy naming a key is not public and is accepted.
    f = []
    s3.put_public_access_block(Bucket=pb, PublicAccessBlockConfiguration=flags())
    try:
        if (r := refused(lambda: s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(public)))) is not None:
            f.append(f"public policy with the instance switch on: {r}")
        if (a := anon("public/a")).status_code != 403:
            f.append(f"anonymous GET public/a: {a.status_code}")
        s3.put_bucket_policy(Bucket=pb, Policy=json.dumps({"Version": "2012-10-17", "Statement": [{
            "Effect": "Allow", "Principal": {"AWS": [os.environ["S3_MAIN_ARN"]]},
            "Action": "s3:GetObject", "Resource": f"{arn}/public/*"}]}))
        s3.delete_bucket_policy(Bucket=pb)
    finally:
        s3.delete_public_access_block(Bucket=pb)
    return f


def pab_existing_policy(api):
    # A public policy stored while the switch was off is kept but ignored
    # once it is on (RestrictPublicBuckets follows the switch).
    f = []
    set_security(api, block_public_access=False)
    try:
        s3.put_bucket_policy(Bucket=pb, Policy=json.dumps(public))
        if (a := anon("public/a")).status_code != 200:
            f.append(f"anonymous GET public/a with the switch off: {a.status_code}")
    finally:
        set_security(api, block_public_access=True)
    if (a := anon("public/a")).status_code != 403:
        f.append(f"anonymous GET public/a after the switch went on: {a.status_code}")
    if json.loads(s3.get_bucket_policy(Bucket=pb)["Policy"]) != public:
        f.append("the stored policy changed")
    sec = api.s3("BucketSecurityGetRequest", {"instance_id": INST, "bucket": pb})["security"]
    if not sec["policy_is_public"] or not all(sec["effective_public_access_block"].values()):
        f.append(f"bucket security: {sec}")
    s3.delete_bucket_policy(Bucket=pb)
    return f


if PAB_ON:
    scenario("g5.pab-instance-default",
             "public policy refused (403) whatever the bucket flags, anonymous GET 403", pab_instance_default)
    if TENTAFLOW:
        scenario("g5.pab-existing-policy",
                 "a public policy stored with the switch off is ignored once it is on",
                 lambda: pab_existing_policy(api))

if TENTAFLOW:
    api.close()

for v in s3.list_object_versions(Bucket=pb).get("Versions", []):
    s3.delete_object(Bucket=pb, Key=v["Key"], VersionId=v["VersionId"])
s3.delete_bucket(Bucket=pb)
