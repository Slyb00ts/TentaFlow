# Client image of the S3 gates (scripts/s3-gates.sh). One image with every
# client, each taken from its own pinned upstream image:
#   AWS CLI v2 2.44.0, rclone 1.76.1, mc (pgsty fork; minio/mc is archived),
#   boto3, s3cmd, pyiceberg + PyArrow (requirements.txt, pinned) and the
#   ceph/s3-tests suite at a fixed commit (the GitHub repository is archived).
FROM amazon/aws-cli:2.44.0 AS awscli
FROM rclone/rclone:1.76.1 AS rclone
FROM pgsty/mc:RELEASE.2026-12-07T07-00-00Z AS mc

FROM python:3.13.18-slim

ARG S3TESTS_COMMIT=5b3987116eca0b4b8fa57d6b10f3db57bab196b6

RUN apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates diffutils \
 && rm -rf /var/lib/apt/lists/*

COPY --from=awscli /usr/local/aws-cli /usr/local/aws-cli
RUN ln -s /usr/local/aws-cli/v2/current/bin/aws /usr/local/bin/aws
COPY --from=rclone /usr/local/bin/rclone /usr/local/bin/rclone
COPY --from=mc /usr/bin/mc /usr/local/bin/mc

COPY requirements.txt /tmp/requirements.txt
RUN pip install --no-cache-dir -r /tmp/requirements.txt

RUN curl -fsSL "https://codeload.github.com/ceph/s3-tests/tar.gz/${S3TESTS_COMMIT}" | tar xz -C /opt \
 && mv "/opt/s3-tests-${S3TESTS_COMMIT}" /opt/s3-tests

WORKDIR /work
