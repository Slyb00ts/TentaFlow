#!/usr/bin/env bash
# =============================================================================
# File: scripts/bridges/with-kafka.sh
# Purpose: runs a command against a local, native Kafka (KRaft) with the
#          listeners, users and ACLs of the bridge test stack, for hosts
#          without docker (the Mac). The broker config is the one of
#          tests/bridges/docker-compose.yml: both render it with
#          tests/bridges/kafka/prepare.sh from the same fragments.
#
# Usage:
#   with-kafka.sh [--cluster3] [--work-dir DIR] [--keep] [--] [COMMAND [ARG...]]
#
#   --cluster3      three combined (broker + controller) nodes, ports 19192-19194
#                   (brokers) and 19195-19197 (controllers), RF=3,
#                   min.insync.replicas=2, PLAINTEXT only, instead of the
#                   single node with the five listeners 19092-19096
#   --work-dir DIR  base directory of the run (or TENTAFLOW_KAFKA_WORK_DIR; default
#                   ${TMPDIR:-/tmp}/tf-kafka); each run gets its own run.XXXXXX under it
#   --keep          do not delete the run directory (data, logs, certificates) at exit
#
# Without COMMAND the brokers stay up, the exports are printed, and the script
# waits for Ctrl-C.
#
# Where the pieces come from:
#   Java    JAVA_HOME, else /usr/libexec/java_home, else brew's openjdk. If none is
#           there the script stops and says what to install (it never uses sudo).
#   Kafka   KAFKA_HOME (a directory with bin/kafka-storage.sh), else a Homebrew
#           `kafka` formula that is installed, else the Apache tarball of
#           TENTAFLOW_KAFKA_VERSION (default 4.4.0, the version of the spike),
#           downloaded to TENTAFLOW_KAFKA_CACHE (default ~/.cache/tentaflow-kafka)
#           and checked against the sha512 published next to it.
#   Certs   TENTAFLOW_BRIDGE_TEST_CERT_DIR (a gen-certs.sh directory), else made
#           in the run directory.
#
# Exports for the command (TENTAFLOW_BRIDGE_TEST_KAFKA_*):
#   URL, SASL_URL, SASL_SSL_URL, SSL_URL, PROXY_URL   host:port of the listeners
#       (PROXY_URL is empty here: there is no toxiproxy; the PROXIED listener
#       itself, 19096, advertises its own address)
#   USER/PASS (tf), RO_USER/RO_PASS, ADMIN_USER/ADMIN_PASS, MTLS_USER
#   CLUSTER_URLS    comma-separated broker list (--cluster3 only; URL is node 1)
#   BIN             the Kafka tools directory (kafka-topics.sh and friends)
#   CONTROL=signal  chaos control by signals, with
#   PID_DIR         a pid file per broker (broker-<node id>.pid) and
#   CTL_DIR         start-<node id>.sh, which starts a stopped broker again
#   and TENTAFLOW_BRIDGE_TEST_CERT_DIR.
#
# Exit: the exit code of COMMAND. At exit (also on Ctrl-C or TERM) only the
# processes whose pid files this run wrote are stopped.
# =============================================================================
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
BRIDGES_DIR="$ROOT/tentaflow-core/tests/bridges"
KDIR="$BRIDGES_DIR/kafka"
# shellcheck source=../../tentaflow-core/tests/bridges/kafka/users.conf
. "$KDIR/users.conf"

log() { echo "[with-kafka] $*" >&2; }
die() { echo "[with-kafka] $*" >&2; exit 1; }

CLUSTER3=0
KEEP=0
WORK_BASE="${TENTAFLOW_KAFKA_WORK_DIR:-${TMPDIR:-/tmp}/tf-kafka}"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --cluster3) CLUSTER3=1 ;;
        --keep) KEEP=1 ;;
        --work-dir) WORK_BASE="${2:?--work-dir needs a directory}"; shift ;;
        --work-dir=*) WORK_BASE="${1#*=}" ;;
        -h | --help) awk 'NR > 1 && /^set -euo/ {exit} NR > 2 {sub(/^# ?/, ""); print}' "$0"; exit 0 ;;
        --) shift; break ;;
        -*) die "unknown option $1" ;;
        *) break ;;
    esac
    shift
done

# ---- Java -------------------------------------------------------------------
find_java() {
    if [[ -n "${JAVA_HOME:-}" && -x "$JAVA_HOME/bin/java" ]]; then return 0; fi
    local home
    if home="$(/usr/libexec/java_home 2>/dev/null)" && [[ -x "$home/bin/java" ]]; then
        JAVA_HOME="$home"; return 0
    fi
    if command -v brew >/dev/null 2>&1; then
        local keg
        keg="$(brew --prefix openjdk 2>/dev/null || true)"
        for home in "$keg/libexec/openjdk.jdk/Contents/Home" "$keg/libexec"; do
            if [[ -x "$home/bin/java" ]]; then JAVA_HOME="$home"; return 0; fi
        done
    fi
    if command -v java >/dev/null 2>&1; then
        JAVA_HOME="$(cd "$(dirname "$(command -v java)")/.." && pwd)"; return 0
    fi
    return 1
}
find_java || die "no Java found. Kafka needs a JDK 17 or newer: run 'brew install openjdk' (needs no sudo) and start again."
export JAVA_HOME
log "Java: $JAVA_HOME"

# ---- Kafka ------------------------------------------------------------------
KAFKA_VERSION="${TENTAFLOW_KAFKA_VERSION:-4.4.0}"
have_kafka() { [[ -x "$1/bin/kafka-storage.sh" ]]; }

fetch_tarball() {
    local cache="${TENTAFLOW_KAFKA_CACHE:-$HOME/.cache/tentaflow-kafka}"
    local name="kafka_2.13-$KAFKA_VERSION"
    mkdir -p "$cache"
    if have_kafka "$cache/$name"; then KAFKA_HOME="$cache/$name"; return 0; fi
    local base url
    if [[ ! -f "$cache/$name.tgz" || ! -f "$cache/$name.tgz.sha512" ]]; then
        for base in "https://downloads.apache.org/kafka/$KAFKA_VERSION" "https://archive.apache.org/dist/kafka/$KAFKA_VERSION"; do
            url="$base/$name.tgz"
            log "downloading $url"
            if curl -fsSL -o "$cache/$name.tgz.part" "$url" && curl -fsSL -o "$cache/$name.tgz.sha512" "$url.sha512"; then
                mv "$cache/$name.tgz.part" "$cache/$name.tgz"
                break
            fi
            rm -f "$cache/$name.tgz.part"
        done
    fi
    [[ -f "$cache/$name.tgz" && -f "$cache/$name.tgz.sha512" ]] || die "could not download Kafka $KAFKA_VERSION"
    local want got
    want="$(sed 's/^[^:]*://' "$cache/$name.tgz.sha512" | tr -d ' \n\r' | tr 'A-F' 'a-f')"
    got="$(shasum -a 512 "$cache/$name.tgz" | cut -d' ' -f1)"
    [[ "$want" == "$got" ]] || { rm -f "$cache/$name.tgz"; die "sha512 of $name.tgz does not match the published one"; }
    local tmp
    tmp="$(mktemp -d "$cache/extract.XXXXXX")"
    tar xzf "$cache/$name.tgz" -C "$tmp"
    rm -rf "${cache:?}/$name"
    mv "$tmp/$name" "$cache/$name"
    rmdir "$tmp"
    KAFKA_HOME="$cache/$name"
}

if [[ -n "${KAFKA_HOME:-}" ]]; then
    have_kafka "$KAFKA_HOME" || die "KAFKA_HOME=$KAFKA_HOME has no bin/kafka-storage.sh"
else
    KAFKA_HOME=""
    if command -v brew >/dev/null 2>&1; then
        keg="$(brew --prefix kafka 2>/dev/null || true)"
        for dir in "$keg/libexec" "$keg"; do
            if [[ -n "$keg" ]] && have_kafka "$dir"; then KAFKA_HOME="$dir"; break; fi
        done
    fi
    [[ -n "$KAFKA_HOME" ]] || fetch_tarball
fi
KT_BIN="$KAFKA_HOME/bin"
log "Kafka: $KAFKA_HOME"

# ---- run directory ----------------------------------------------------------
mkdir -p "$WORK_BASE"
RUN="$(mktemp -d "$WORK_BASE/run.XXXXXX")"
RUN="$(cd "$RUN" && pwd)"
mkdir -p "$RUN/pids" "$RUN/ctl" "$RUN/logs" "$RUN/conf" "$RUN/data"
log "run directory: $RUN"

if [[ -n "${TENTAFLOW_BRIDGE_TEST_CERT_DIR:-}" ]]; then
    CERT_DIR="$TENTAFLOW_BRIDGE_TEST_CERT_DIR"
else
    CERT_DIR="$RUN/certs"
    "$BRIDGES_DIR/gen-certs.sh" "$CERT_DIR" >"$RUN/logs/gen-certs.log" 2>&1 || { cat "$RUN/logs/gen-certs.log" >&2; die "gen-certs.sh failed"; }
fi

# ---- stopping ---------------------------------------------------------------
# Only pids written by this run's start scripts, and only while the process
# still runs this run's config (a recycled pid is left alone).
mine() {
    local pid="$1"
    kill -0 "$pid" 2>/dev/null && ps -p "$pid" -o command= 2>/dev/null | grep -qF "$RUN/conf/"
}

stop_all() {
    trap - EXIT INT TERM
    local f pid pids=()
    for f in "$RUN"/pids/*.pid; do
        [[ -f "$f" ]] || continue
        pid="$(cat "$f")"
        if mine "$pid"; then
            kill -CONT "$pid" 2>/dev/null || true
            kill "$pid" 2>/dev/null || true
            pids+=("$pid")
        fi
    done
    local waited=0
    for pid in ${pids[@]+"${pids[@]}"}; do
        while mine "$pid" && ((waited < 300)); do sleep 0.1; waited=$((waited + 1)); done
        if mine "$pid"; then
            log "pid $pid ignored TERM; sending KILL"
            kill -9 "$pid" 2>/dev/null || true
        fi
    done
    if [[ "$KEEP" == "1" ]]; then
        log "run directory kept: $RUN"
    else
        rm -rf "$RUN"
    fi
}
trap stop_all EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# ---- one node ---------------------------------------------------------------
# prepare_node ID: renders the config, formats the storage, writes ctl/start-ID.sh
prepare_node() {
    local id="$1"
    shift
    env KT_BIN="$KT_BIN" KT_NODE_ID="$id" KT_OUT="$RUN/conf/node-$id/server.properties" \
        KT_DATA_DIR="$RUN/data/node-$id" KT_CERT_DIR="$CERT_DIR" KT_BIND=127.0.0.1 "$@" \
        "$KDIR/prepare.sh" >"$RUN/logs/prepare-$id.log" 2>&1 \
        || { cat "$RUN/logs/prepare-$id.log" >&2; die "preparing node $id failed"; }
    cat >"$RUN/ctl/start-$id.sh" <<EOF
#!/usr/bin/env bash
# Starts broker $id of this run in the background and records its pid.
export JAVA_HOME="$JAVA_HOME" KAFKA_HEAP_OPTS="-Xms128m -Xmx512m" LOG_DIR="$RUN/logs/kafka-$id"
if [[ -f "$RUN/pids/broker-$id.pid" ]] && kill -0 "\$(cat "$RUN/pids/broker-$id.pid")" 2>/dev/null; then
    echo "broker $id already runs (pid \$(cat "$RUN/pids/broker-$id.pid"))" >&2
    exit 1
fi
"$KT_BIN/kafka-server-start.sh" "$RUN/conf/node-$id/server.properties" </dev/null >>"$RUN/logs/broker-$id.log" 2>&1 &
echo \$! >"$RUN/pids/broker-$id.pid"
EOF
    chmod +x "$RUN/ctl/start-$id.sh"
}

env_kafka() { export "TENTAFLOW_BRIDGE_TEST_KAFKA_$1=$2"; }

if [[ "$CLUSTER3" == "1" ]]; then
    voters="1@127.0.0.1:19195,2@127.0.0.1:19196,3@127.0.0.1:19197"
    for i in 1 2 3; do
        prepare_node "$i" KT_TOPOLOGY=cluster KT_ROLES=broker,controller \
            KT_PORT_PLAINTEXT=$((19191 + i)) KT_CONTROLLER_PORT=$((19194 + i)) \
            KT_VOTERS="$voters" KT_RF=3
    done
    NODES="1 2 3"
    BOOTSTRAP="127.0.0.1:19192"
else
    prepare_node 1 KT_TOPOLOGY=single KT_ROLES=broker,controller KT_CONTROLLER_PORT=19091 \
        KT_VOTERS="1@127.0.0.1:19091" KT_PROXY_ADV="127.0.0.1:19096" KT_RF=1
    NODES="1"
    BOOTSTRAP="127.0.0.1:19092"
fi

for i in $NODES; do
    "$RUN/ctl/start-$i.sh"
    log "started broker $i (pid $(cat "$RUN/pids/broker-$i.pid")), log $RUN/logs/broker-$i.log"
done

if [[ "$CLUSTER3" == "1" ]]; then
    # A 3-node quorum needs all three up to elect a leader the first time.
    KT_BIN="$KT_BIN" KT_BOOTSTRAP="$BOOTSTRAP" KT_WAIT_S=120 bash -c '
        deadline=$((SECONDS + KT_WAIT_S))
        until "$KT_BIN/kafka-broker-api-versions.sh" --bootstrap-server "$KT_BOOTSTRAP" >/dev/null 2>&1; do
            ((SECONDS > deadline)) && exit 1
            sleep 1
        done' || { tail -n 30 "$RUN"/logs/broker-*.log >&2; die "the cluster did not come up"; }
else
    KT_BIN="$KT_BIN" KT_BOOTSTRAP="$BOOTSTRAP" "$KDIR/acls.sh" \
        || { tail -n 30 "$RUN/logs/broker-1.log" >&2; die "the broker did not come up or the ACLs failed"; }
fi

# ---- exports ----------------------------------------------------------------
env_kafka URL "$BOOTSTRAP"
if [[ "$CLUSTER3" == "1" ]]; then
    env_kafka CLUSTER_URLS "127.0.0.1:19192,127.0.0.1:19193,127.0.0.1:19194"
else
    env_kafka SASL_URL "127.0.0.1:19093"
    env_kafka SASL_SSL_URL "127.0.0.1:19094"
    env_kafka SSL_URL "127.0.0.1:19095"
    env_kafka PROXY_URL ""
    env_kafka USER tf
    env_kafka PASS "$(printf '%s\n' "${KT_USERS[@]}" | sed -n 's/^tf://p')"
    env_kafka RO_USER ro
    env_kafka RO_PASS "$(printf '%s\n' "${KT_USERS[@]}" | sed -n 's/^ro://p')"
    env_kafka ADMIN_USER admin
    env_kafka ADMIN_PASS "$(printf '%s\n' "${KT_USERS[@]}" | sed -n 's/^admin://p')"
    env_kafka MTLS_USER "$KT_MTLS_USER"
fi
env_kafka BIN "$KT_BIN"
env_kafka CONTROL signal
env_kafka PID_DIR "$RUN/pids"
env_kafka CTL_DIR "$RUN/ctl"
export TENTAFLOW_BRIDGE_TEST_CERT_DIR="$CERT_DIR"

log "Kafka is up at $BOOTSTRAP"
if [[ $# -eq 0 ]]; then
    env | grep '^TENTAFLOW_BRIDGE_TEST_' | sort >&2
    log "no command given; Ctrl-C stops the brokers"
    while :; do sleep 3600 & wait $!; done
fi

set +e
"$@"
rc=$?
set -e
exit "$rc"
