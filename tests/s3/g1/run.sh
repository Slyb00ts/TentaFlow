#!/usr/bin/env bash
# G1: ceph/s3-tests subset with a ratchet list. Runs in the tf-s3-py image.
set -uo pipefail
OUT=/work/g1
mkdir -p "$OUT"
hostport="${S3_ENDPOINT#https://}"
host="${hostport%:*}"
port="${hostport##*:}"

# Canonical owner id of a key: the key itself on devserver (StaticPlatform),
# the core identity (`key:<api key uid>`, S3_<ROLE>_OWNER from the
# provisioning) on the TentaFlow binary; s3-tests compares it.
MAIN_OWNER="${S3_MAIN_OWNER:-$S3_MAIN_AK}"
ALT_OWNER="${S3_ALT_OWNER:-$S3_ALT_AK}"
TENANT_OWNER="${S3_TENANT_OWNER:-$S3_TENANT_AK}"
IAM_OWNER="${S3_IAM_OWNER:-$S3_IAM_AK}"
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
display_name = $MAIN_OWNER
user_id = $MAIN_OWNER
email = main@tfs3.test
api_name = $S3_REGION
access_key = $S3_MAIN_AK
secret_key = $S3_MAIN_SK

[s3 alt]
display_name = $ALT_OWNER
user_id = $ALT_OWNER
email = alt@tfs3.test
access_key = $S3_ALT_AK
secret_key = $S3_ALT_SK

[s3 tenant]
display_name = $TENANT_OWNER
user_id = $TENANT_OWNER
access_key = $S3_TENANT_AK
secret_key = $S3_TENANT_SK
email = tenant@tfs3.test
tenant = testx

[iam]
email = iam@tfs3.test
user_id = $IAM_OWNER
access_key = $S3_IAM_AK
secret_key = $S3_IAM_SK
display_name = $IAM_OWNER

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
# Plan decision P4: COMPLIANCE needs an archive bucket in the TentaFlow core.
# Owner decision P18: only a person removes a legal hold in the TentaFlow core,
# and s3-tests runs with service keys. Those tests are judged on devserver
# only (s3tests-p4-deselect.txt, s3tests-p18-deselect.txt).
# Exact ids (exact_deselect.py): `--deselect` would match id prefixes.
if [[ "${S3_SERVER_KIND:-devserver}" == "tentaflow" ]]; then
    export S3_G1_EXACT_DESELECT=/gates/s3tests-p4-deselect.txt:/gates/s3tests-p18-deselect.txt
    export PYTHONPATH="/gates/g1${PYTHONPATH:+:$PYTHONPATH}" PYTHONDONTWRITEBYTECODE=1
    SELECT+=(-p exact_deselect)
fi
rm -f "$OUT/junit.xml"   # never judge a report of an earlier run
timeout 3600 pytest -p no:cacheprovider -q -rN -m "$MARKEXPR" "${SELECT[@]}" \
    --junitxml="$OUT/junit.xml" $FILES >"$OUT/pytest.log" 2>&1
echo "NOTE pytest exit code $?"
tail -n 3 "$OUT/pytest.log"
python3 /gates/g1/ratchet.py "$OUT" "${S3_G1_SELECT:-}"
