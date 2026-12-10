#!/usr/bin/env bash
# =============================================================================
# File: tests/bridges/kafka/container-run.sh
# Purpose: entrypoint of the apache/kafka containers of docker-compose.yml:
#          renders the config, formats the storage, installs the ACLs from a
#          background job (when KT_APPLY_ACLS=1) and execs the broker, so the
#          broker is PID 1 and gets docker's signals itself. The healthcheck
#          waits for /tmp/tf-ready, which appears once the broker answers and
#          the ACLs (if this node installs them) are in.
# Environment: see prepare.sh, plus KT_HEALTH_BOOTSTRAP (host:port the node
# answers on inside the container) and KT_APPLY_ACLS.
# =============================================================================
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
export KT_BIN="${KT_BIN:-/opt/kafka/bin}"
export KT_OUT="${KT_OUT:-/tmp/tf-kafka/server.properties}"
export KT_DATA_DIR="${KT_DATA_DIR:-/tmp/tf-kafka/data}"
export KT_CERT_DIR="${KT_CERT_DIR:-/certs}"
rm -f /tmp/tf-ready

"$HERE/prepare.sh"

if [[ ",${KT_ROLES:-broker,controller}," == *",broker,"* ]]; then
    (
        export KT_BOOTSTRAP="${KT_HEALTH_BOOTSTRAP:?}"
        if [[ "${KT_APPLY_ACLS:-0}" == "1" ]]; then
            "$HERE/acls.sh"
        else
            until "$KT_BIN/kafka-broker-api-versions.sh" --bootstrap-server "$KT_BOOTSTRAP" >/dev/null 2>&1; do
                sleep 2
            done
        fi
        touch /tmp/tf-ready
    ) &
else
    touch /tmp/tf-ready
fi

exec "$KT_BIN/kafka-server-start.sh" "$KT_OUT"
