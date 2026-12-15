"""G3 step 1: buckets and the Lakekeeper warehouse `tfs3` on s3://warehouse.

Lakekeeper validates the storage profile on creation (writes, reads, lists
and deletes a test object with its own key), so a created warehouse is
Lakekeeper's own compatibility verdict.
"""
import os
import sys

import boto3
import requests
from botocore.config import Config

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
r = requests.post(f"{LK}/management/v1/warehouse", json=body, timeout=120)
print(f"warehouse: {r.status_code} {r.text[:2000]}")
if r.status_code not in (200, 201):
    sys.exit(1)
print("OK warehouse tfs3 on s3://warehouse/lk created and validated by Lakekeeper")
