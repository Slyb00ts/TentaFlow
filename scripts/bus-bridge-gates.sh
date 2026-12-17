#!/usr/bin/env bash
# =============================================================================
# Plik: bus-bridge-gates.sh
# Opis: Bramki mostkow TentaBus do zewnetrznych brokerow (SUM/tentabus/
#       PLAN-M5-MOSTKI.md, sekcja 7): `docker compose up --wait` brokerow z
#       tests/bridges/docker-compose.yml, testy integracyjne (--ignored) na
#       prawdziwych brokerach, testy chaosu, bramki wydajnosci
#       (benches/bus_bridge_perf.rs), `docker compose down -v`.
#       Dzis MQTT (Mosquitto 2: user/haslo, TLS, mTLS; EMQX 5; toxiproxy) i
#       AMQP (RabbitMQ 4.4: testy integracyjne, chaos, bramka G-A1) i Kafka
#       (Apache Kafka 4.4, KRaft: testy integracyjne, chaos, bramka G-K1; w
#       domyslnym BRIDGE_PROTOCOLS od M5-K9e, po decyzji wlasciciela o progach G-K1
#       jako strazniku regresji: out 0.25, in 0.50, patrz benches/bus_bridge_perf.rs
#       i M5-WYNIKI.md, sekcje K9d i K9e).
#
#       Wzor: scripts/bus-gates.sh (ten sam format PASS/FAIL/BLOCKED i te same
#       zmienne profilu). Wlaczany do niego jako osobna sekcja `bridge`
#       (BUS_GATES_SKIP_BRIDGES=1 ja pomija).
#
# Przyklad:
#   ./scripts/bus-bridge-gates.sh                           # wszystko, profil release
#   BUS_GATES_PROFILE=release-fast ./scripts/bus-bridge-gates.sh
#   BUS_GATES_SKIP_BRIDGES=1 ./scripts/bus-bridge-gates.sh  # nic nie robi (flaga ta sama co w bus-gates.sh)
#   BRIDGE_STAGES="tests chaos" ./scripts/bus-bridge-gates.sh   # bez bramek wydajnosci
#   TENTAFLOW_BRIDGE_PERF_ONLY=m1,m2 ./scripts/bus-bridge-gates.sh   # tylko G-M1, G-M2
#                           (czesci a1out, a1in, a1ceil naleza do AMQP, reszta do MQTT)
#   BRIDGE_PROTOCOLS=amqp BRIDGE_STAGES="chaos perf" ./scripts/bus-bridge-gates.sh   # chaos i G-A1
#   TENTAFLOW_BRIDGE_G0_TOTAL=1000000 TENTAFLOW_BRIDGE_SOAK_SECS=3600 ...
#   BRIDGE_PROTOCOLS=kafka BRIDGE_STAGES="tests chaos" ./scripts/bus-bridge-gates.sh   # Kafka: integration and chaos (3-broker profile kafka3 too)
#   BRIDGE_PROTOCOLS=postgres BRIDGE_STAGES=tests ./scripts/bus-bridge-gates.sh   # PostgreSQL client of the TB-05 journal (not in the default protocols)
#   BRIDGE_PROTOCOLS=kafka ./scripts/bus-bridge-gates.sh                 # Kafka only (tests, chaos, perf G-K1)
#   TENTAFLOW_BRIDGE_PERF_ONLY=k1out,k1in BRIDGE_PROTOCOLS=kafka BRIDGE_STAGES=perf ...   # G-K1 only (5 repeats, N=800000 by default)
#   TENTAFLOW_BRIDGE_PERF_CPUS=0-1 ...   # G-K1 on a shared host: the bench pins itself (both arms) to these CPUs;
#                           the bench prints the load and the CPU clock at the start and the end of every run and
#                           waits while the host's load is above TENTAFLOW_BRIDGE_PERF_MAX_LOAD (30). Protocol: header
#                           of benches/bus_bridge_perf.rs
#   TENTAFLOW_BRIDGE_K1_REPEAT=1 TENTAFLOW_BRIDGE_GATE_K1_OUT_RATIO=0.1 ...   # a calibration run (the override is printed)
#   TENTAFLOW_BRIDGE_M1_REPEAT=3 TENTAFLOW_BRIDGE_A1_REPEAT=3 ...   # powtorzenia bramek ilorazowych
#                           (G-M1 QoS0, G-A1 out, G-K1 out i in: >= 80% surowego sufitu z tego samego przebiegu;
#                           bez zmierzonego sufitu werdykt to BLOCKED; reszta bramek ma progi bezwzgledne)
#
# Zmienne:
#   LOG_DIR                 gdzie trafiaja logi (domyslnie nowy katalog tymczasowy, nie jest kasowany)
#   BUS_GATES_PROFILE       release (domyslnie) albo np. release-fast
#   BUS_GATES_SKIP_BRIDGES  1 = nie rob nic, kod wyjscia 0
#   BRIDGE_PROTOCOLS        domyslnie "mqtt amqp kafka"; "amqp" nazwany samodzielnie podnosi
#                           tylko RabbitMQ (profil compose `amqp`), "mqtt" tylko Mosquitto,
#                           "kafka" tylko Kafke (profil `kafka`; w stage chaos tez `kafka3`).
#                           A Kafka stage whose test target or bench part does not exist
#                           yet is BLOCKED, not FAIL.
#   BRIDGE_STAGES           "tests chaos perf" (domyslnie wszystkie; nieznany wpis = FAIL)
#   BRIDGE_NETEM            1 (domyslnie) = scenariusz utraty pakietow jest obowiazkowy
#   TENTAFLOW_BRIDGE_SOAK_SECS  czas soaku w stage perf (domyslnie 900)
#   BRIDGE_LOCK_FILE        blokada jednego przebiegu naraz (flock)
#   BRIDGE_EMQX             1 (domyslnie) = podnies tez EMQX (profil compose `emqx`)
#   BRIDGE_KEEP_BROKERS     1 = nie rob `down -v` na koncu (do debugowania)
#
# Kod wyjscia: 0 wszystko przeszlo, 1 jakas bramka nie przeszla, 3 zablokowane
# (brak dockera/compose, bramka bez pomiaru, inny przebieg trzyma blokade),
# 0 gdy BUS_GATES_SKIP_BRIDGES=1.
# =============================================================================
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT"

if [[ "${BUS_GATES_SKIP_BRIDGES:-0}" == "1" ]]; then
    echo "[bus-bridge-gates] BUS_GATES_SKIP_BRIDGES=1 - skipping the bridge gates"
    exit 0
fi

# Two runs on one host would share the container names and the ports and tear
# each other's brokers down: the second one waits for the lock and then fails.
LOCK_FILE="${BRIDGE_LOCK_FILE:-${TMPDIR:-/tmp}/tf-bridge-gates.lock}"
if command -v flock >/dev/null 2>&1; then
    exec 9>"$LOCK_FILE"
    if ! flock -n 9; then
        echo "[bus-bridge-gates] another run holds $LOCK_FILE (same containers and ports); not starting"
        exit 3
    fi
fi

LOG_DIR="${LOG_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/bus-bridge-gates.XXXXXX")}"
mkdir -p "$LOG_DIR"

BUS_GATES_PROFILE="${BUS_GATES_PROFILE:-release}"
if [[ "$BUS_GATES_PROFILE" == "release" ]]; then
    CARGO_PROFILE_FLAG=(--release)
else
    CARGO_PROFILE_FLAG=(--profile "$BUS_GATES_PROFILE")
fi
BRIDGE_PROTOCOLS="${BRIDGE_PROTOCOLS:-mqtt amqp kafka}"
BRIDGE_STAGES="${BRIDGE_STAGES:-tests chaos perf}"
BRIDGE_EMQX="${BRIDGE_EMQX:-1}"
BRIDGE_KEEP_BROKERS="${BRIDGE_KEEP_BROKERS:-0}"

COMPOSE_FILE="$ROOT/tentaflow-core/tests/bridges/docker-compose.yml"

declare -a GATE_NAMES=()
declare -a GATE_STATUS=()
FAIL=0

log() { echo "[bus-bridge-gates] $*"; }

record() {
    local name="$1" status="$2"
    GATE_NAMES+=("$name")
    GATE_STATUS+=("$status")
    case "$status" in
        PASS) echo "  PASS    $name" ;;
        FAIL) echo "  FAIL    $name"; FAIL=1 ;;
        BLOCKED) echo "  BLOCKED $name" ;;
    esac
}

# Linie z liczbami, ktore warto pokazac na stdout, tak samo jak w bus-gates.sh.
PERF_NUMBER_PATTERN='msg/s|MiB|p50|p99|verdict|RESULT |SOAK |NOTE |\[restart|\[loop|\[auth|\[reset|\[latency|\[limit|\[netem|\[kill|\[g-0|\[broker|\[frozen|\[g-f|\[exchange|\[queue|\[memory|\[failover|CEILING|test result'

run_stage() {
    local name="$1" show="$2"
    shift 2
    local logfile="$LOG_DIR/${name//[^A-Za-z0-9_.-]/_}.log"
    local rc
    log "running: $name"
    log "  \$ $*"
    "$@" >"$logfile" 2>&1
    rc=$?
    case "$rc" in
        0) record "$name" PASS ;;
        3)
            record "$name" BLOCKED
            tail -n 5 "$logfile" | sed 's/^/    /'
            ;;
        *)
            record "$name" FAIL
            echo "  --- tail of $logfile ---"
            tail -n 30 "$logfile" | sed 's/^/    /'
            ;;
    esac
    if [[ "$show" == "1" ]]; then
        grep -E "$PERF_NUMBER_PATTERN" "$logfile" | sed 's/^/    /' || true
    fi
    echo "  log: $logfile"
}

# The parts of TENTAFLOW_BRIDGE_PERF_ONLY that belong to one protocol: the AMQP
# ones are named a1*, the Kafka ones k1*, every other one is MQTT's. Empty when none were asked for.
# With the variable set, a protocol that got no part of it runs no perf stage.
perf_parts() {
    local protocol="$1" part out=""
    local IFS=","
    for part in ${TENTAFLOW_BRIDGE_PERF_ONLY:-}; do
        if [[ "$part" == a1* ]]; then
            [[ "$protocol" == "amqp" ]] && out+="${out:+,}$part"
        elif [[ "$part" == k1* ]]; then
            [[ "$protocol" == "kafka" ]] && out+="${out:+,}$part"
        elif [[ "$part" == pg* ]]; then
            [[ "$protocol" == "postgres" ]] && out+="${out:+,}$part"
        else
            [[ "$protocol" == "mqtt" ]] && out+="${out:+,}$part"
        fi
    done
    echo "$out"
}

# Counts the scenarios a libtest stage really ran. `helpers` is the number of
# `#[ignore]` tests that are not scenarios (the chaos binary has `child_node`,
# a helper process entry point). The expected number is the count of `#[ignore]`
# attributes in the test source, so a scenario that silently did not run shows
# up as a failure instead of a smaller green number.
check_scenarios() {
    local label="$1" logfile="$2" source="$3" helpers="$4" passed expected
    passed="$(grep -E '^test result: ' "$logfile" | sed -E 's/.* ([0-9]+) passed.*/\1/' | awk '{n += $1} END {print n + 0}')"
    passed=$((passed - helpers))
    expected=$(($(grep -c '#\[ignore' "$source") - helpers))
    echo "    $label scenarios: $passed passed of $expected (helper tests excluded: $helpers)"
    if [[ "$passed" -ne "$expected" ]]; then
        record "$label: all $expected scenarios ran" FAIL
    fi
}

# ---- brokers ----------------------------------------------------------------
if ! command -v docker >/dev/null 2>&1 || ! docker compose version >/dev/null 2>&1; then
    record "bridge: docker compose" BLOCKED
    echo "  (missing: docker with the compose plugin)"
    echo "[bus-bridge-gates] BLOCKED: no docker compose"
    exit 3
fi

CERT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/bridge-certs.XXXXXX")"
"$ROOT/tentaflow-core/tests/bridges/gen-certs.sh" "$CERT_DIR" >"$LOG_DIR/gen-certs.log" 2>&1 || {
    record "bridge: certificates" FAIL
    cat "$LOG_DIR/gen-certs.log"
    rm -rf "$CERT_DIR"
    exit 1
}

COMPOSE=(docker compose -f "$COMPOSE_FILE")
if [[ "$BRIDGE_EMQX" == "1" ]]; then
    COMPOSE+=(--profile emqx)
fi
# RabbitMQ only when an AMQP run was asked for: an MQTT-only run must not start
# it, wait for it, or fail because of it.
if [[ " $BRIDGE_PROTOCOLS " == *" amqp "* ]]; then
    COMPOSE+=(--profile amqp)
fi
# PostgreSQL (TB-05 journal) only when asked for by name: it is not one of the
# default protocols.
if [[ " $BRIDGE_PROTOCOLS " == *" postgres "* ]]; then
    COMPOSE+=(--profile postgres)
fi
# Kafka likewise: one KRaft node for the tests and the perf gate, and the
# three-broker cluster only when the chaos stage runs.
if [[ " $BRIDGE_PROTOCOLS " == *" kafka "* ]]; then
    COMPOSE+=(--profile kafka)
    if [[ " $BRIDGE_STAGES " == *" chaos "* ]]; then
        COMPOSE+=(--profile kafka3)
    fi
fi
export BRIDGE_CERT_DIR="$CERT_DIR"

cleanup() {
    if [[ "$BRIDGE_KEEP_BROKERS" == "1" ]]; then
        log "BRIDGE_KEEP_BROKERS=1 - brokers left up, certificates in $CERT_DIR"
        return
    fi
    "${COMPOSE[@]}" down -v >"$LOG_DIR/compose-down.log" 2>&1 || true
    rm -rf "$CERT_DIR"
}
trap cleanup EXIT

log "starting the brokers (docker compose up --wait)"
if ! "${COMPOSE[@]}" up --wait -d >"$LOG_DIR/compose-up.log" 2>&1; then
    record "bridge: docker compose up --wait" FAIL
    tail -n 30 "$LOG_DIR/compose-up.log" | sed 's/^/    /'
    for c in tf-bridge-mosquitto tf-bridge-rabbitmq tf-bridge-toxiproxy tf-bridge-emqx tf-bridge-pg-server tf-bridge-kafka \
        tf-bridge-kafka3-c1 tf-bridge-kafka3-b1; do
        docker logs "$c" 2>&1 | tail -n 10 | sed "s/^/    $c: /"
    done
    exit 1
fi
record "bridge: docker compose up --wait" PASS

# `tc netem` for the packet-loss scenario; optional, the test skips without it.
# With BRIDGE_NETEM=1 (default) the scenario is mandatory: the test fails when
# the image is missing, so a failed pull here is a failure, not a silent skip.
export BRIDGE_NETEM="${BRIDGE_NETEM:-1}"
if [[ "$BRIDGE_NETEM" == "1" ]]; then
    NETEM_IMAGE="${TENTAFLOW_BRIDGE_NETEM_IMAGE:-nicolaka/netshoot}"
    if ! docker image inspect "$NETEM_IMAGE" >/dev/null 2>&1 \
        && ! docker pull "$NETEM_IMAGE" >"$LOG_DIR/netem-pull.log" 2>&1; then
        record "bridge: netem image $NETEM_IMAGE" FAIL
        echo "  (set BRIDGE_NETEM=0 to run without the packet-loss scenario)"
    fi
fi

# ---- per protocol -----------------------------------------------------------
UNAME_S="$(uname -s)"
UNAME_M="$(uname -m)"
case "$UNAME_S" in
    Darwin) NATIVE_PLATFORM="macos-${UNAME_M}" ;;
    Linux) NATIVE_PLATFORM="linux-${UNAME_M}" ;;
    *) NATIVE_PLATFORM="" ;;
esac
NATIVE_LIB_DIR="$ROOT/native-libs/$NATIVE_PLATFORM/lib-dynamic"
if [[ -d "$NATIVE_LIB_DIR" ]]; then
    if [[ "$UNAME_S" == "Darwin" ]]; then
        export DYLD_LIBRARY_PATH="$NATIVE_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
    else
        export LD_LIBRARY_PATH="$NATIVE_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    fi
fi

mqtt_env() {
    export TENTAFLOW_BRIDGE_TEST_MQTT_URL="mqtt://127.0.0.1:${BRIDGE_PORT_MQTT:-19883}"
    export TENTAFLOW_BRIDGE_TEST_MQTT_USER="tf"
    export TENTAFLOW_BRIDGE_TEST_MQTT_PASS="tfpass"
    export TENTAFLOW_BRIDGE_TEST_MQTT_TLS_URL="mqtts://127.0.0.1:${BRIDGE_PORT_MQTT_TLS:-19884}"
    export TENTAFLOW_BRIDGE_TEST_MQTT_MTLS_URL="mqtts://127.0.0.1:${BRIDGE_PORT_MQTT_MTLS:-19885}"
    export TENTAFLOW_BRIDGE_TEST_MQTT_EXPIRED_URL="mqtts://127.0.0.1:${BRIDGE_PORT_MQTT_EXPIRED:-19887}"
    export TENTAFLOW_BRIDGE_TEST_MQTT_OTHERNAME_URL="mqtts://127.0.0.1:${BRIDGE_PORT_MQTT_OTHERNAME:-19888}"
    export TENTAFLOW_BRIDGE_TEST_MQTT_PROXY_URL="mqtt://127.0.0.1:${BRIDGE_PORT_TOXIPROXY:-19886}"
    export TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API="http://127.0.0.1:${BRIDGE_PORT_TOXIPROXY_API:-18474}"
    export TENTAFLOW_BRIDGE_TEST_MQTT_CONTAINER="tf-bridge-mosquitto"
    export TENTAFLOW_BRIDGE_TEST_CERT_DIR="$CERT_DIR"
    if [[ "$BRIDGE_EMQX" == "1" ]]; then
        export TENTAFLOW_BRIDGE_TEST_EMQX_URL="mqtt://127.0.0.1:${BRIDGE_PORT_EMQX:-19890}"
    fi
}

stage_mqtt() {
    mqtt_env
    for stage in $BRIDGE_STAGES; do
        case "$stage" in
            tests)
                run_stage "bridge: mqtt integration (bus_bridge_mqtt)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_mqtt \
                    -- --ignored --test-threads=4 --nocapture
                check_scenarios "bridge: mqtt integration" \
                    "$LOG_DIR/bridge__mqtt_integration__bus_bridge_mqtt_.log" \
                    "$ROOT/tentaflow-core/tests/bus_bridge_mqtt.rs" 0
                ;;
            chaos)
                run_stage "bridge: mqtt chaos (bus_bridge_mqtt_chaos)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_mqtt_chaos \
                    -- --ignored --test-threads=1 --nocapture
                check_scenarios "bridge: mqtt chaos" \
                    "$LOG_DIR/bridge__mqtt_chaos__bus_bridge_mqtt_chaos_.log" \
                    "$ROOT/tentaflow-core/tests/bus_bridge_mqtt_chaos.rs" 1
                ;;
            perf)
                # The bench exits 3 when a gate could not be measured (BLOCKED).
                # TENTAFLOW_BRIDGE_PERF_ONLY picks parts by hand (one run, as given).
                mqtt_parts="$(perf_parts mqtt)"
                if [[ -n "${TENTAFLOW_BRIDGE_PERF_ONLY:-}" && -z "$mqtt_parts" ]]; then
                    log "mqtt perf: no part of TENTAFLOW_BRIDGE_PERF_ONLY is MQTT's, skipped"
                elif [[ -n "$mqtt_parts" ]]; then
                    run_stage "bridge: mqtt perf gates $mqtt_parts (bus_bridge_perf)" 1 \
                        env "TENTAFLOW_BRIDGE_PERF_ONLY=$mqtt_parts" \
                        cargo bench -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --bench bus_bridge_perf
                else
                    run_stage "bridge: mqtt perf gates G-M1 G-M2 G-0 G-R (bus_bridge_perf)" 1 \
                        env "TENTAFLOW_BRIDGE_PERF_ONLY=m1,m2,r,g0" \
                        cargo bench -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --bench bus_bridge_perf
                    # The soak is its own process: after the other gates the
                    # allocator holds hundreds of MiB of freed memory, which would
                    # absorb the growth the soak is there to see.
                    run_stage "bridge: mqtt soak ${TENTAFLOW_BRIDGE_SOAK_SECS:-900} s (bus_bridge_perf)" 1 \
                        env "TENTAFLOW_BRIDGE_PERF_ONLY=soak" \
                        "TENTAFLOW_BRIDGE_SOAK_SECS=${TENTAFLOW_BRIDGE_SOAK_SECS:-900}" \
                        cargo bench -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --bench bus_bridge_perf
                fi
                ;;
            *)
                record "bridge: unknown stage '$stage'" FAIL
                ;;
        esac
    done
}

amqp_env() {
    export TENTAFLOW_BRIDGE_TEST_AMQP_URL="amqp://127.0.0.1:${BRIDGE_PORT_AMQP:-19672}"
    export TENTAFLOW_BRIDGE_TEST_AMQP_TLS_URL="amqps://127.0.0.1:${BRIDGE_PORT_AMQP_TLS:-19671}"
    export TENTAFLOW_BRIDGE_TEST_AMQP_MGMT_URL="http://127.0.0.1:${BRIDGE_PORT_AMQP_MGMT:-19675}"
    export TENTAFLOW_BRIDGE_TEST_AMQP_PROXY_URL="amqp://127.0.0.1:${BRIDGE_PORT_AMQP_PROXY:-19889}"
    export TENTAFLOW_BRIDGE_TEST_AMQP_USER="tf"
    export TENTAFLOW_BRIDGE_TEST_AMQP_PASS="tfpass"
    export TENTAFLOW_BRIDGE_TEST_AMQP_VHOST="/tf"
    export TENTAFLOW_BRIDGE_TEST_AMQP_CONTAINER="tf-bridge-rabbitmq"
    export TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API="http://127.0.0.1:${BRIDGE_PORT_TOXIPROXY_API:-18474}"
    export TENTAFLOW_BRIDGE_TEST_CERT_DIR="$CERT_DIR"
}

stage_amqp() {
    amqp_env
    for stage in $BRIDGE_STAGES; do
        case "$stage" in
            tests)
                run_stage "bridge: amqp integration (bus_bridge_amqp)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_amqp \
                    -- --ignored --test-threads=4 --nocapture
                check_scenarios "bridge: amqp integration" \
                    "$LOG_DIR/bridge__amqp_integration__bus_bridge_amqp_.log" \
                    "$ROOT/tentaflow-core/tests/bus_bridge_amqp.rs" 0
                ;;
            chaos)
                run_stage "bridge: amqp chaos (bus_bridge_amqp_chaos)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_amqp_chaos \
                    -- --ignored --test-threads=1 --nocapture
                check_scenarios "bridge: amqp chaos" \
                    "$LOG_DIR/bridge__amqp_chaos__bus_bridge_amqp_chaos_.log" \
                    "$ROOT/tentaflow-core/tests/bus_bridge_amqp_chaos.rs" 0
                ;;
            perf)
                # G-A1 (out and in) and the raw broker ceiling next to them. The
                # bench exits 3 when a gate could not be measured (BLOCKED).
                # TENTAFLOW_BRIDGE_PERF_ONLY picks parts by hand (one run, as given).
                amqp_parts="$(perf_parts amqp)"
                if [[ -n "${TENTAFLOW_BRIDGE_PERF_ONLY:-}" && -z "$amqp_parts" ]]; then
                    log "amqp perf: no part of TENTAFLOW_BRIDGE_PERF_ONLY is AMQP's (a1*), skipped"
                else
                    amqp_parts="${amqp_parts:-a1out,a1in,a1ceil}"
                    run_stage "bridge: amqp perf gates $amqp_parts (bus_bridge_perf)" 1 \
                        env "TENTAFLOW_BRIDGE_PERF_ONLY=$amqp_parts" \
                        cargo bench -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --bench bus_bridge_perf
                fi
                ;;
            *)
                record "bridge: unknown stage '$stage'" FAIL
                ;;
        esac
    done
}

kafka_env() {
    export TENTAFLOW_BRIDGE_TEST_KAFKA_URL="127.0.0.1:19092"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_SASL_URL="127.0.0.1:19093"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_SASL_SSL_URL="127.0.0.1:19094"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_SSL_URL="127.0.0.1:19095"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_PROXY_URL="127.0.0.1:${BRIDGE_PORT_KAFKA_PROXY:-29096}"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_CLUSTER_URLS="127.0.0.1:19192,127.0.0.1:19193,127.0.0.1:19194"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_USER="tf"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_PASS="tfpass"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_RO_USER="ro"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_RO_PASS="ropass"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_ADMIN_USER="admin"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_ADMIN_PASS="adminpass"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_MTLS_USER="tf-bridge-client"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_CONTROL="docker"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_CONTAINER="tf-bridge-kafka"
    export TENTAFLOW_BRIDGE_TEST_KAFKA_CONTAINERS="tf-bridge-kafka3-b1,tf-bridge-kafka3-b2,tf-bridge-kafka3-b3"
    export TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API="http://127.0.0.1:${BRIDGE_PORT_TOXIPROXY_API:-18474}"
    export TENTAFLOW_BRIDGE_TEST_CERT_DIR="$CERT_DIR"
}

# PostgreSQL: the client tests of the journal (tests/bus_bridge_pg.rs) and the
# journal itself (tests/bus_bridge_pg_journal.rs); `chaos` cuts the server off
# for 30 seconds (tests/bus_bridge_pg_chaos.rs). The shared history of the traffic
# statistics (TB-05 S2p) has its own two: tests/traffic_stats_pg.rs (`tests`) and
# the server away for two minutes, tests/traffic_stats_pg_chaos.rs (`chaos`).
# `perf` is G-PG1 of bus_bridge_perf: rows a second of one leader at the batch
# of 500 (PLAN-TB05 section 4.2), informative, no verdict.
stage_postgres() {
    export TENTAFLOW_BRIDGE_TEST_PG_ADDR="127.0.0.1:${BRIDGE_PORT_PG:-19432}"
    export TENTAFLOW_BRIDGE_TEST_PG_PROXY_ADDR="127.0.0.1:${BRIDGE_PORT_PG_PROXY:-19433}"
    export TENTAFLOW_BRIDGE_TEST_TOXIPROXY_API="http://127.0.0.1:${BRIDGE_PORT_TOXIPROXY_API:-18474}"
    export TENTAFLOW_BRIDGE_TEST_PG_HOST="localhost"
    export TENTAFLOW_BRIDGE_TEST_CERT_DIR="$CERT_DIR"
    for stage in $BRIDGE_STAGES; do
        case "$stage" in
            tests)
                run_stage "bridge: postgres integration (bus_bridge_pg)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_pg \
                    -- --ignored --test-threads=4 --nocapture
                check_scenarios "bridge: postgres integration" \
                    "$LOG_DIR/bridge__postgres_integration__bus_bridge_pg_.log" \
                    "$ROOT/tentaflow-core/tests/bus_bridge_pg.rs" 0
                run_stage "bridge: postgres journal (bus_bridge_pg_journal)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_pg_journal \
                    -- --ignored --test-threads=4 --nocapture
                check_scenarios "bridge: postgres journal" \
                    "$LOG_DIR/bridge__postgres_journal__bus_bridge_pg_journal_.log" \
                    "$ROOT/tentaflow-core/tests/bus_bridge_pg_journal.rs" 0
                run_stage "bridge: postgres traffic statistics (traffic_stats_pg)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test traffic_stats_pg \
                    -- --ignored --test-threads=1 --nocapture
                check_scenarios "bridge: postgres traffic statistics" \
                    "$LOG_DIR/bridge__postgres_traffic_statistics__traffic_stats_pg_.log" \
                    "$ROOT/tentaflow-core/tests/traffic_stats_pg.rs" 0
                ;;
            chaos)
                run_stage "bridge: postgres chaos (bus_bridge_pg_chaos)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_pg_chaos \
                    -- --ignored --test-threads=1 --nocapture
                check_scenarios "bridge: postgres chaos" \
                    "$LOG_DIR/bridge__postgres_chaos__bus_bridge_pg_chaos_.log" \
                    "$ROOT/tentaflow-core/tests/bus_bridge_pg_chaos.rs" 0
                run_stage "bridge: postgres traffic statistics chaos (traffic_stats_pg_chaos)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test traffic_stats_pg_chaos \
                    -- --ignored --test-threads=1 --nocapture
                check_scenarios "bridge: postgres traffic statistics chaos" \
                    "$LOG_DIR/bridge__postgres_traffic_statistics_chaos__traffic_stats_pg_chaos_.log" \
                    "$ROOT/tentaflow-core/tests/traffic_stats_pg_chaos.rs" 0
                ;;
            perf)
                run_stage "bridge: postgres journal throughput G-PG1 (bus_bridge_perf)" 1 \
                    env "TENTAFLOW_BRIDGE_PERF_ONLY=pg1" \
                    cargo bench -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --bench bus_bridge_perf
                ;;
            *)
                record "bridge: unknown stage '$stage'" FAIL
                ;;
        esac
    done
}

# A Kafka stage whose test target (or bench part) is not written yet is BLOCKED:
# nothing was measured, and it is not a failure of the broker stack.
kafka_target_missing() {
    local label="$1" file="$2" pattern="${3:-}"
    if [[ ! -f "$file" ]] || { [[ -n "$pattern" ]] && ! grep -q "$pattern" "$file"; }; then
        record "$label (missing: ${file#"$ROOT"/}${pattern:+ with $pattern})" BLOCKED
        return 0
    fi
    return 1
}

stage_kafka() {
    kafka_env
    local tests_dir="$ROOT/tentaflow-core/tests"
    for stage in $BRIDGE_STAGES; do
        case "$stage" in
            tests)
                kafka_target_missing "bridge: kafka integration (bus_bridge_kafka)" \
                    "$tests_dir/bus_bridge_kafka.rs" && continue
                run_stage "bridge: kafka integration (bus_bridge_kafka)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_kafka \
                    -- --ignored --test-threads=4 --nocapture
                check_scenarios "bridge: kafka integration" \
                    "$LOG_DIR/bridge__kafka_integration__bus_bridge_kafka_.log" \
                    "$tests_dir/bus_bridge_kafka.rs" 0
                ;;
            chaos)
                kafka_target_missing "bridge: kafka chaos (bus_bridge_kafka_chaos)" \
                    "$tests_dir/bus_bridge_kafka_chaos.rs" && continue
                run_stage "bridge: kafka chaos (bus_bridge_kafka_chaos)" 1 \
                    cargo test -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --test bus_bridge_kafka_chaos \
                    -- --ignored --test-threads=1 --nocapture
                check_scenarios "bridge: kafka chaos" \
                    "$LOG_DIR/bridge__kafka_chaos__bus_bridge_kafka_chaos_.log" \
                    "$tests_dir/bus_bridge_kafka_chaos.rs" 0
                ;;
            perf)
                # G-K1 out and in. The bench exits 3 when a gate could not be
                # measured (BLOCKED). TENTAFLOW_BRIDGE_PERF_ONLY picks parts by hand.
                kafka_parts="$(perf_parts kafka)"
                if [[ -n "${TENTAFLOW_BRIDGE_PERF_ONLY:-}" && -z "$kafka_parts" ]]; then
                    log "kafka perf: no part of TENTAFLOW_BRIDGE_PERF_ONLY is Kafka's (k1*), skipped"
                else
                    kafka_parts="${kafka_parts:-k1out,k1in}"
                    kafka_target_missing "bridge: kafka perf gates $kafka_parts (bus_bridge_perf)" \
                        "$ROOT/tentaflow-core/benches/bus_bridge_perf.rs" '"k1out"' && continue
                    run_stage "bridge: kafka perf gates $kafka_parts (bus_bridge_perf)" 1 \
                        env "TENTAFLOW_BRIDGE_PERF_ONLY=$kafka_parts" \
                        "TENTAFLOW_BRIDGE_K1_REPEAT=${TENTAFLOW_BRIDGE_K1_REPEAT:-5}" \
                        cargo bench -p tentaflow-core "${CARGO_PROFILE_FLAG[@]}" --bench bus_bridge_perf
                fi
                ;;
            *)
                record "bridge: unknown stage '$stage'" FAIL
                ;;
        esac
    done
}

echo "=========================================================================="
echo " TentaBus bridge gates - profile=$BUS_GATES_PROFILE protocols=$BRIDGE_PROTOCOLS stages=$BRIDGE_STAGES"
echo " logs: $LOG_DIR"
echo "=========================================================================="

for protocol in $BRIDGE_PROTOCOLS; do
    case "$protocol" in
        mqtt) stage_mqtt ;;
        amqp) stage_amqp ;;
        kafka) stage_kafka ;;
        postgres) stage_postgres ;;
        *)
            record "bridge: $protocol (no driver yet)" BLOCKED
            ;;
    esac
done

echo ""
echo "=========================================================================="
echo " Summary"
echo "=========================================================================="
printf "  %-8s  %s\n" "STATUS" "GATE"
for i in "${!GATE_NAMES[@]}"; do
    printf "  %-8s  %s\n" "${GATE_STATUS[$i]}" "${GATE_NAMES[$i]}"
done
echo "  logs: $LOG_DIR"

if [[ $FAIL -ne 0 ]]; then
    echo "[bus-bridge-gates] AT LEAST ONE GATE FAILED"
    exit 1
fi
BLOCKED_COUNT=0
for status in "${GATE_STATUS[@]}"; do
    [[ "$status" == "BLOCKED" ]] && BLOCKED_COUNT=$((BLOCKED_COUNT + 1))
done
if [[ $BLOCKED_COUNT -ne 0 ]]; then
    echo "[bus-bridge-gates] $BLOCKED_COUNT gate(s) BLOCKED (not measured); this is not a pass"
    exit 3
fi
if [[ ${#GATE_NAMES[@]} -eq 0 ]]; then
    echo "[bus-bridge-gates] nothing ran"
    exit 3
fi
echo "[bus-bridge-gates] all bridge gates passed"
exit 0
