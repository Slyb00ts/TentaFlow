#!/usr/bin/env bash
# G1: ceph/s3-tests subset with a ratchet list. Runs in the tf-s3-py image.
set -uo pipefail
OUT=/work/g1
mkdir -p "$OUT"
hostport="${S3_ENDPOINT#https://}"
host="${hostport%:*}"
port="${hostport##*:}"

# Owner id of a key is the key itself (StaticPlatform); s3-tests compares it.
# TLS without verification inside s3-tests: its boto3 clients pass verify=True,
# which ignores AWS_CA_BUNDLE (G2 and G5 verify against the gate CA).
cat >"$OUT/s3tests.conf" <<CONF
[DEFAULT]
host = $host
port = $port
is_secure = True
ssl_verify = False

[fixtures]
bucket prefix = tfs3-{random}-
iam name prefix = s3-tests-
iam path prefix = /s3-tests/

[s3 main]
display_name = $S3_MAIN_AK
user_id = $S3_MAIN_AK
email = main@tfs3.test
api_name = $S3_REGION
access_key = $S3_MAIN_AK
secret_key = $S3_MAIN_SK

[s3 alt]
display_name = $S3_ALT_AK
user_id = $S3_ALT_AK
email = alt@tfs3.test
access_key = $S3_ALT_AK
secret_key = $S3_ALT_SK

[s3 tenant]
display_name = $S3_TENANT_AK
user_id = $S3_TENANT_AK
access_key = $S3_TENANT_AK
secret_key = $S3_TENANT_SK
email = tenant@tfs3.test
tenant = testx

[iam]
email = iam@tfs3.test
user_id = $S3_IAM_AK
access_key = $S3_IAM_AK
secret_key = $S3_IAM_SK
display_name = $S3_IAM_AK

[iam root]
access_key = unused-root
secret_key = unused-root-secret
account_id = RGW11111111111111111
user_id = RGW11111111111111111
email = root@tfs3.test

[iam alt root]
access_key = unused-alt-root
secret_key = unused-alt-root-secret
account_id = RGW22222222222222222
user_id = RGW22222222222222222
email = altroot@tfs3.test
CONF

# Features of later waves of the plan, out of scope (plan section 16) or
# specific to Ceph RGW. Reasons per marker: tests/s3/s3tests-excluded.txt.
MARKEXPR="not ($(grep -E '^marker ' /gates/s3tests-excluded.txt | awk '{print $2}' | paste -sd'|' | sed 's/|/ or /g'))"
FILES="s3tests/functional/test_s3.py s3tests/functional/test_headers.py"
cd /opt/s3-tests
export S3TEST_CONF="$OUT/s3tests.conf"

# Milestone categories (plan 11.3) by marker, for the per-category numbers.
for m in list_objects_v2 checksum conditional_write copy auth_aws4; do
    pytest -q --collect-only -p no:cacheprovider -m "($MARKEXPR) and $m" $FILES 2>/dev/null \
        | grep '::' >"$OUT/cat-$m.txt" || true
done

SELECT=()
[[ -n "${S3_G1_SELECT:-}" ]] && SELECT=(-k "$S3_G1_SELECT")
rm -f "$OUT/junit.xml"   # never judge a report of an earlier run
timeout 3600 pytest -p no:cacheprovider -q -rN -m "$MARKEXPR" "${SELECT[@]}" \
    --junitxml="$OUT/junit.xml" $FILES >"$OUT/pytest.log" 2>&1
echo "NOTE pytest exit code $?"
tail -n 3 "$OUT/pytest.log"
python3 /gates/g1/ratchet.py "$OUT" "${S3_G1_SELECT:-}"
