#!/usr/bin/env bash
# =============================================================================
# File: s3-gates.sh
# Purpose: S3 compatibility gates of tentaflow-s3 (SUM/lakehouse/
#          PLAN-LH01-TENTAFLOW-S3.md, sections 11.2 and 11.3):
#            G1  ceph/s3-tests subset with a ratchet list (tests/s3/s3tests-pass.txt)
#            G2  general clients: boto3, AWS CLI v2, rclone, s3cmd, mc
#            G3  lakehouse: PostgreSQL + Lakekeeper + Trino 484 + Spark 4.1
#                (Iceberg S3FileIO and S3A) + pyiceberg, scenario of plan section 17
#                steps 2-3 with cross reads
#            G4  warp (information only, no verdict; plan 8.3)
#            G5  negative cases (bad key, stale signature, expired presign, ...)
#            cluster  one instance on three tentaflow processes (stage S3-8)
#
#          Model: scripts/bus-bridge-gates.sh (PASS/FAIL/BLOCKED, counted
#          scenarios, logs). Every scenario a driver runs prints one line
#              RESULT <scenario-id> PASS|FAIL|BLOCKED [note]
#          and tests/s3/scenarios.txt lists every scenario expected per stage.
#          A listed scenario that printed no RESULT is a FAIL ("did not run").
#          A scenario listed there as `BLOCKED <wave>` needs a feature of a
#          later wave of the plan (versioning, retention, ACL, ...); it is
#          reported as BLOCKED with the wave and does not fail the run.
#
#          The server under test runs on the host; the clients run in
#          containers (tests/s3/compose.yaml) and reach it on the docker bridge
#          gateway address, so the same clients judge any server:
#            S3_SERVER=devserver  (default) tentaflow-s3 `examples/devserver`:
#                                 the engine with StaticPlatform, TLS and a
#                                 second plain-HTTP listener on the same engine.
#            S3_SERVER=tentaflow  the TentaFlow binary (S3-2): a scratch home under
#                                 LOG_DIR, the API on S3_TF_API_PORT, then
#                                 tests/s3/tentaflow_provision.py creates the S3
#                                 instance (native app), node settings, service
#                                 keys, buckets and ACL grants through the
#                                 node's binary API and exports the same S3_*
#                                 variables. Scenarios marked `ONLY tentaflow`
#                                 in scenarios.txt (core authorization) run only
#                                 here.
#            S3_SERVER=external   any endpoint (K3.5: SeaweedFS 4.58); needs
#                                 S3_ENDPOINT, S3_ENDPOINT_PLAIN (may be empty),
#                                 S3_CA_FILE and an env file S3_KEYS_FILE with
#                                 the S3_*_AK / S3_*_SK pairs.
#
# Examples:
#   ./scripts/s3-gates.sh                               # G1 G2 G5 (the CI set)
#   S3_STAGES="g1 g2 g3 g5" ./scripts/s3-gates.sh       # with the lakehouse (rig26)
#   S3_STAGES=g3 S3_G3_ROWS=1000000 ./scripts/s3-gates.sh
#   S3_STAGES=g4 S3_VOLUME=/dev/shm/tf-s3-vol S3_DURABILITY=relaxed ./scripts/s3-gates.sh
#   S3_GATES_UPDATE_RATCHET=1 S3_STAGES=g1 ./scripts/s3-gates.sh   # add new s3-tests passes
#   S3_PAB=on S3_STAGES=g5 ./scripts/s3-gates.sh        # G5 in the default configuration
#   S3_SERVER=tentaflow S3_STAGES=restore ./scripts/s3-gates.sh   # restore into a fresh node
#   S3_SERVER=tentaflow S3_STAGES=cluster ./scripts/s3-gates.sh   # three nodes, forwarding, a node outside the mesh
#
# Variables:
#   LOG_DIR                  logs and scratch data (default: a new temporary dir, kept)
#   S3_STAGES                default "g1 g2 g5"; "all" = "g1 g2 g3 g5"; `restore`
#                            (S3_SERVER=tentaflow, plan section 18.3) stops the
#                            first node, so it runs last
#   S3_SERVER                devserver (default) | tentaflow | external
#   S3_SERVER_BIN            prebuilt devserver or tentaflow binary (skips cargo build)
#   S3_GATES_PROFILE         cargo profile of the server build (default release-fast)
#   S3_GATES_JOBS            cargo -j of the tentaflow build (default 4)
#   S3_TF_API_PORT           API port of the scratch tentaflow node (default 19310)
#   S3_CLUSTER_PORT          first of the ports the nodes of the cluster stage
#                            use on 127.0.0.1 (default 19400)
#   S3_HOST                  address the server listens on and the clients use
#                            (default: gateway of the docker bridge network)
#   S3_PORT / S3_PLAIN_PORT  TLS and plain-HTTP ports (default 19300 / 19301)
#   S3_VOLUME                server volume (default $LOG_DIR/vol)
#   S3_DURABILITY            strict (default) | relaxed
#   S3_PAB                   off (default) | on: the instance switch "Blokuj dostęp
#                            publiczny". The gates turn it off so ceph/s3-tests can
#                            set policies for everyone; `on` is the installation
#                            default, for the G5 run in the default configuration
#                            (S3_PAB=on S3_STAGES=g5; G1 then fails by design)
#   S3_G2_BIG_MB             size of the AWS CLI multipart file (default 1024)
#   S3_G3_ROWS               rows of the G3 base table (default 10000000)
#   S3_G4_DURATION           warp duration per operation (default 15s)
#   TFS3_IVY_CACHE           Maven/Ivy cache of the Spark container (default ~/.cache/tf-s3-ivy)
#   S3_G1_SELECT             pytest -k expression for a partial G1 run (debugging;
#                            the ratchet verdict then covers only the selected tests)
#   S3_GATES_UPDATE_RATCHET  1 = after a full devserver G1 run without
#                            regressions, write the new pass list to
#                            tests/s3/s3tests-pass.txt (other runs never do)
#   S3_KEEP_STACK            1 = leave the server and the containers running
#   S3_GATES_LOCK_FILE       one run per host at a time (flock)
#
# Exit code: 0 no FAIL (BLOCKED scenarios of later waves are allowed),
# 1 at least one FAIL, 2 bad input (S3_PAB other than on/off), 3 blocked
# (no docker, other run holds the lock, stage BLOCKED as a whole).
# =============================================================================
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
GATES="$ROOT/tests/s3"
cd "$ROOT"

LOCK_FILE="${S3_GATES_LOCK_FILE:-${TMPDIR:-/tmp}/tf-s3-gates.lock}"
if command -v flock >/dev/null 2>&1; then
    exec 9>"$LOCK_FILE"
    if ! flock -n 9; then
        echo "[s3-gates] another run holds $LOCK_FILE (same containers and ports); not starting"
        exit 3
    fi
fi

export S3_PAB="${S3_PAB:-off}"
# Any other value would match no `@pab-` mode, so every mode-bound scenario
# would be skipped instead of judged.
case "$S3_PAB" in
    on | off) ;;
    *)
        echo "[s3-gates] S3_PAB must be 'on' or 'off', not '$S3_PAB'" >&2
        exit 2
        ;;
esac
LOG_DIR="${LOG_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/tf-s3-gates.XXXXXX")}"
mkdir -p "$LOG_DIR"
LOG_DIR="$(cd "$LOG_DIR" && pwd)"
S3_STAGES="${S3_STAGES:-g1 g2 g5}"
[[ "$S3_STAGES" == "all" ]] && S3_STAGES="g1 g2 g3 g5"
S3_SERVER="${S3_SERVER:-devserver}"
S3_GATES_PROFILE="${S3_GATES_PROFILE:-release-fast}"
S3_PORT="${S3_PORT:-19300}"
S3_PLAIN_PORT="${S3_PLAIN_PORT:-19301}"
S3_TF_API_PORT="${S3_TF_API_PORT:-19310}"
S3_CLUSTER_PORT="${S3_CLUSTER_PORT:-19400}"
S3_DURABILITY="${S3_DURABILITY:-strict}"
S3_KEEP_STACK="${S3_KEEP_STACK:-0}"
export S3_G2_BIG_MB="${S3_G2_BIG_MB:-1024}"
export S3_G3_ROWS="${S3_G3_ROWS:-10000000}"
export S3_REGION="${S3_REGION:-us-east-1}"
export TFS3_IVY_CACHE="${TFS3_IVY_CACHE:-$HOME/.cache/tf-s3-ivy}"
export TFS3_WORK="$LOG_DIR/work"
export TFS3_GATES="$GATES"
export S3_SERVER_KIND="$S3_SERVER"

declare -a GATE_NAMES=()
declare -a GATE_STATUS=()
FAIL=0
HARD_BLOCKED=0
SERVER_PID=""
TF_BIN=""

log() { echo "[s3-gates] $*"; }

record() {
    local name="$1" status="$2"
    GATE_NAMES+=("$name")
    GATE_STATUS+=("$status")
    case "$status" in
        PASS) echo "  PASS    $name" ;;
        FAIL) echo "  FAIL    $name"; FAIL=1 ;;
        BLOCKED*) echo "  $status $name" ;;
    esac
}

COMPOSE=(docker compose -f "$GATES/compose.yaml" --project-directory "$GATES")

cleanup() {
    if [[ "$S3_KEEP_STACK" == "1" ]]; then
        log "S3_KEEP_STACK=1: server pid ${SERVER_PID:-none} and containers left running"
        return
    fi
    if [[ -n "$SERVER_PID" ]] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null
        wait "$SERVER_PID" 2>/dev/null
    fi
    if command -v docker >/dev/null 2>&1; then
        "${COMPOSE[@]}" --profile lakehouse down -v --remove-orphans >"$LOG_DIR/compose-down.log" 2>&1 || true
    fi
    # Client containers run as root and leave root-owned files; remove them from a container.
    if [[ -d "$TFS3_WORK/data" ]] && command -v docker >/dev/null 2>&1; then
        docker run --rm -v "$TFS3_WORK/data:/d" python:3.13.18-slim sh -c 'rm -rf /d/* /d/.[!.]* 2>/dev/null' >/dev/null 2>&1 || true
    fi
    if [[ "$S3_SERVER" != "external" && -z "${S3_VOLUME_GIVEN:-}" ]]; then
        rm -rf "$LOG_DIR/vol"
    fi
    # The scratch node's home holds its master key and the env file holds the
    # key secrets: neither outlives the run.
    rm -rf "$LOG_DIR/tf-home" "$LOG_DIR/keys.env" "$LOG_DIR/tf-home-b" "$LOG_DIR/restore.env" \
        "$LOG_DIR/vol-restored"
}
trap cleanup EXIT

# ---- preflight --------------------------------------------------------------
if ! command -v docker >/dev/null 2>&1 || ! docker compose version >/dev/null 2>&1; then
    record "s3: docker compose" BLOCKED
    log "BLOCKED: no docker compose"
    exit 3
fi
for tool in openssl curl; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        record "s3: $tool on the host" BLOCKED
        exit 3
    fi
done

S3_HOST="${S3_HOST:-$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}' 2>/dev/null)}"
if [[ -z "$S3_HOST" ]]; then
    record "s3: docker bridge gateway address (set S3_HOST)" BLOCKED
    exit 3
fi

mkdir -p "$TFS3_WORK/certs" "$TFS3_WORK/data" "$TFS3_IVY_CACHE"
chmod 0777 "$TFS3_WORK/data" "$TFS3_IVY_CACHE" 2>/dev/null || true

rand() { openssl rand -hex "$1"; }

# ---- certificates (private CA, server certificate for S3_HOST) ---------------
make_certs() {
    # Python 3.13 verifies strictly (RFC 5280): CA with keyUsage, key identifiers.
    local d="$TFS3_WORK/certs"
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=tf-s3 gates CA" \
        -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
        -addext "subjectKeyIdentifier=hash" \
        -keyout "$d/ca.key" -out "$d/ca.pem" >/dev/null 2>&1 || return 1
    openssl req -newkey rsa:2048 -nodes -subj "/CN=$S3_HOST" \
        -keyout "$d/server.key" -out "$d/server.csr" >/dev/null 2>&1 || return 1
    cat >"$d/ext.cnf" <<EXT
subjectAltName=IP:$S3_HOST,IP:127.0.0.1,DNS:localhost
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
subjectKeyIdentifier=hash
authorityKeyIdentifier=keyid,issuer
EXT
    openssl x509 -req -in "$d/server.csr" -CA "$d/ca.pem" -CAkey "$d/ca.key" -CAcreateserial \
        -days 2 -extfile "$d/ext.cnf" -out "$d/server.pem" >/dev/null 2>&1 || return 1
    chmod 0644 "$d"/*.pem
}

# ---- server -----------------------------------------------------------------
wait_port() {
    local url="$1" i
    for i in $(seq 1 100); do
        # Any HTTP answer (403 for an anonymous request) means the listener is up.
        if curl -s -o /dev/null --cacert "$TFS3_WORK/certs/ca.pem" "$url/"; then
            return 0
        fi
        sleep 0.2
    done
    return 1
}

# Where cargo puts the build: CARGO_TARGET_DIR or the `target-dir` of
# .cargo/config.toml (target_shared), not always $ROOT/target.
cargo_target_dir() {
    (cd "$ROOT" && cargo metadata --format-version 1 --no-deps) |
        python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])'
}

start_devserver() {
    local bin="${S3_SERVER_BIN:-}"
    if [[ -z "$bin" ]]; then
        log "building devserver (profile $S3_GATES_PROFILE)"
        if ! cargo build -p tentaflow-s3 --example devserver --profile "$S3_GATES_PROFILE" \
            >"$LOG_DIR/build.log" 2>&1; then
            record "s3: build devserver" FAIL
            tail -n 30 "$LOG_DIR/build.log"
            return 1
        fi
        local target
        target="$(cargo_target_dir)" || return 1
        bin="$target/$S3_GATES_PROFILE/examples/devserver"
    fi
    make_certs || { record "s3: certificates" FAIL; return 1; }

    # One key per role; StaticPlatform makes every key its own owner.
    local role
    for role in MAIN ALT TENANT IAM LK TRINO SPARK PY; do
        export "S3_${role}_AK=tfs3$(echo "$role" | tr '[:upper:]' '[:lower:]')$(rand 4)"
        export "S3_${role}_SK=$(rand 20)"
    done
    local keys=()
    for role in MAIN ALT TENANT IAM LK TRINO SPARK PY; do
        local ak="S3_${role}_AK" sk="S3_${role}_SK"
        keys+=(--key "${!ak}:${!sk}")
        # Policy principal name of the key on StaticPlatform.
        export "S3_${role}_ARN=arn:aws:iam::${!ak}:root"
    done
    # A person's key (owner decision P18, removing legal holds): the
    # StaticPlatform has no people, MAIN stands in.
    export S3_PERSON_AK="$S3_MAIN_AK" S3_PERSON_SK="$S3_MAIN_SK" S3_PERSON_ARN="$S3_MAIN_ARN"
    local vol="${S3_VOLUME:-$LOG_DIR/vol}"
    [[ -n "${S3_VOLUME:-}" ]] && S3_VOLUME_GIVEN=1
    rm -rf "$vol" && mkdir -p "$vol"
    log "starting devserver on $S3_HOST:$S3_PORT (TLS) and :$S3_PLAIN_PORT (HTTP), volume $vol, $S3_DURABILITY"
    RUST_LOG="${RUST_LOG:-info}" "$bin" --volume "$vol" \
        --bind "$S3_HOST:$S3_PORT" --plain-bind "$S3_HOST:$S3_PLAIN_PORT" \
        --tls-cert "$TFS3_WORK/certs/server.pem" --tls-key "$TFS3_WORK/certs/server.key" \
        --durability "$S3_DURABILITY" "${keys[@]}" --bucket-quota g5-quota=1048576 \
        --block-public-access "$S3_PAB" --sts on \
        >"$LOG_DIR/server.log" 2>&1 &
    SERVER_PID=$!
    export S3_ENDPOINT="https://$S3_HOST:$S3_PORT"
    export S3_ENDPOINT_PLAIN="http://$S3_HOST:$S3_PLAIN_PORT"
    if ! wait_port "$S3_ENDPOINT" || ! wait_port "$S3_ENDPOINT_PLAIN"; then
        record "s3: devserver listening" FAIL
        tail -n 30 "$LOG_DIR/server.log"
        return 1
    fi
}

# The TentaFlow binary with a scratch home (own database, master key,
# certificates; HOME points there too, so nothing of a real node is touched),
# provisioned through the node's binary API (tests/s3/tentaflow_provision.py).
start_tentaflow() {
    local bin="${S3_SERVER_BIN:-}"
    if [[ -z "$bin" ]]; then
        log "building tentaflow (profile $S3_GATES_PROFILE)"
        if ! cargo build -p tentaflow --profile "$S3_GATES_PROFILE" -j "${S3_GATES_JOBS:-4}" \
            >"$LOG_DIR/build.log" 2>&1; then
            record "s3: build tentaflow" FAIL
            tail -n 30 "$LOG_DIR/build.log"
            return 1
        fi
        local target
        target="$(cargo_target_dir)" || return 1
        bin="$target/$S3_GATES_PROFILE/tentaflow"
    fi
    TF_BIN="$bin"
    make_certs || { record "s3: certificates" FAIL; return 1; }
    local home="$LOG_DIR/tf-home" vol="${S3_VOLUME:-$LOG_DIR/vol}"
    [[ -n "${S3_VOLUME:-}" ]] && S3_VOLUME_GIVEN=1
    rm -rf "$home" "$vol" && mkdir -p "$home" "$vol"
    log "starting tentaflow (home $home, API port $S3_TF_API_PORT)"
    (cd "$home" && HOME="$home" RUST_LOG="${RUST_LOG:-info}" exec "$bin" --home "$home" \
        --config "$home/config.toml" --port "$S3_TF_API_PORT" --no-mesh) >"$LOG_DIR/server.log" 2>&1 &
    SERVER_PID=$!
    if ! python3 "$GATES/tentaflow_provision.py" --api "127.0.0.1:$S3_TF_API_PORT" \
        --env-out "$LOG_DIR/keys.env" --volume "$vol" --bind "$S3_HOST:$S3_PORT" \
        --plain-bind "$S3_HOST:$S3_PLAIN_PORT" --cert "$TFS3_WORK/certs/server.pem" \
        --key "$TFS3_WORK/certs/server.key" --durability "$S3_DURABILITY" --region "$S3_REGION" \
        --pab "$S3_PAB" >"$LOG_DIR/provision.log" 2>&1; then
        record "s3: tentaflow instance, buckets and keys through the API" FAIL
        tail -n 30 "$LOG_DIR/provision.log"
        tail -n 30 "$LOG_DIR/server.log"
        return 1
    fi
    set -a
    # shellcheck disable=SC1091
    source "$LOG_DIR/keys.env"
    set +a
    # The node API for the G5 cases that change instance settings while they
    # run (STS off and on, the instance switch, key bundles); it listens on
    # every interface, so the client containers reach it on S3_HOST.
    export S3_TF_API="$S3_HOST:$S3_TF_API_PORT"
    export S3_ENDPOINT="https://$S3_HOST:$S3_PORT"
    export S3_ENDPOINT_PLAIN="http://$S3_HOST:$S3_PLAIN_PORT"
    if ! wait_port "$S3_ENDPOINT" || ! wait_port "$S3_ENDPOINT_PLAIN"; then
        record "s3: tentaflow S3 listeners" FAIL
        tail -n 30 "$LOG_DIR/server.log"
        return 1
    fi
}

start_server() {
    case "$S3_SERVER" in
        devserver) start_devserver ;;
        tentaflow) start_tentaflow ;;
        external)
            : "${S3_ENDPOINT:?S3_SERVER=external needs S3_ENDPOINT}"
            : "${S3_KEYS_FILE:?S3_SERVER=external needs S3_KEYS_FILE}"
            : "${S3_CA_FILE:?S3_SERVER=external needs S3_CA_FILE}"
            export S3_ENDPOINT_PLAIN="${S3_ENDPOINT_PLAIN:-}"
            set -a
            # shellcheck disable=SC1090
            source "$S3_KEYS_FILE"
            set +a
            cp "$S3_CA_FILE" "$TFS3_WORK/certs/ca.pem"
            ;;
        *)
            record "s3: unknown S3_SERVER '$S3_SERVER'" FAIL
            return 1
            ;;
    esac
}

# ---- scenario bookkeeping ---------------------------------------------------
# Runs one driver, keeps its log, records every RESULT line it printed.
run_driver() {
    local name="$1"
    shift
    local logfile="$LOG_DIR/${name//[^A-Za-z0-9_.-]/_}.log"
    log "running: $name"
    "$@" >"$logfile" 2>&1
    local rc=$?
    echo "$rc" >"$logfile.rc"
    grep -E '^RESULT ' "$logfile" >>"$LOG_DIR/results.txt" || true
    grep -E '^(RESULT|NOTE|METRIC) ' "$logfile" | sed 's/^/    /' || true
    if [[ $rc -ne 0 ]] && ! grep -qE '^RESULT ' "$logfile"; then
        echo "  --- tail of $logfile ---"
        tail -n 30 "$logfile" | sed 's/^/    /'
    fi
    echo "  log: $logfile"
}

# Compares the RESULT lines with tests/s3/scenarios.txt for one stage.
judge_stage() {
    local stage="$1" id status rest got pass=0 fail=0 blocked=0 missing=0
    while read -r sid sstatus rest; do
        [[ -z "$sid" || "$sid" == \#* ]] && continue
        [[ "$sid" == "$stage".* ]] || continue
        if [[ "$sstatus" == "BLOCKED" ]]; then
            record "$sid ($rest)" "BLOCKED ${rest%% *}"
            blocked=$((blocked + 1))
            continue
        fi
        if [[ "$sstatus" == "ONLY" ]]; then
            # Modes: `tentaflow`, `tentaflow@pab-on`, `@pab-off` (any server).
            local modes="${rest%% *}" mode ok=0
            for mode in ${modes//,/ }; do
                case "$mode" in
                    "$S3_SERVER" | "$S3_SERVER@pab-$S3_PAB" | "@pab-$S3_PAB") ok=1 ;;
                esac
            done
            if [[ $ok -eq 0 ]]; then
                # The driver skips a scenario outside its modes. A RESULT for
                # one means the driver and this list disagree: judged as a
                # FAIL, so a failure there is never hidden as "not this mode".
                got="$(grep -E "^RESULT $sid( |$)" "$LOG_DIR/results.txt" 2>/dev/null | tail -n 1)"
                if [[ -n "$got" ]]; then
                    record "$sid (ran outside its modes $modes: $(echo "$got" | cut -d' ' -f3-))" FAIL
                    fail=$((fail + 1))
                    continue
                fi
                record "$sid (only $modes: ${rest#* })" "BLOCKED $S3_SERVER@pab-$S3_PAB"
                blocked=$((blocked + 1))
                continue
            fi
        fi
        got="$(grep -E "^RESULT $sid( |$)" "$LOG_DIR/results.txt" 2>/dev/null | tail -n 1)"
        if [[ -z "$got" ]]; then
            record "$sid (did not run)" FAIL
            missing=$((missing + 1))
            continue
        fi
        status="$(echo "$got" | awk '{print $3}')"
        case "$status" in
            PASS) record "$sid" PASS; pass=$((pass + 1)) ;;
            BLOCKED) record "$sid ($(echo "$got" | cut -d' ' -f4-))" "BLOCKED"; blocked=$((blocked + 1)); HARD_BLOCKED=1 ;;
            *) record "$sid ($(echo "$got" | cut -d' ' -f4-))" FAIL; fail=$((fail + 1)) ;;
        esac
    done <"$GATES/scenarios.txt"
    # A RESULT for a scenario the list does not know is a bookkeeping error.
    if [[ -f "$LOG_DIR/results.txt" ]]; then
        while read -r _ id _; do
            [[ "$id" == "$stage".* ]] || continue
            if ! grep -qE "^$id( |$)" "$GATES/scenarios.txt"; then
                record "$id (not listed in tests/s3/scenarios.txt)" FAIL
                fail=$((fail + 1))
            fi
        done < <(grep -E "^RESULT $stage\." "$LOG_DIR/results.txt" | sort -u -k2,2)
    fi
    echo "  $stage scenarios: $pass passed, $fail failed, $missing did not run, $blocked blocked"
    echo "$stage $pass $fail $missing $blocked" >>"$LOG_DIR/stage-counts.txt"
}

compose_run() {
    "${COMPOSE[@]}" run --rm -T "$@"
}

# ---- stages -----------------------------------------------------------------
stage_g1() {
    # A list left by an earlier run never stands in for this one.
    rm -f "$TFS3_WORK/data/g1/ratchet-new.txt" 2>/dev/null || true
    run_driver "g1 s3-tests" compose_run -e S3_G1_SELECT="${S3_G1_SELECT:-}" \
        -e S3_GATES_UPDATE_RATCHET="${S3_GATES_UPDATE_RATCHET:-0}" py /gates/g1/run.sh
    cp -r "$TFS3_WORK/data/g1" "$LOG_DIR/g1" 2>/dev/null || true
    judge_stage g1
    if [[ "${S3_GATES_UPDATE_RATCHET:-0}" == "1" ]]; then
        # The shared list follows full devserver runs only (review S3-6-4):
        # a binary run judges it without the P4/P18 deselections, a partial
        # run did not run everything.
        if [[ "$S3_SERVER" != "devserver" || -n "${S3_G1_SELECT:-}" ]]; then
            log "ratchet NOT updated: only a full devserver run updates it"
        elif [[ ! -f "$TFS3_WORK/data/g1/ratchet-new.txt" ]]; then
            log "ratchet NOT updated: the run wrote no list"
        elif grep -qE '^RESULT g1\.ratchet PASS' "$LOG_DIR/results.txt"; then
            cp "$TFS3_WORK/data/g1/ratchet-new.txt" "$GATES/s3tests-pass.txt"
            log "ratchet updated: $(grep -vc '^#' "$GATES/s3tests-pass.txt") tests in tests/s3/s3tests-pass.txt"
        else
            log "ratchet NOT updated: the run has regressions"
        fi
    fi
}

stage_g2() {
    run_driver "g2 boto3" compose_run py /gates/g2/boto3.sh
    run_driver "g2 awscli" compose_run py /gates/g2/awscli.sh
    run_driver "g2 rclone" compose_run py /gates/g2/rclone.sh
    run_driver "g2 s3cmd" compose_run py /gates/g2/s3cmd.sh
    run_driver "g2 mc" compose_run py /gates/g2/mc.sh
    judge_stage g2
}

stage_g5() {
    run_driver "g5 negative" compose_run py -c "python3 /gates/g5/negative.py"
    judge_stage g5
}

stage_g3() {
    export TFS3_PG_PASSWORD="${TFS3_PG_PASSWORD:-$(rand 16)}"
    # Java truststore for Trino and Spark: the JDK's public roots (Spark
    # resolves its packages from Maven Central) plus the gate CA.
    rm -f "$TFS3_WORK/certs/truststore.jks"
    docker run --rm --user "$(id -u):$(id -g)" -v "$TFS3_WORK/certs:/certs" --entrypoint bash \
        apache/spark:4.1.4-scala2.13-java21-python3-ubuntu -c \
        'cp "$JAVA_HOME/lib/security/cacerts" /certs/truststore.jks && chmod u+w /certs/truststore.jks &&
         keytool -importcert -noprompt -alias tfs3 -file /certs/ca.pem \
             -keystore /certs/truststore.jks -storepass changeit' \
        >"$LOG_DIR/g3-truststore.log" 2>&1 || { record "g3: Java truststore" FAIL; return; }
    chmod 0644 "$TFS3_WORK/certs/truststore.jks"
    log "starting the lakehouse stack (postgres, lakekeeper, trino)"
    if ! "${COMPOSE[@]}" --profile lakehouse up -d --wait trino >"$LOG_DIR/g3-up.log" 2>&1; then
        record "g3: lakehouse stack up" FAIL
        tail -n 30 "$LOG_DIR/g3-up.log"
        "${COMPOSE[@]}" --profile lakehouse logs --no-color >"$LOG_DIR/g3-stack.log" 2>&1
        return
    fi
    run_driver "g3 lakehouse" bash "$GATES/g3/run.sh"
    "${COMPOSE[@]}" --profile lakehouse logs --no-color >"$LOG_DIR/g3-stack.log" 2>&1
    judge_stage g3
}

# Restore into a fresh node (plan section 18.3, owner decisions P12-P15):
# objects with legal hold, GOVERNANCE and COMPLIANCE, versions, multipart and
# SSE-C on the first node and its key bundle; the first node stops; its volume
# is copied with every file time set two days back (older than the sweeper's
# grace, as on a copy from a backup); a fresh node (new home, new instance)
# refuses the volume, claims it, registers its buckets again, imports the
# bundle and restarts; the objects read back, an open upload completes and
# the sweeper removed nothing but leftovers of uploads completed before.
stage_restore() {
    if [[ "$S3_SERVER" != "tentaflow" ]]; then
        judge_stage restore
        return
    fi
    # The server keeps the files of what was deleted or put together for 30 s.
    # Stopped sooner it would leave those of the stages before to the sweeper,
    # and the check below expects only those of this stage.
    sleep 32
    run_driver "restore seed" compose_run py -c "python3 /gates/restore/objects.py seed"
    if ! grep -qE '^RESULT restore\.seed PASS' "$LOG_DIR/results.txt"; then
        judge_stage restore
        return
    fi
    log "restore: stopping the first node"
    kill "$SERVER_PID" 2>/dev/null
    wait "$SERVER_PID" 2>/dev/null
    SERVER_PID=""
    local vol="${S3_VOLUME:-$LOG_DIR/vol}" copy="$LOG_DIR/vol-restored" home="$LOG_DIR/tf-home-b"
    rm -rf "$copy" "$home"
    cp -a "$vol" "$copy" || { record "restore: copy of the volume" FAIL; return; }
    local manifest="$TFS3_WORK/data/restore/manifest.json" intent_id
    intent_id=$(python3 -c 'import json, sys; m = json.load(open(sys.argv[1])); print(m["bucket_ids"][m["buckets"][0]])' \
        "$manifest") || { record "restore: bucket id of the locked bucket in the manifest" FAIL; return; }
    # Review S3-6-3 B4: the locked bucket carries the mark of a delete that
    # the first node began and a crash interrupted before its registration
    # went. On the second node the registry is empty; the bucket must stay
    # (no sweeper pass removes it) until an admin adopts it, which clears the
    # mark. The mark ages with the rest of the copy.
    mkdir -p "$copy/.tfs3/tombstones" && : >"$copy/.tfs3/tombstones/$intent_id.deleting" \
        || { record "restore: interrupted delete mark in the copy" FAIL; return; }
    python3 - "$copy" <<'PY'
import os, sys, time
old = time.time() - 2 * 86400
for d, dirs, files in os.walk(sys.argv[1]):
    for n in dirs + files:
        os.utime(os.path.join(d, n), (old, old), follow_symlinks=False)
PY
    # SQLite side files come and go with the connections; every other file
    # (data, bucket databases, uploads) must survive the restore.
    local listing='find . -type f ! -name "*-wal" ! -name "*-shm" ! -name "*-journal"'
    (cd "$copy" && eval "$listing" | LC_ALL=C sort) >"$LOG_DIR/restore-files-before.txt"
    # Exact paths that may go (review D8): the part files of the upload the
    # first node completed (left when it stopped within its 30 s delete
    # grace), and the interrupted delete mark, cleared by the adoption.
    python3 - "$copy" "$manifest" "$intent_id" >"$LOG_DIR/restore-files-may-go.txt" <<'PY'
import json, os, sys
copy, manifest, intent = sys.argv[1:4]
for up in json.load(open(manifest))["completed_uploads"]:
    d = os.path.join(".tfs3", "tmp", "mpu", intent, up)
    if os.path.isdir(os.path.join(copy, d)):
        for n in sorted(os.listdir(os.path.join(copy, d))):
            print("./" + os.path.join(d, n))
print(f"./.tfs3/tombstones/{intent}.deleting")
PY
    mkdir -p "$home"
    log "restore: starting a fresh node on a copy of the volume (home $home)"
    (cd "$home" && HOME="$home" RUST_LOG="${RUST_LOG:-info}" exec "$TF_BIN" --home "$home" \
        --config "$home/config.toml" --port "$S3_TF_API_PORT" --no-mesh) >"$LOG_DIR/server-b.log" 2>&1 &
    SERVER_PID=$!
    run_driver "restore node" python3 "$GATES/restore/node_b.py" --api "127.0.0.1:$S3_TF_API_PORT" \
        --env-out "$LOG_DIR/restore.env" --volume "$copy" --bind "$S3_HOST:$S3_PORT" \
        --plain-bind "$S3_HOST:$S3_PLAIN_PORT" --cert "$TFS3_WORK/certs/server.pem" \
        --key "$TFS3_WORK/certs/server.key" --work "$TFS3_WORK/data" \
        --log "$LOG_DIR/server-b.log" --intent-id "$intent_id"
    if [[ -f "$LOG_DIR/restore.env" ]] && wait_port "$S3_ENDPOINT"; then
        # Two sweeper passes have finished by now (node_b.py waits for the
        # "s3 sweeper pass finished" line of each start). The listing comes
        # before `verify`, which completes the pending upload and so
        # legitimately consumes its part files.
        (cd "$copy" && eval "$listing" | LC_ALL=C sort) >"$LOG_DIR/restore-files-after.txt"
        set -a
        # shellcheck disable=SC1091
        source "$LOG_DIR/restore.env"
        set +a
        run_driver "restore verify" compose_run -e S3_RESTORE_AK -e S3_RESTORE_SK py \
            -c "python3 /gates/restore/objects.py verify"
        # Parts of an upload completed on the first node stay on the copy when
        # that node stopped within its 30 s delete grace: interrupted writes
        # of a known bucket, which the sweeper removes (P12). Only the exact
        # paths listed before the start may go; any other file gone, or a
        # removal of data files or bucket trees, fails.
        python3 - "$LOG_DIR/restore-files-before.txt" "$LOG_DIR/restore-files-after.txt" \
            "$LOG_DIR/restore-files-may-go.txt" "$LOG_DIR/server-b.log" <<'PY' |
import re, sys


def lines(p):
    return set(line for line in open(p).read().splitlines() if line)


before, after, may_go = lines(sys.argv[1]), lines(sys.argv[2]), lines(sys.argv[3])
log = open(sys.argv[4], errors="replace").read()
parts = sorted(p for p in may_go if "/tmp/mpu/" in p)
gone = sorted(before - after)
bad = [p for p in gone if p not in may_go]
mark_kept = sorted(p for p in may_go - set(parts) if p in after)
removals = re.findall(r"data_files: (\d+), bucket_trees: (\d+)", log)
data = sum(int(d) + int(t) for d, t in removals)
passes = log.count("s3 sweeper pass finished")
failed = log.count("s3 sweeper failed")
if bad or data or mark_kept or len(parts) > 2 or passes < 2 or failed:
    print(f"RESULT restore.sweeper FAIL gone: {' '.join(bad[:5])} data files or trees removed: {data} "
          f"mark kept: {mark_kept} parts allowed: {len(parts)} passes: {passes} failed: {failed}")
else:
    print(f"RESULT restore.sweeper PASS {len(before) - len(gone)} of {len(before)} files of the copy "
          f"(two days old) kept over {passes} finished sweeper passes; gone only "
          f"{len(gone) - 1} of the {len(parts)} part file(s) of the upload completed on the first "
          f"node and the interrupted delete mark its adoption cleared; no data file, database "
          f"or part of the open upload")
PY
            tee -a "$LOG_DIR/results.txt"
    fi
    if grep -qE 'panicked at' "$LOG_DIR/server-b.log" 2>/dev/null; then
        record "restore: second node log without panics" FAIL
    fi
    judge_stage restore
}

# One instance on three nodes (plan section 9.3, stage S3-8): own processes,
# homes and ports, apart from the server the other stages use.
stage_cluster() {
    if [[ "$S3_SERVER" == "tentaflow" ]]; then
        run_driver "cluster" python3 "$GATES/cluster/run.py" --bin "$TF_BIN" \
            --work "$LOG_DIR/cluster" --base-port "$S3_CLUSTER_PORT"
    fi
    judge_stage cluster
}

stage_g4() {
    # Information only (owner decision 15.12: no durable 500 MB/s verdict on rig26).
    run_driver "g4 warp" bash "$GATES/g4/run.sh"
}

echo "=========================================================================="
echo " tentaflow-s3 gates - server=$S3_SERVER stages=$S3_STAGES public access block=$S3_PAB"
echo " logs: $LOG_DIR"
echo "=========================================================================="

: >"$LOG_DIR/results.txt"
if ! "${COMPOSE[@]}" build py >"$LOG_DIR/build-clients.log" 2>&1; then
    record "s3: client image (tests/s3/py)" FAIL
    tail -n 30 "$LOG_DIR/build-clients.log"
elif start_server; then
    for stage in $S3_STAGES; do
        case "$stage" in
            g1) stage_g1 ;;
            g2) stage_g2 ;;
            g3) stage_g3 ;;
            g4) stage_g4 ;;
            g5) stage_g5 ;;
            restore) stage_restore ;;
            cluster) stage_cluster ;;
            *) record "s3: unknown stage '$stage'" FAIL ;;
        esac
    done
    if [[ -n "$SERVER_PID" ]] && ! kill -0 "$SERVER_PID" 2>/dev/null; then
        record "s3: server still running after the stages" FAIL
    fi
    if grep -qE 'panicked at' "$LOG_DIR/server.log" 2>/dev/null; then
        record "s3: server log without panics" FAIL
    fi
fi

echo ""
echo "=========================================================================="
echo " Summary"
echo "=========================================================================="
printf "  %-12s  %s\n" "STATUS" "SCENARIO"
for i in "${!GATE_NAMES[@]}"; do
    printf "  %-12s  %s\n" "${GATE_STATUS[$i]}" "${GATE_NAMES[$i]}"
done
if [[ -f "$LOG_DIR/stage-counts.txt" ]]; then
    echo ""
    while read -r st p f m b; do
        echo "  $st: $p passed, $f failed, $m did not run, $b blocked"
    done <"$LOG_DIR/stage-counts.txt"
fi
echo "  logs: $LOG_DIR"

if [[ $FAIL -ne 0 ]]; then
    echo "[s3-gates] AT LEAST ONE SCENARIO FAILED"
    exit 1
fi
if [[ $HARD_BLOCKED -ne 0 ]]; then
    echo "[s3-gates] blocked (see BLOCKED lines without a wave); this is not a pass"
    exit 3
fi
if [[ ${#GATE_NAMES[@]} -eq 0 ]]; then
    echo "[s3-gates] nothing ran"
    exit 3
fi
echo "[s3-gates] no failures (BLOCKED lines name the wave that brings the feature)"
exit 0
