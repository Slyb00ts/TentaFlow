#!/usr/bin/env bash
# G2 mc (pgsty/mc fork; minio/mc is archived): cp, mirror, ls, share download;
# versioning, retention and legal hold (S3-4).
set -u
mkdir -p "$HOME/.mc/certs/CAs" 2>/dev/null || true
cp /certs/ca.pem "$HOME/.mc/certs/CAs/tfs3.crt"
mc() { command mc --no-color --quiet "$@"; }
mc alias set tf "$S3_ENDPOINT" "$S3_MAIN_AK" "$S3_MAIN_SK" --api S3v4 --path on >/dev/null || {
    for s in cp mirror ls share-download; do echo "RESULT g2.mc.$s FAIL alias set"; done; exit 0; }
# The lock bucket belongs to a person: a service key such as MAIN never
# removes a legal hold on the TentaFlow binary (owner decision P18), and
# `mc legalhold clear` first reads the bucket's lock configuration, which
# needs rights on the bucket, not only the right to remove a hold. On the
# devserver S3_PERSON_* is MAIN.
mc alias set tfp "$S3_ENDPOINT" "$S3_PERSON_AK" "$S3_PERSON_SK" --api S3v4 --path on >/dev/null \
    || echo "NOTE mc: alias of the person's key not set"
W=/work/g2-mc
rm -rf "$W"; mkdir -p "$W/tree/d"
B="g2-mc-$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')"
head -c 70000000 /dev/urandom >"$W/big.bin"     # above the mc multipart threshold
for i in $(seq 1 50); do echo "m$i" >"$W/tree/m$i.txt"; echo "d$i" >"$W/tree/d/d$i.txt"; done

mc mb "tf/$B" >/dev/null
if mc cp "$W/big.bin" "tf/$B/big.bin" >/dev/null && mc cp "tf/$B/big.bin" "$W/big.back" >/dev/null \
    && cmp -s "$W/big.bin" "$W/big.back"; then
    echo "RESULT g2.mc.cp PASS 70 MB multipart"
else
    echo "RESULT g2.mc.cp FAIL"
fi
if mc mirror "$W/tree" "tf/$B/tree" >/dev/null && mc mirror "tf/$B/tree" "$W/down" >/dev/null \
    && diff -r "$W/tree" "$W/down" >/dev/null; then
    echo "RESULT g2.mc.mirror PASS"
else
    echo "RESULT g2.mc.mirror FAIL"
fi
n="$(mc ls --recursive "tf/$B/tree" | wc -l)"
if [ "$n" -eq 100 ] && mc ls "tf/$B/tree/" | grep -q 'd/'; then
    echo "RESULT g2.mc.ls PASS"
else
    echo "RESULT g2.mc.ls FAIL $n objects listed"
fi
url="$(mc share download --json --expire 5m "tf/$B/tree/m1.txt" | sed -n 's/.*"share": *"\([^"]*\)".*/\1/p')"
if [ -n "$url" ] && [ "$(curl -s --cacert /certs/ca.pem "$url")" = "m1" ]; then
    echo "RESULT g2.mc.share-download PASS"
else
    echo "RESULT g2.mc.share-download FAIL url=${url:-none}"
fi
mc rb --force "tf/$B" >/dev/null 2>&1 || echo "NOTE mc rb failed"

# ---- S3-4 ----
VB="$B-ver"
mc mb "tf/$VB" >/dev/null
if mc version enable "tf/$VB" >/dev/null && mc version info "tf/$VB" | grep -qi enabled; then
    echo "RESULT g2.mc.version-enable PASS"
else
    echo "RESULT g2.mc.version-enable FAIL $(mc version info "tf/$VB" 2>&1 | head -c 200)"
fi
echo one >"$W/k.txt"; mc cp "$W/k.txt" "tf/$VB/k.txt" >/dev/null
echo two >"$W/k.txt"; mc cp "$W/k.txt" "tf/$VB/k.txt" >/dev/null
mc rm "tf/$VB/k.txt" >/dev/null
n="$(mc ls --versions "tf/$VB/k.txt" | wc -l)"
if [ "$n" -eq 3 ]; then
    echo "RESULT g2.mc.ls-versions PASS 2 versions and a delete marker"
else
    echo "RESULT g2.mc.ls-versions FAIL $n entries, want 3"
fi
mc rm --recursive --force --versions "tf/$VB" >/dev/null 2>&1
mc rb --force "tf/$VB" >/dev/null 2>&1 || echo "NOTE mc rb $VB failed"

LB="$B-lock"
mc mb --with-lock "tfp/$LB" >/dev/null
echo locked >"$W/l.txt"; mc cp "$W/l.txt" "tfp/$LB/l.txt" >/dev/null
if mc retention set GOVERNANCE 1d "tfp/$LB/l.txt" >/dev/null \
    && mc retention info "tfp/$LB/l.txt" | grep -q GOVERNANCE \
    && ! mc rm --versions --force "tfp/$LB/l.txt" >/dev/null 2>&1; then
    echo "RESULT g2.mc.retention PASS GOVERNANCE set and enforced"
else
    echo "RESULT g2.mc.retention FAIL $(mc retention info "tfp/$LB/l.txt" 2>&1 | head -c 200)"
fi
if mc legalhold set "tfp/$LB/l.txt" >/dev/null && mc legalhold info "tfp/$LB/l.txt" | grep -q ON \
    && mc legalhold clear "tfp/$LB/l.txt" >/dev/null && mc legalhold info "tfp/$LB/l.txt" | grep -q OFF; then
    echo "RESULT g2.mc.legalhold PASS set and cleared"
else
    echo "RESULT g2.mc.legalhold FAIL $(mc legalhold info "tfp/$LB/l.txt" 2>&1 | head -c 200)"
fi
mc rm --recursive --force --versions --bypass "tfp/$LB" >/dev/null 2>&1
mc rb --force "tfp/$LB" >/dev/null 2>&1 || echo "NOTE mc rb $LB failed"
rm -rf "$W"
