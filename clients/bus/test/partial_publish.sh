#!/usr/bin/env bash
# The example publish loop of every client against test/fake_node.py, which
# answers the first publish with a recorded node answer (test/answers), 500
# bus_partially_published with one state per record:
#   partial.split      stored, not_stored, stored (cause 503): the example sends
#                      only the not stored record again, so each record is
#                      stored once (PUBLISHED 3, then a read finds 3).
#   partial.uncertain  stored, uncertain, stored (cause 504): the example leaves
#                      the uncertain record to the caller (PUBLISHED 2,
#                      UNCERTAIN 1, exit 5) and sends nothing again (a read
#                      finds 3, not 4).
#   partial.dlq        stored, dlq, not_stored (cause 503): the record in the
#                      topic's DLQ is not sent again, only the not stored one
#                      (PUBLISHED 2, DLQ 1; the topic holds 2 records and
#                      __dlq.partial.dlq 1, not 2).
#   partial.dedup      stored, duplicate, not_stored (cause 429): the record the
#                      topic's idempotency key dropped as a duplicate is not
#                      sent again, only the not stored one (PUBLISHED 2,
#                      DUPLICATE 1; the topic holds 2 records, not 3).
# Builds the clients unless SKIP_BUILD=1; INTEROP_LANGS selects a subset.
set -u
cd "$(dirname "$0")/.."

LANGS=(${INTEROP_LANGS:-c cpp java csharp})
FAILED=0
pass() { echo "PASS  $*"; }
fail() { echo "FAIL  $*"; FAILED=$((FAILED + 1)); }

cli() {
  local lang="$1"
  shift
  case "$lang" in
    c) c/build/example "$@" ;;
    cpp) cpp/build/example "$@" ;;
    java) java -cp java/out/classes example.Example "$@" ;;
    csharp) dotnet csharp/Example/bin/Release/net8.0/Example.dll "$@" ;;
  esac
}

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  for lang in "${LANGS[@]}"; do
    case "$lang" in
      c) make -C c all >/dev/null ;;
      cpp) make -C cpp all >/dev/null ;;
      java) make -C java all >/dev/null ;;
      csharp) dotnet build csharp/Example -c Release --nologo -v q >/dev/null ;;
    esac || { echo "build of $lang failed" >&2; exit 2; }
  done
fi

PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
export TENTABUS_URL="http://127.0.0.1:$PORT" TENTABUS_KEY="tfk_fake" TENTABUS_ORG="acme"
export TENTABUS_INSTANCE="tentabus-0a1b2c3d"
python3 test/fake_node.py "$PORT" "$TENTABUS_KEY" "$TENTABUS_ORG" "$TENTABUS_INSTANCE" &
FAKE_PID=$!
trap 'kill "$FAKE_PID" 2>/dev/null' EXIT
for _ in $(seq 1 50); do
  python3 -c "import socket; socket.create_connection(('127.0.0.1', $PORT), 0.2)" 2>/dev/null && break
  sleep 0.1
done

# check <lang> <tag> <answer> <rc> <out> <topic count> <dlq count> <what>
check() {
  local lang="$1" tag="$2" answer="$3" want_rc="$4" want_out="$5" want_count="$6" want_dlq="$7" what="$8"
  local topic="partial.$answer" out rc read_out count dlq_out dlq
  out="$(TENTABUS_TOPIC="$topic" cli "$lang" publish --tag "$tag" --count 3 2>/dev/null)"
  rc=$?
  read_out="$(TENTABUS_TOPIC="$topic" cli "$lang" consume --tag "$tag" --group "g-$tag" --expect "$want_count" --timeout 5 2>/dev/null)"
  count="$(printf '%s\n' "$read_out" | sed -n 's/^COUNT //p')"
  dlq=0
  if [ "$want_dlq" != 0 ]; then
    dlq_out="$(TENTABUS_TOPIC="__dlq.$topic" cli "$lang" consume --tag "$tag" --group "g-$tag" --expect "$want_dlq" --timeout 5 2>/dev/null)"
    dlq="$(printf '%s\n' "$dlq_out" | sed -n 's/^COUNT //p')"
  fi
  if [ "$rc" = "$want_rc" ] && [ "$out" = "$want_out" ] && [ "$count" = "$want_count" ] && [ "$dlq" = "$want_dlq" ]; then
    pass "$lang $what"
  else
    fail "$lang $topic: rc=$rc out=$(printf '%s' "$out" | tr '\n' ' ') read=${count:-none} dlq=${dlq:-none}"
  fi
}

RUN="$(date +%s)"
for lang in "${LANGS[@]}"; do
  tag="partial-$RUN-$lang"
  check "$lang" "$tag" split 0 "PUBLISHED 3" 3 0 \
    "sent again only the records no node stored (stored once each)"
  check "$lang" "$tag" uncertain 5 $'PUBLISHED 2\nUNCERTAIN 1' 3 0 \
    "left the uncertain record to the caller (nothing sent twice)"
  check "$lang" "$tag" dlq 0 $'PUBLISHED 2\nDLQ 1' 2 1 \
    "did not send the record in the DLQ again (one copy)"
  check "$lang" "$tag" dedup 0 $'PUBLISHED 2\nDUPLICATE 1' 2 0 \
    "did not send the duplicate again (no second copy)"
done

if [ "$FAILED" -eq 0 ]; then
  echo "partial publish: all checks passed"
else
  echo "partial publish: $FAILED check(s) failed"
  exit 1
fi
