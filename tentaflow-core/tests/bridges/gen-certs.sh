#!/usr/bin/env bash
# =============================================================================
# File: tests/bridges/gen-certs.sh
# Purpose: generates the throw-away certificates the bridge gates use, into the
#          directory given as $1 (a temp dir; never commit what lands there).
#
#   ca.crt / ca.key                 the CA every good listener chains to
#   server.crt / server.key         valid server certificate (127.0.0.1, localhost)
#   client.crt / client.key         client certificate signed by ca (mTLS)
#   other-ca.crt                    a second CA nobody trusts at the broker
#   other-client.crt / .key         client certificate signed by other-ca
#   expired-server.crt / .key       signed by ca, validity ended in 2020
#   othername-server.crt / .key     signed by ca, valid, but for other.example only
#
# The private keys are written world readable on purpose: the broker runs as
# an unprivileged user inside its container and has to read them from a bind
# mount. They live in a temp dir and are removed with it.
# =============================================================================
set -euo pipefail

DIR="${1:?usage: gen-certs.sh <output-dir>}"
mkdir -p "$DIR"
DIR="$(cd "$DIR" && pwd)"
cd "$DIR"

mkdir -p ca-db
: > ca-db/index.txt
echo 1000 > ca-db/serial

cat > ca.cnf <<CNF
[ca]
default_ca = CA_default
[CA_default]
dir = $DIR/ca-db
database = \$dir/index.txt
new_certs_dir = \$dir
serial = \$dir/serial
default_md = sha256
policy = policy_any
unique_subject = no
copy_extensions = none
x509_extensions = leaf
[policy_any]
commonName = supplied
[leaf]
basicConstraints = CA:FALSE
subjectAltName = \$ENV::TF_SAN
extendedKeyUsage = \$ENV::TF_EKU
[ca_ext]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
subjectKeyIdentifier = hash
CNF

new_key() {
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$1" 2>/dev/null
}

# self-signed CA: name, common name
make_ca() {
    new_key "$1.key"
    openssl req -new -x509 -key "$1.key" -subj "/CN=$2" -days 3 \
        -addext "basicConstraints=critical,CA:TRUE" \
        -addext "keyUsage=critical,keyCertSign,cRLSign" \
        -out "$1.crt" 2>/dev/null
}

# leaf: name, ca name, common name, SAN, EKU, [startdate enddate]
issue() {
    local name="$1" ca="$2" cn="$3" san="$4" eku="$5"
    new_key "$name.key"
    openssl req -new -key "$name.key" -subj "/CN=$cn" -out "$name.csr" 2>/dev/null
    local dates=(-days 2)
    if [[ $# -ge 7 ]]; then
        dates=(-startdate "$6" -enddate "$7")
    fi
    TF_SAN="$san" TF_EKU="$eku" openssl ca -batch -config ca.cnf \
        -cert "$ca.crt" -keyfile "$ca.key" "${dates[@]}" \
        -in "$name.csr" -out "$name.crt" -notext 2>/dev/null
    rm -f "$name.csr"
}

make_ca ca "tf-bridge-test-ca"
make_ca other-ca "tf-bridge-other-ca"

SAN_LOCAL="DNS:localhost,DNS:mosquitto,IP:127.0.0.1"
issue server ca "tf-bridge-broker" "$SAN_LOCAL" serverAuth
issue client ca "tf-bridge-client" "DNS:tf-bridge-client" clientAuth
issue other-client other-ca "tf-bridge-intruder" "DNS:tf-bridge-intruder" clientAuth
issue expired-server ca "tf-bridge-broker" "$SAN_LOCAL" serverAuth 20200101000000Z 20200102000000Z
issue othername-server ca "tf-bridge-other" "DNS:other.example" serverAuth

rm -rf ca-db ca.cnf other-ca.key
# Private keys stay readable by their owner only: the broker container starts
# as root, which reads them before it drops privileges.
chmod 755 "$DIR"
chmod 644 ./*.crt
chmod 600 ./*.key
echo "certificates written to $DIR"
