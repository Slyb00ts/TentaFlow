"""G3 step 1: buckets and the Lakekeeper warehouses on s3://warehouse.

  (no argument) warehouse `tfs3`, key prefix `lk`: engines sign with their
                own static keys (the service-key path).
  sts           warehouse `tfs3sts`, key prefix `vended`, `sts-enabled`:
                Lakekeeper calls AssumeRole of the S3 endpoint with its own
                key and a session policy scoped to the table location, and
                hands the session credentials to the engines.

Lakekeeper validates the storage profile on creation (writes, reads, lists
and deletes a test object with its own key; with STS also
`vended-credentials-issued`, `vended-credentials-read-write` and
`vended-credentials-scope-enforced`: a write with the vended credentials
outside their location must fail), so a created warehouse is Lakekeeper's
own compatibility verdict.
"""
import os
import sys

import boto3
import requests
from botocore.config import Config

STS = len(sys.argv) > 1 and sys.argv[1] == "sts"
EP = os.environ["S3_ENDPOINT"]
LK = "http://tf-s3-lakekeeper:8181"
s3 = boto3.client("s3", endpoint_url=EP, region_name=os.environ["S3_REGION"],
                  aws_access_key_id=os.environ["S3_MAIN_AK"], aws_secret_access_key=os.environ["S3_MAIN_SK"],
                  config=Config(s3={"addressing_style": "path"}))
for b in ("warehouse", "landing"):
    try:
        s3.create_bucket(Bucket=b)
    except s3.exceptions.BucketAlreadyOwnedByYou:
        pass

if not STS:
    r = requests.post(f"{LK}/management/v1/bootstrap", json={"accept-terms-of-use": True}, timeout=30)
    if r.status_code not in (200, 204) and "already" not in r.text.lower():
        print(f"bootstrap: {r.status_code} {r.text}")
        sys.exit(1)

body = {
    "warehouse-name": "tfs3",
    "storage-profile": {
        "type": "s3",
        "bucket": "warehouse",
        "key-prefix": "lk",
        "region": os.environ["S3_REGION"],
        "endpoint": EP,
        "path-style-access": True,
        "sts-enabled": False,
        # Engines sign with their own keys (static credentials). Remote
        # signing and vended credentials through the catalog are S3-6
        # (plan 7.5); with remote signing on, Lakekeeper also tells
        # pyiceberg to use fsspec instead of PyArrow.
        "remote-signing-enabled": False,
        "flavor": "s3-compat",
    },
    "storage-credential": {
        "type": "s3",
        "credential-type": "access-key",
        "aws-access-key-id": os.environ["S3_LK_AK"],
        "aws-secret-access-key": os.environ["S3_LK_SK"],
    },
    "delete-profile": {"type": "hard"},
}
if STS:
    # No RoleArn (MinIO-style `s3-compat`): Lakekeeper then sends none, and
    # the session acts for the warehouse key LK within the session policy.
    body["warehouse-name"] = "tfs3sts"
    body["storage-profile"].update({
        "key-prefix": "vended",
        "sts-enabled": True,
        "sts-endpoint": EP,
        "sts-token-validity-seconds": 3600,
    })
r = requests.post(f"{LK}/management/v1/warehouse", json=body, timeout=120)
print(f"warehouse: {r.status_code} {r.text[:2000]}")
if r.status_code not in (200, 201):
    sys.exit(1)
if STS:
    print("OK warehouse tfs3sts on s3://warehouse/vended (sts-enabled) created; Lakekeeper's checks "
          "vended-credentials-issued, -read-write and -scope-enforced passed")
else:
    print("OK warehouse tfs3 on s3://warehouse/lk created and validated by Lakekeeper")
