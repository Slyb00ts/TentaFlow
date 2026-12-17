#!/usr/bin/env bash
# G2 s3cmd 2.4 (tf-s3-py image): put/get/ls/del, sync, info. Path style
# (host_bucket without %(bucket)s), HTTPS with the gate CA.
set -u
hp="${S3_ENDPOINT#https://}"
cat >/tmp/s3cfg <<CFG
[default]
access_key = $S3_MAIN_AK
secret_key = $S3_MAIN_SK
host_base = $hp
host_bucket = $hp
bucket_location = $S3_REGION
use_https = True
check_ssl_certificate = True
ca_certs_file = /certs/ca.pem
signature_v2 = False
CFG
c() { s3cmd -c /tmp/s3cfg --no-progress "$@"; }
W=/work/g2-s3cmd
rm -rf "$W"; mkdir -p "$W/tree/sub"
B="g2-s3cmd-$(head -c6 /dev/urandom | od -An -tx1 | tr -d ' \n')"
head -c 20000000 /dev/urandom >"$W/big.bin"   # above the 15 MB multipart chunk
echo hello >"$W/small.txt"
for i in $(seq 1 30); do echo "t$i" >"$W/tree/t$i.txt"; echo "s$i" >"$W/tree/sub/s$i.txt"; done

if c mb "s3://$B" && c put "$W/small.txt" "$W/big.bin" "s3://$B/" && c ls "s3://$B/" | grep -q big.bin \
    && c get "s3://$B/big.bin" "$W/big.back" && cmp -s "$W/big.bin" "$W/big.back" \
    && c del "s3://$B/small.txt" && listing="$(c ls "s3://$B/")" && ! grep -q small.txt <<<"$listing"; then
    echo "RESULT g2.s3cmd.put-get-ls-del PASS 20 MB multipart and small"
else
    echo "RESULT g2.s3cmd.put-get-ls-del FAIL"
fi

if c sync "$W/tree/" "s3://$B/tree/" && c sync "s3://$B/tree/" "$W/down/" && diff -r "$W/tree" "$W/down" >/dev/null; then
    echo "RESULT g2.s3cmd.sync PASS"
else
    echo "RESULT g2.s3cmd.sync FAIL"
fi

if c info "s3://$B" >"$W/info.txt" 2>&1 && c info "s3://$B/big.bin" >>"$W/info.txt" 2>&1; then
    echo "RESULT g2.s3cmd.info PASS"
else
    echo "RESULT g2.s3cmd.info FAIL $(tr '\n' ' ' <"$W/info.txt" | cut -c1-300)"
fi
c rb --recursive --force "s3://$B" >/dev/null 2>&1 || echo "NOTE s3cmd rb failed"
rm -rf "$W"
