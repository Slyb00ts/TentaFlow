#!/usr/bin/env bash
# The example publish loop of every client against test/fake_node.py, on a
# publish the node answers 500 bus_partially_published (cause 503):
#   partial.split      partition 0 stored, partition 1 not: the example sends
#                      only the record(s) of partition 1 again, so each record
#                      is stored once (PUBLISHED 3, then a read finds 3).
#   partial.uncertain  partition 1 stored but unconfirmed: the example leaves
#                      its records to the caller (PUBLISHED 1, UNCERTAIN 2,
#                      exit 5) and sends nothing again (a read finds 3, not 5).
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

RUN="$(date +%s)"
for lang in "${LANGS[@]}"; do
  tag="partial-$RUN-$lang"
  out="$(TENTABUS_TOPIC=partial.split cli "$lang" publish --tag "$tag" --count 3 2>/dev/null)"
  rc=$?
  read_out="$(TENTABUS_TOPIC=partial.split cli "$lang" consume --tag "$tag" --group "g-$tag" --expect 3 --timeout 5 2>/dev/null)"
  count="$(printf '%s\n' "$read_out" | sed -n 's/^COUNT //p')"
  if [ "$rc" = 0 ] && [ "$out" = "PUBLISHED 3" ] && [ "$count" = 3 ]; then
    pass "$lang sent again only the records no node stored (stored once each)"
  else
    fail "$lang partial.split: rc=$rc out=$(printf '%s' "$out" | tr '\n' ' ') read=${count:-none}"
  fi

  out="$(TENTABUS_TOPIC=partial.uncertain cli "$lang" publish --tag "$tag" --count 3 2>/dev/null)"
  rc=$?
  read_out="$(TENTABUS_TOPIC=partial.uncertain cli "$lang" consume --tag "$tag" --group "g-$tag" --expect 3 --timeout 5 2>/dev/null)"
  count="$(printf '%s\n' "$read_out" | sed -n 's/^COUNT //p')"
  if [ "$rc" = 5 ] && [ "$out" = $'PUBLISHED 1\nUNCERTAIN 2' ] && [ "$count" = 3 ]; then
    pass "$lang left the uncertain records to the caller (nothing sent twice)"
  else
    fail "$lang partial.uncertain: rc=$rc out=$(printf '%s' "$out" | tr '\n' ' ') read=${count:-none}"
  fi
done

if [ "$FAILED" -eq 0 ]; then
  echo "partial publish: all checks passed"
else
  echo "partial publish: $FAILED check(s) failed"
  exit 1
fi
