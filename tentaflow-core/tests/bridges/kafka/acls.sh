#!/usr/bin/env bash
# =============================================================================
# File: tests/bridges/kafka/acls.sh
# Purpose: waits for the broker and installs the ACLs of the Kafka test stack
#          (users.conf documents who gets what). Idempotent.
#
# Input (environment):
#   KT_BIN        directory with the kafka-*.sh tools (required)
#   KT_BOOTSTRAP  host:port of a PLAINTEXT-like listener of the broker as the
#                 caller reaches it, i.e. a super user (required)
#   KT_WAIT_S     how long to wait for the broker (default 120)
# =============================================================================
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=users.conf
. "$HERE/users.conf"
: "${KT_BIN:?}" "${KT_BOOTSTRAP:?}"

deadline=$((SECONDS + ${KT_WAIT_S:-120}))
until "$KT_BIN/kafka-broker-api-versions.sh" --bootstrap-server "$KT_BOOTSTRAP" >/dev/null 2>&1; do
    if ((SECONDS > deadline)); then
        echo "acls.sh: no broker at $KT_BOOTSTRAP after ${KT_WAIT_S:-120} s" >&2
        exit 1
    fi
    sleep 1
done

acl() {
    "$KT_BIN/kafka-acls.sh" --bootstrap-server "$KT_BOOTSTRAP" --add --force \
        --topic "$KT_TOPIC_PREFIX" --resource-pattern-type prefixed "$@" >/dev/null
}

# tf and the mTLS user: everything the bridge does on tf-* (Create is there
# because auto.create.topics.enable=true is on purpose).
for user in tf "$KT_MTLS_USER"; do
    acl --allow-principal "User:$user" \
        --operation Read --operation Write --operation Describe \
        --operation Create --operation Delete
done
# ro: read only.
acl --allow-principal "User:ro" --operation Read --operation Describe
# Consumer groups named tf-*, for the Java tools and clients the tests drive
# (the bridge itself uses no consumer group).
for user in tf ro "$KT_MTLS_USER"; do
    "$KT_BIN/kafka-acls.sh" --bootstrap-server "$KT_BOOTSTRAP" --add --force \
        --group "$KT_TOPIC_PREFIX" --resource-pattern-type prefixed \
        --allow-principal "User:$user" --operation Read --operation Describe >/dev/null
done
echo "acls.sh: ACLs installed on $KT_BOOTSTRAP" >&2
