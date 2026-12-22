#!/usr/bin/env bash
# G2 AWS CLI v2: cp of a large file (multipart), sync, presign; s3api
# versioning, Object Lock retention and legal hold (S3-4).
set -u
export AWS_ACCESS_KEY_ID="$S3_MAIN_AK" AWS_SECRET_ACCESS_KEY="$S3_MAIN_SK" AWS_DEFAULT_REGION="$S3_REGION"
aws configure set default.s3.addressing_style path
W=/work/g2-awscli
rm -rf "$W"; mkdir -p "$W"
B="g2-awscli-$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')"
ok() { echo "RESULT $1 PASS ${2:-}"; }
bad() { echo "RESULT $1 FAIL ${2:-}"; }
a() { aws --endpoint-url "$EP" "$@"; }
# A person's key for removing legal holds: a service key such as MAIN never
# removes one on the TentaFlow binary (owner decision P18); on the devserver
# S3_PERSON_* is MAIN.
ap() { AWS_ACCESS_KEY_ID="$S3_PERSON_AK" AWS_SECRET_ACCESS_KEY="$S3_PERSON_SK" aws --endpoint-url "$EP" "$@"; }

EP="$S3_ENDPOINT"
a s3 mb "s3://$B" || { bad g2.awscli.cp-multipart "mb failed"; }

big_cp() {   # <scenario> <size MiB>
    local sid="$1" mb="$2" src="$W/big-$1.bin" dst="$W/big-$1.back"
    head -c "$((mb << 20))" /dev/urandom >"$src"
    local t0 t1
    t0=$(date +%s.%N)
    if ! a s3 cp --only-show-errors "$src" "s3://$B/big/$1.bin"; then bad "$sid" "upload"; return; fi
    t1=$(date +%s.%N)
    if ! a s3 cp --only-show-errors "s3://$B/big/$1.bin" "$dst"; then bad "$sid" "download"; return; fi
    local t2; t2=$(date +%s.%N)
    if [[ "$(sha256sum <"$src")" != "$(sha256sum <"$dst")" ]]; then bad "$sid" "sha256 differs"; return; fi
    local etag; etag="$(a s3api head-object --bucket "$B" --key "big/$1.bin" --query ETag --output text)"
    [[ "$etag" == *-* ]] || { bad "$sid" "not multipart: ETag $etag"; return; }
    ok "$sid" "$mb MiB, up $(awk "BEGIN{printf \"%.0f\", $mb/($t1-$t0)}") MiB/s, down $(awk "BEGIN{printf \"%.0f\", $mb/($t2-$t1)}") MiB/s (one client, information)"
    rm -f "$src" "$dst"
}

big_cp g2.awscli.cp-multipart "$S3_G2_BIG_MB"
AWS_REQUEST_CHECKSUM_CALCULATION=when_required big_cp g2.awscli.cp-when-required 64
if [[ -n "${S3_ENDPOINT_PLAIN:-}" ]]; then
    EP="$S3_ENDPOINT_PLAIN" big_cp g2.awscli.cp-http 64
else
    echo "RESULT g2.awscli.cp-http BLOCKED server has no plain HTTP endpoint"
fi

# sync up, sync down, compare; then change, delete and sync --delete.
mkdir -p "$W/tree/a/b" "$W/tree/c"
for i in $(seq 1 200); do head -c $((RANDOM * 3)) /dev/urandom >"$W/tree/$(( i % 3 == 0 ? 0 : 1 ))-f$i.dat"; done
for i in $(seq 1 20); do echo "file $i" >"$W/tree/a/b/n$i.txt"; echo "c$i" >"$W/tree/c/m$i.txt"; done
if a s3 sync --only-show-errors "$W/tree" "s3://$B/tree" && a s3 sync --only-show-errors "s3://$B/tree" "$W/down" \
    && diff -r "$W/tree" "$W/down" >/dev/null; then
    echo changed >"$W/tree/a/b/n1.txt"; rm "$W/tree/c/m2.txt"
    if a s3 sync --only-show-errors --delete "$W/tree" "s3://$B/tree" \
        && a s3 sync --only-show-errors --delete "s3://$B/tree" "$W/down" && diff -r "$W/tree" "$W/down" >/dev/null; then
        ok g2.awscli.sync "240 files, change and --delete"
    else
        bad g2.awscli.sync "second sync differs"
    fi
else
    bad g2.awscli.sync "first sync differs"
fi

# presign + curl
echo "presigned body" >"$W/p.txt"
a s3 cp --only-show-errors "$W/p.txt" "s3://$B/p.txt"
URL="$(a s3 presign "s3://$B/p.txt" --expires-in 300)"
if [[ "$(curl -s --cacert /certs/ca.pem "$URL")" == "presigned body" ]]; then
    ok g2.awscli.presign
else
    bad g2.awscli.presign "curl of the presigned URL"
fi

a s3 rb --force "s3://$B" >/dev/null || echo "NOTE awscli: rb --force failed"

# ---- S3-4: versioning, retention, legal hold (s3api) ----
q() { a s3api "$@" --output text 2>"$W/err.txt"; }
# Removes every version and delete marker (locked ones with the bypass), then the bucket.
purge() {
    local b="$1" k v
    a s3api list-object-versions --bucket "$b" --output text \
        --query '[Versions[].[Key,VersionId], DeleteMarkers[].[Key,VersionId]][]' 2>/dev/null |
        while read -r k v; do
            [[ -z "$k" || "$k" == "None" ]] && continue
            ap s3api put-object-legal-hold --bucket "$b" --key "$k" --version-id "$v" \
                --legal-hold Status=OFF >/dev/null 2>&1 || true
            a s3api delete-object --bucket "$b" --key "$k" --version-id "$v" \
                --bypass-governance-retention >/dev/null 2>&1 || echo "NOTE awscli: $b/$k $v stays"
        done
    a s3api delete-bucket --bucket "$b" >/dev/null 2>&1 || echo "NOTE awscli: bucket $b stays"
}
echo v1 >"$W/v1.txt"; echo v2 >"$W/v2.txt"

VB="$B-ver"
if a s3api create-bucket --bucket "$VB" >/dev/null \
    && a s3api put-bucket-versioning --bucket "$VB" --versioning-configuration Status=Enabled; then
    v1="$(q put-object --bucket "$VB" --key k --body "$W/v1.txt" --query VersionId)"
    q put-object --bucket "$VB" --key k --body "$W/v2.txt" --query VersionId >/dev/null
    marker="$(q delete-object --bucket "$VB" --key k --query VersionId)"
    nv="$(q list-object-versions --bucket "$VB" --query 'length(Versions)')"
    nm="$(q list-object-versions --bucket "$VB" --query 'length(DeleteMarkers)')"
    st="$(q get-bucket-versioning --bucket "$VB" --query Status)"
    a s3api get-object --bucket "$VB" --key k --version-id "$v1" "$W/v1.back" >/dev/null 2>&1
    if [[ "$st" == Enabled && "$nv" == 2 && "$nm" == 1 && -n "$marker" ]] && cmp -s "$W/v1.txt" "$W/v1.back" \
        && ! a s3api head-object --bucket "$VB" --key k >/dev/null 2>&1; then
        ok g2.awscli.s3api-versioning "2 versions, 1 delete marker, old version readable by id"
    else
        bad g2.awscli.s3api-versioning "status=$st versions=$nv markers=$nm marker=$marker"
    fi
else
    bad g2.awscli.s3api-versioning "create bucket or enable versioning: $(head -c 200 "$W/err.txt")"
fi
purge "$VB"

LB="$B-lock"
until="$(date -u -d '+1 day' +%Y-%m-%dT%H:%M:%SZ)"
if a s3api create-bucket --bucket "$LB" --object-lock-enabled-for-bucket >/dev/null; then
    gv="$(q put-object --bucket "$LB" --key g --body "$W/v1.txt" --object-lock-mode GOVERNANCE \
        --object-lock-retain-until-date "$until" --query VersionId)"
    mode="$(q get-object-retention --bucket "$LB" --key g --version-id "$gv" --query Retention.Mode)"
    if [[ "$mode" == GOVERNANCE ]] \
        && ! a s3api delete-object --bucket "$LB" --key g --version-id "$gv" >/dev/null 2>&1 \
        && a s3api delete-object --bucket "$LB" --key g --version-id "$gv" --bypass-governance-retention >/dev/null; then
        ok g2.awscli.s3api-retention "GOVERNANCE refuses the delete, the bypass removes the version"
    else
        bad g2.awscli.s3api-retention "mode=$mode version=$gv"
    fi
    hv="$(q put-object --bucket "$LB" --key h --body "$W/v2.txt" --query VersionId)"
    a s3api put-object-legal-hold --bucket "$LB" --key h --version-id "$hv" --legal-hold Status=ON
    hold="$(q get-object-legal-hold --bucket "$LB" --key h --version-id "$hv" --query LegalHold.Status)"
    if [[ "$hold" == ON ]] \
        && ! a s3api delete-object --bucket "$LB" --key h --version-id "$hv" --bypass-governance-retention >/dev/null 2>&1 \
        && ap s3api put-object-legal-hold --bucket "$LB" --key h --version-id "$hv" --legal-hold Status=OFF \
        && a s3api delete-object --bucket "$LB" --key h --version-id "$hv" >/dev/null; then
        ok g2.awscli.s3api-legal-hold "hold refuses the delete (also with bypass), released it goes"
    else
        bad g2.awscli.s3api-legal-hold "hold=$hold version=$hv"
    fi
else
    bad g2.awscli.s3api-retention "create bucket with Object Lock: $(head -c 200 "$W/err.txt")"
    bad g2.awscli.s3api-legal-hold "create bucket with Object Lock"
fi
purge "$LB"
rm -rf "$W"
