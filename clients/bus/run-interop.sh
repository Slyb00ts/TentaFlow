#!/usr/bin/env bash
# Cross-language interop test of the TentaBus REST clients against a live node.
#
# Builds the C, C++, Java and C# clients; every client publishes its own tagged
# batch to TENTABUS_TOPIC, then every client reads the topic under its own fresh
# consumer group and must see all batches of all clients with exact contents.
# Clients read with commit=manual (their default) and commit what they processed;
# one more read per client uses commit=auto, and a re-read check proves that an
# uncommitted manual read returns the same records until they are committed.
# Each client also makes one request with a wrong key (expects 401/403).
#
# Required environment: TENTABUS_URL, TENTABUS_KEY, TENTABUS_ORG,
# TENTABUS_INSTANCE, TENTABUS_TOPIC.
# Optional: TENTABUS_GROUP     base of the consumer groups; with a general key it
#                              must be "k:<key uid>" (groups become
#                              "<base>.r<run>-<lang>"), default "interop"
#           TENTABUS_CREATE    any value: publish with create_if_missing
#           TENTABUS_INTEROP_REGISTRY=1  also register and cross-read a schema
#                              subject per client (key needs a bus_schema_registry
#                              read+write scope)
#           TENTABUS_CA_FILE   PEM file with the CA (or the self-signed certificate) of
#                              an HTTPS node; read by every example
#           TENTABUS_INSECURE=1  skip certificate verification (DEVELOPMENT ONLY)
#           INTEROP_LANGS      subset of "c cpp java csharp"
#           SKIP_BUILD=1       reuse earlier builds
#
# Records are matched by a per-run tag in the payload (a new group starts at the
# earliest offset, so older runs' records are skipped, not counted).
set -u
cd "$(dirname "$0")"

for v in TENTABUS_URL TENTABUS_KEY TENTABUS_ORG TENTABUS_INSTANCE TENTABUS_TOPIC; do
  if [ -z "${!v:-}" ]; then
    echo "missing environment variable $v" >&2
    exit 64
  fi
done

LANGS=(${INTEROP_LANGS:-c cpp java csharp})
PER_CLIENT=3
EXPECTED_TOTAL=$((PER_CLIENT * ${#LANGS[@]}))
RUN="$(date +%s)"
TAG="interop-$RUN"
GROUP_BASE="${TENTABUS_GROUP:-interop}"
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
  echo "== build"
  for lang in "${LANGS[@]}"; do
    case "$lang" in
      c) make -C c all >/dev/null ;;
      cpp) make -C cpp all >/dev/null ;;
      java) make -C java all >/dev/null ;;
      csharp) dotnet build csharp/Example -c Release --nologo -v q >/dev/null ;;
    esac || { echo "build of $lang failed" >&2; exit 2; }
    pass "build $lang"
  done
fi

# The payload every client publishes for (lang, seq); must match the examples.
TEXT=$'za\xc5\xbc\xc3\xb3\xc5\x82\xc4\x87 \\"q\\" \\\\ end'
expected_b64() {
  printf '{"tag":"%s","lang":"%s","seq":%d,"text":"%s"}' "$TAG" "$1" "$2" "$TEXT" | base64 | tr -d '\n'
}

echo "== publish (tag $TAG)"
for lang in "${LANGS[@]}"; do
  out="$(cli "$lang" publish --tag "$TAG" --count "$PER_CLIENT" 2>&1)"
  if [ "$out" = "PUBLISHED $PER_CLIENT" ]; then pass "$lang published $PER_CLIENT"; else fail "$lang publish: $out"; fi
done

echo "== consume (each client reads all $EXPECTED_TOTAL records)"
for reader in "${LANGS[@]}"; do
  group="$GROUP_BASE.r$RUN-$reader"
  out="$(cli "$reader" consume --tag "$TAG" --group "$group" --expect "$EXPECTED_TOTAL" --timeout 40 2>&1)"
  count="$(printf '%s\n' "$out" | sed -n 's/^COUNT //p')"
  if [ "$count" != "$EXPECTED_TOTAL" ]; then
    fail "$reader read ${count:-none} of $EXPECTED_TOTAL records: $(printf '%s' "$out" | tail -n 3 | tr '\n' ' ')"
    continue
  fi
  if printf '%s\n' "$out" | grep -Eq '^COMMITTED [0-9]+=[0-9]+'; then
    pass "$reader committed what it read (manual mode)"
  else
    fail "$reader printed no COMMITTED line in manual mode"
  fi
  for publisher in "${LANGS[@]}"; do
    ok=1
    for seq in $(seq 1 "$PER_CLIENT"); do
      line="REC key=$publisher-$seq hdr=$publisher payload_b64=$(expected_b64 "$publisher" "$seq")"
      if ! printf '%s\n' "$out" | grep -Fxq -- "$line"; then
        ok=0
        fail "$reader did not read $publisher record $seq intact"
      fi
    done
    [ "$ok" = 1 ] && pass "$reader read $publisher's batch"
  done
done

echo "== auto commit (the wire default, selected explicitly)"
for reader in "${LANGS[@]}"; do
  group="$GROUP_BASE.a$RUN-$reader"
  out="$(cli "$reader" consume --commit auto --tag "$TAG" --group "$group" --expect "$EXPECTED_TOTAL" --timeout 40 2>&1)"
  count="$(printf '%s\n' "$out" | sed -n 's/^COUNT //p')"
  if [ "$count" = "$EXPECTED_TOTAL" ] && ! printf '%s\n' "$out" | grep -q '^COMMITTED'; then
    pass "$reader read $EXPECTED_TOTAL records with commit=auto and committed nothing itself"
  else
    fail "$reader auto read: count ${count:-none}: $(printf '%s' "$out" | tail -n 3 | tr '\n' ' ')"
  fi
done

echo "== manual commit (an uncommitted read repeats, a commit moves the group on)"
for lang in "${LANGS[@]}"; do
  group="$GROUP_BASE.m$RUN-$lang"
  out="$(cli "$lang" reread --tag "$TAG" --group "$group" --timeout 40 2>&1)"
  read1="$(printf '%s\n' "$out" | sed -n 's/^READ1 //p')"
  read2="$(printf '%s\n' "$out" | sed -n 's/^READ2 //p')"
  same="$(printf '%s\n' "$out" | sed -n 's/^SAME //p')"
  overlap="$(printf '%s\n' "$out" | sed -n 's/^OVERLAP //p')"
  if [ "${read1:-0}" -ge 1 ] 2>/dev/null && [ "$read2" = "$read1" ] && [ "$same" = 1 ] \
     && [ "$overlap" = 0 ] && printf '%s\n' "$out" | grep -Eq '^COMMITTED [0-9]+=[0-9]+'; then
    pass "$lang: read $read1, same again without a commit, none repeated after it"
  else
    fail "$lang reread: $(printf '%s' "$out" | tr '\n' ' ')"
  fi
done

echo "== wrong key"
for lang in "${LANGS[@]}"; do
  out="$(cli "$lang" badkey 2>&1)"
  if printf '%s\n' "$out" | grep -Eq '^ERROR status=(401|403) code=[a-z_]+'; then
    pass "$lang bad key -> $(printf '%s' "$out" | cut -d' ' -f2,3)"
  else
    fail "$lang bad key: $out"
  fi
done

if [ "${TENTABUS_INTEROP_REGISTRY:-0}" = "1" ]; then
  echo "== schema registry"
  SCHEMA='{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}'
  SCHEMA_B64="$(printf '%s' "$SCHEMA" | base64 | tr -d '\n')"
  for lang in "${LANGS[@]}"; do
    out="$(cli "$lang" schema-register "interop-$lang" json_schema "$SCHEMA" 2>&1)"
    if printf '%s\n' "$out" | grep -Eq '^REGISTERED subject=interop-'"$lang"' version=[0-9]+ .* status=(200|201)$'; then
      pass "$lang registered interop-$lang"
    else
      fail "$lang register: $out"
    fi
  done
  for reader in "${LANGS[@]}"; do
    for publisher in "${LANGS[@]}"; do
      out="$(cli "$reader" schema-get "interop-$publisher" latest 2>&1)"
      if printf '%s\n' "$out" | grep -Fxq "TEXT_B64 $SCHEMA_B64"; then
        pass "$reader read schema of $publisher"
      else
        fail "$reader read schema of $publisher: $out"
      fi
    done
  done
fi

echo
if [ "$FAILED" -eq 0 ]; then
  echo "interop: all checks passed"
else
  echo "interop: $FAILED check(s) failed"
  exit 1
fi
