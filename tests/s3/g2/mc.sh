#!/usr/bin/env bash
# G2 mc (pgsty/mc fork; minio/mc is archived): cp, mirror, ls, share download.
set -u
mkdir -p "$HOME/.mc/certs/CAs" 2>/dev/null || true
cp /certs/ca.pem "$HOME/.mc/certs/CAs/tfs3.crt"
mc() { command mc --no-color --quiet "$@"; }
mc alias set tf "$S3_ENDPOINT" "$S3_MAIN_AK" "$S3_MAIN_SK" --api S3v4 --path on >/dev/null || {
    for s in cp mirror ls share-download; do echo "RESULT g2.mc.$s FAIL alias set"; done; exit 0; }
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
rm -rf "$W"
