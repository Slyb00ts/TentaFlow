#!/usr/bin/env bash
# G2 rclone (provider Other): copy, sync, check --download, lsf.
set -u
export RCLONE_CONFIG_TF_TYPE=s3 RCLONE_CONFIG_TF_PROVIDER=Other RCLONE_CONFIG_TF_ENDPOINT="$S3_ENDPOINT" \
    RCLONE_CONFIG_TF_ACCESS_KEY_ID="$S3_MAIN_AK" RCLONE_CONFIG_TF_SECRET_ACCESS_KEY="$S3_MAIN_SK" \
    RCLONE_CONFIG_TF_REGION="$S3_REGION" RCLONE_CONFIG_TF_FORCE_PATH_STYLE=true RCLONE_CA_CERT=/certs/ca.pem
W=/work/g2-rclone
rm -rf "$W"; mkdir -p "$W/src/x/y" "$W/src/z"
B="g2-rclone-$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')"
i=1
while [ $i -le 300 ]; do
    head -c $(( (i * 7919) % 200000 + 1 )) /dev/urandom >"$W/src/f$i.bin"
    [ $((i % 10)) -eq 0 ] && echo "nested $i" >"$W/src/x/y/n$i.txt"
    i=$((i + 1))
done
head -c 40000000 /dev/urandom >"$W/src/z/large.bin"   # above the 16 MiB rclone default cutoff: multipart
r() { rclone --retries 1 --low-level-retries 1 "$@"; }

if r mkdir "tf:$B" && r copy "$W/src" "tf:$B/copy" && r check "$W/src" "tf:$B/copy" --one-way; then
    echo "RESULT g2.rclone.copy PASS 331 files incl. 40 MB multipart"
else
    echo "RESULT g2.rclone.copy FAIL"
fi

echo changed >"$W/src/f1.bin"; rm "$W/src/f2.bin"
if r sync "$W/src" "tf:$B/sync" && r sync "$W/src" "tf:$B/sync" && r check "$W/src" "tf:$B/sync"; then
    echo "RESULT g2.rclone.sync PASS"
else
    echo "RESULT g2.rclone.sync FAIL"
fi

if r check --download "$W/src" "tf:$B/sync"; then
    echo "RESULT g2.rclone.check-download PASS"
else
    echo "RESULT g2.rclone.check-download FAIL"
fi

n="$(r lsf -R --files-only "tf:$B/sync" | wc -l)"
expect="$(cd "$W/src" && find . -type f | wc -l)"
if [ "$n" -eq "$expect" ] && r lsf "tf:$B/sync/x/" | grep -q '^y/$'; then
    echo "RESULT g2.rclone.lsf PASS $n files"
else
    echo "RESULT g2.rclone.lsf FAIL lsf $n files, expected $expect"
fi
r purge "tf:$B" >/dev/null 2>&1 || echo "NOTE rclone purge failed"
rm -rf "$W"
