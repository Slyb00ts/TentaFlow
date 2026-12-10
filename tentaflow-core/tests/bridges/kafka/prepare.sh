#!/usr/bin/env bash
# =============================================================================
# File: tests/bridges/kafka/prepare.sh
# Purpose: renders server.properties for ONE Kafka node from the shared
#          fragments (users.conf, common.properties) and formats its KRaft
#          storage with the SCRAM users (kafka-storage format --add-scram).
#          Used by the container entrypoint (container-run.sh) and by
#          scripts/bridges/with-kafka.sh, so both start the same broker.
#
# Input (environment):
#   KT_BIN            directory with kafka-storage.sh (required)
#   KT_NODE_ID        node.id (required)
#   KT_OUT            file to write server.properties to (required; the PEM
#                     keystore is written next to it)
#   KT_DATA_DIR       log.dirs (required)
#   KT_CERT_DIR       directory made by gen-certs.sh (required when KT_TOPOLOGY=single)
#   KT_VOTERS         controller.quorum.voters (required), e.g. 1@127.0.0.1:19091
#   KT_ROLES          broker,controller (default) | broker | controller
#   KT_TOPOLOGY       single (default): the five listeners 19092..19096
#                     cluster: one PLAINTEXT listener on KT_PORT_PLAINTEXT
#   KT_BIND           address the listeners bind to (default 0.0.0.0)
#   KT_ADV_HOST       host the listeners advertise (default 127.0.0.1)
#   KT_PROXY_ADV      host:port advertised for PROXIED (default KT_ADV_HOST:19096;
#                     the compose file sets the toxiproxy address)
#   KT_CONTROLLER_PORT  CONTROLLER listener port (default 19091)
#   KT_PORT_PLAINTEXT   cluster topology: PLAINTEXT port (required there)
#   KT_INTER_ADV      cluster topology, optional host:port of an extra BROKER
#                     listener used between the brokers (containers need it:
#                     127.0.0.1 is not the other broker there)
#   KT_RF             replication factor of the internal topics and the
#                     default for new topics (default 1); min.insync.replicas is
#                     KT_RF-1 when KT_RF > 1
# =============================================================================
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=users.conf
. "$HERE/users.conf"

: "${KT_BIN:?}" "${KT_NODE_ID:?}" "${KT_OUT:?}" "${KT_DATA_DIR:?}" "${KT_VOTERS:?}"
KT_ROLES="${KT_ROLES:-broker,controller}"
KT_TOPOLOGY="${KT_TOPOLOGY:-single}"
KT_BIND="${KT_BIND:-0.0.0.0}"
KT_ADV_HOST="${KT_ADV_HOST:-127.0.0.1}"
KT_PROXY_ADV="${KT_PROXY_ADV:-$KT_ADV_HOST:19096}"
KT_CONTROLLER_PORT="${KT_CONTROLLER_PORT:-19091}"
KT_RF="${KT_RF:-1}"

is_broker=0
[[ ",$KT_ROLES," == *",broker,"* ]] && is_broker=1

mkdir -p "$(dirname "$KT_OUT")" "$KT_DATA_DIR"
out_dir="$(cd "$(dirname "$KT_OUT")" && pwd)"

# A broker-only node must not list the CONTROLLER listener.
listeners=""
if [[ ",$KT_ROLES," == *",controller,"* ]]; then
    listeners="CONTROLLER://$KT_BIND:$KT_CONTROLLER_PORT"
fi
advertised=""
protocol_map="CONTROLLER:PLAINTEXT"
extra=()

if [[ $is_broker == 1 ]]; then
    case "$KT_TOPOLOGY" in
        single)
            : "${KT_CERT_DIR:?KT_CERT_DIR is required for the single topology}"
            listeners="PLAINTEXT://$KT_BIND:19092,SASL_PLAINTEXT://$KT_BIND:19093,SASL_SSL://$KT_BIND:19094,SSL://$KT_BIND:19095,PROXIED://$KT_BIND:19096${listeners:+,$listeners}"
            advertised="PLAINTEXT://$KT_ADV_HOST:19092,SASL_PLAINTEXT://$KT_ADV_HOST:19093,SASL_SSL://$KT_ADV_HOST:19094,SSL://$KT_ADV_HOST:19095,PROXIED://$KT_PROXY_ADV"
            protocol_map="PLAINTEXT:PLAINTEXT,SASL_PLAINTEXT:SASL_PLAINTEXT,SASL_SSL:SASL_SSL,SSL:SSL,PROXIED:SASL_PLAINTEXT,$protocol_map"
            inter="PLAINTEXT"

            # PEM keystore: private key (PKCS#8, as gen-certs.sh writes it) and
            # the certificate chain in one file; no keytool and no passwords.
            cat "$KT_CERT_DIR/server.key" "$KT_CERT_DIR/server.crt" >"$out_dir/server-keystore.pem"
            chmod 600 "$out_dir/server-keystore.pem"
            extra+=(
                "ssl.keystore.type=PEM"
                "ssl.keystore.location=$out_dir/server-keystore.pem"
                "ssl.truststore.type=PEM"
                "ssl.truststore.location=$KT_CERT_DIR/ca.crt"
                "ssl.endpoint.identification.algorithm="
                "# Only the SSL listener demands a client certificate (mTLS); SASL_SSL is server-only TLS."
                "listener.name.ssl.ssl.client.auth=required"
                "listener.name.sasl_ssl.ssl.client.auth=none"
                "ssl.principal.mapping.rules=RULE:^CN=([^,]+)\$/\$1/,DEFAULT"
            )

            # SASL: PLAIN users from users.conf, SCRAM mechanisms backed by the
            # credentials of kafka-storage format --add-scram.
            plain_users=""
            for entry in "${KT_USERS[@]}"; do
                plain_users+=" user_${entry%%:*}=\"${entry#*:}\""
            done
            sasl_listener() { # listener name (lower case), mechanisms
                local name="$1" mech lower
                shift
                extra+=("listener.name.$name.sasl.enabled.mechanisms=$(IFS=,; echo "$*")")
                for mech in "$@"; do
                    lower="$(tr 'A-Z' 'a-z' <<<"$mech")"
                    case "$mech" in
                        PLAIN) extra+=("listener.name.$name.$lower.sasl.jaas.config=org.apache.kafka.common.security.plain.PlainLoginModule required$plain_users;") ;;
                        SCRAM-*) extra+=("listener.name.$name.$lower.sasl.jaas.config=org.apache.kafka.common.security.scram.ScramLoginModule required;") ;;
                    esac
                done
            }
            sasl_listener sasl_plaintext PLAIN SCRAM-SHA-256 SCRAM-SHA-512
            sasl_listener proxied PLAIN SCRAM-SHA-256 SCRAM-SHA-512
            # SCRAM-SHA-256 is deliberately NOT enabled here: the "mechanism not
            # enabled on the listener" test relies on it.
            sasl_listener sasl_ssl PLAIN SCRAM-SHA-512
            ;;
        cluster)
            : "${KT_PORT_PLAINTEXT:?KT_PORT_PLAINTEXT is required for the cluster topology}"
            listeners="PLAINTEXT://$KT_BIND:$KT_PORT_PLAINTEXT${listeners:+,$listeners}"
            advertised="PLAINTEXT://$KT_ADV_HOST:$KT_PORT_PLAINTEXT"
            protocol_map="PLAINTEXT:PLAINTEXT,$protocol_map"
            inter="PLAINTEXT"
            if [[ -n "${KT_INTER_ADV:-}" ]]; then
                listeners="BROKER://$KT_BIND:${KT_INTER_ADV##*:},$listeners"
                advertised="BROKER://$KT_INTER_ADV,$advertised"
                protocol_map="BROKER:PLAINTEXT,$protocol_map"
                inter="BROKER"
            fi
            ;;
        *) echo "prepare.sh: unknown KT_TOPOLOGY '$KT_TOPOLOGY'" >&2; exit 2 ;;
    esac
fi

{
    echo "# Rendered by tests/bridges/kafka/prepare.sh; do not edit."
    echo "process.roles=$KT_ROLES"
    echo "node.id=$KT_NODE_ID"
    echo "controller.quorum.voters=$KT_VOTERS"
    echo "controller.listener.names=CONTROLLER"
    echo "listeners=$listeners"
    echo "listener.security.protocol.map=$protocol_map"
    echo "log.dirs=$KT_DATA_DIR"
    if [[ $is_broker == 1 ]]; then
        echo "advertised.listeners=$advertised"
        echo "inter.broker.listener.name=$inter"
    fi
    # Topic defaults are applied by the controller that creates a topic, so a
    # dedicated controller needs them as much as a broker does.
    echo "offsets.topic.replication.factor=$KT_RF"
    echo "transaction.state.log.replication.factor=$KT_RF"
    echo "share.coordinator.state.topic.replication.factor=$KT_RF"
    echo "default.replication.factor=$KT_RF"
    min_isr=1
    if [[ "$KT_RF" -gt 1 ]]; then min_isr=$((KT_RF - 1)); fi
    echo "min.insync.replicas=$min_isr"
    echo "transaction.state.log.min.isr=$min_isr"
    echo "share.coordinator.state.topic.min.isr=$min_isr"
    if ((${#extra[@]})); then printf '%s\n' "${extra[@]}"; fi
    cat "$HERE/common.properties"
} >"$KT_OUT"

# Format once; the SCRAM credentials go into the metadata log here.
scram_args=()
for entry in "${KT_USERS[@]}"; do
    scram_args+=(--add-scram "SCRAM-SHA-256=[name=${entry%%:*},password=${entry#*:}]")
    scram_args+=(--add-scram "SCRAM-SHA-512=[name=${entry%%:*},password=${entry#*:}]")
done
"$KT_BIN/kafka-storage.sh" format --ignore-formatted \
    --config "$KT_OUT" --cluster-id "$KT_CLUSTER_ID" "${scram_args[@]}" >&2
