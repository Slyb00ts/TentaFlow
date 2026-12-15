#!/usr/bin/env bash
# G4 (information only, plan 8.3; owner decision 15.12: no durable 500 MB/s
# verdict on rig26): warp PUT and GET of 64 MiB objects, 32 streams, TLS,
# against the running server. Prints METRIC lines, no RESULT.
#   WARP_BIN        warp binary on the host (default: the pinned warp image)
#   S3_G4_DURATION  per operation (default 15s). A PUT run keeps about
#                   duration x throughput on the volume (45 GB at 3 GB/s)
#                   until warp removes its objects at the end.
set -uo pipefail
hp="${S3_ENDPOINT#https://}"
if [[ -n "${WARP_BIN:-}" ]]; then
    WARP=("$WARP_BIN")
else
    WARP=(docker run --rm --network host minio/warp:v1.3.1)
fi
for op in put get; do
    extra=()
    [[ "$op" == get ]] && extra=(--objects 32)
    echo "NOTE g4 $op load before: $(cut -d' ' -f1-3 /proc/loadavg 2>/dev/null)"
    "${WARP[@]}" "$op" --host "$hp" --tls --insecure --access-key "$S3_MAIN_AK" --secret-key "$S3_MAIN_SK" \
        --bucket "g4-$op" --obj.size 64MiB --concurrent 32 --disable-multipart --disable-sha256-payload \
        --duration "${S3_G4_DURATION:-15s}" "${extra[@]}" 2>&1 \
        | grep -E 'Throughput|Average|Errors|error' | head -6 | sed "s/^/METRIC g4 $op: /"
    echo "NOTE g4 $op load after: $(cut -d' ' -f1-3 /proc/loadavg 2>/dev/null)"
done
