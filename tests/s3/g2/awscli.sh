#!/usr/bin/env bash
# G2 AWS CLI v2: cp of a large file (multipart), sync, presign.
set -u
export AWS_ACCESS_KEY_ID="$S3_MAIN_AK" AWS_SECRET_ACCESS_KEY="$S3_MAIN_SK" AWS_DEFAULT_REGION="$S3_REGION"
aws configure set default.s3.addressing_style path
W=/work/g2-awscli
rm -rf "$W"; mkdir -p "$W"
B="g2-awscli-$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')"
ok() { echo "RESULT $1 PASS ${2:-}"; }
bad() { echo "RESULT $1 FAIL ${2:-}"; }
a() { aws --endpoint-url "$EP" "$@"; }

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
rm -rf "$W"
