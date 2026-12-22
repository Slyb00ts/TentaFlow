#!/usr/bin/env bash
# G2 boto3 (tf-s3-py image): default checksums and when_required, HTTPS and HTTP.
set -u
python3 /gates/g2/boto3_g2.py g2.boto3.https-default https
AWS_REQUEST_CHECKSUM_CALCULATION=when_required python3 /gates/g2/boto3_g2.py g2.boto3.https-when-required https
python3 /gates/g2/boto3_g2.py g2.boto3.http-default http
AWS_REQUEST_CHECKSUM_CALCULATION=when_required python3 /gates/g2/boto3_g2.py g2.boto3.http-when-required http
rm -rf /work/g2-boto3-*
