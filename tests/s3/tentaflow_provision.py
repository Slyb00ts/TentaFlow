"""Provisioning of the S3 gates against the TentaFlow binary (S3_SERVER=tentaflow).

Talks to the node's binary API (`wss://<api>/ws/api`, CBOR envelopes) exactly
like the dashboard does, so the gates exercise the same handlers an operator
uses:
  1. first login admin/admin, forced password change, login again;
  2. install an instance of the native app `s3` and enable it;
  3. node settings (volume, TLS and plain listeners, certificate, durability):
     the instance starts its listeners;
  4. one service key per gate role (MAIN, ALT, ... may create buckets), one
     disabled key (G5 disabled-key), and a person's key of the admin
     (S3_PERSON_*: owner decision P18 lets only people remove a legal hold);
  5. buckets `warehouse` and `landing` owned by MAIN with read+write ACL
     grants for the lakehouse keys (G3), as an operator would set them up;
  6. bucket `g5-quota` owned by MAIN with a 1 MiB quota (G5 quota);
  7. instance security (S3-6): "Blokuj dostęp publiczny" off (ceph/s3-tests
     and G5 set policies for everyone; `--pab on` keeps the installation
     default), STS on; the settings, the instance keys and a bucket's
     security read back through the same API;
  8. writes the S3_* variables as an env file (with the policy principal
     name of each key, `arn:aws:iam::<org>:key/<access key>`, and the
     scratch node's admin password for the G5 cases that use the node API).

The module also serves those G5 cases (tests/s3/g5/negative.py imports `Ws`
and `login`); in a container the schema version comes from
S3_TF_SCHEMA_VERSION, since the protocol sources are not there.

Standard library only (a minimal CBOR codec and WebSocket client), so it runs
with the host's python3 next to the node. Secrets go only to the env file
(mode 0600), never to stdout.

Usage: tentaflow_provision.py --api 127.0.0.1:19310 --env-out FILE
       --volume DIR --bind HOST:PORT --plain-bind HOST:PORT
       --cert PEM --key PEM --durability strict|relaxed --region us-east-1
"""
import argparse
import base64
import os
import re
import secrets
import socket
import ssl
import struct
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
ROLES = ["MAIN", "ALT", "TENANT", "IAM", "LK", "TRINO", "SPARK", "PY"]
# Organization of the scratch node (services::org::DEFAULT_ORG_ID).
ORG = "org-default"
LAKEHOUSE_ROLES = ["LK", "TRINO", "SPARK", "PY"]


def schema_version():
    if os.environ.get("S3_TF_SCHEMA_VERSION"):
        return int(os.environ["S3_TF_SCHEMA_VERSION"])
    src = open(os.path.join(ROOT, "tentaflow-protocol/src/envelope.rs"), encoding="utf-8").read()
    return int(re.search(r"pub const SCHEMA_VERSION: u16 = (\d+);", src).group(1))


# ---- CBOR (RFC 8949): the subset serde/ciborium produces -------------------
def _head(major, n):
    if n < 24:
        return bytes([major << 5 | n])
    for ai, fmt in ((24, ">B"), (25, ">H"), (26, ">I"), (27, ">Q")):
        if n < 1 << (8 * struct.calcsize(fmt)):
            return bytes([major << 5 | ai]) + struct.pack(fmt, n)
    raise ValueError("integer too large")


def cbor_enc(v):
    if v is None:
        return b"\xf6"
    if v is True:
        return b"\xf5"
    if v is False:
        return b"\xf4"
    if isinstance(v, int):
        return _head(0, v) if v >= 0 else _head(1, -1 - v)
    if isinstance(v, bytes):
        return _head(2, len(v)) + v
    if isinstance(v, str):
        b = v.encode()
        return _head(3, len(b)) + b
    if isinstance(v, (list, tuple)):
        return _head(4, len(v)) + b"".join(cbor_enc(x) for x in v)
    if isinstance(v, dict):
        return _head(5, len(v)) + b"".join(cbor_enc(k) + cbor_enc(x) for k, x in v.items())
    raise TypeError(type(v))


def cbor_dec(b, i=0):
    ib = b[i]
    major, ai = ib >> 5, ib & 31
    i += 1
    if major == 7:
        if ai == 20:
            return False, i
        if ai == 21:
            return True, i
        if ai in (22, 23):
            return None, i
        if ai == 25:
            return struct.unpack(">e", b[i:i + 2])[0], i + 2
        if ai == 26:
            return struct.unpack(">f", b[i:i + 4])[0], i + 4
        if ai == 27:
            return struct.unpack(">d", b[i:i + 8])[0], i + 8
        raise ValueError(f"cbor simple {ai}")
    if ai < 24:
        n = ai
    elif ai in (24, 25, 26, 27):
        size = 1 << (ai - 24)
        n = int.from_bytes(b[i:i + size], "big")
        i += size
    elif ai == 31:
        n = None
    else:
        raise ValueError(f"cbor additional info {ai}")
    if major == 0:
        return n, i
    if major == 1:
        return -1 - n, i
    if major in (2, 3):
        if n is None:
            chunks = []
            while b[i] != 0xFF:
                c, i = cbor_dec(b, i)
                chunks.append(c)
            i += 1
            return (b"" if major == 2 else "").join(chunks), i
        raw = bytes(b[i:i + n])
        return (raw if major == 2 else raw.decode()), i + n
    if major == 4:
        out = []
        while (n is None and b[i] != 0xFF) or (n is not None and len(out) < n):
            x, i = cbor_dec(b, i)
            out.append(x)
        return out, i + (1 if n is None else 0)
    if major == 5:
        out = {}
        while (n is None and b[i] != 0xFF) or (n is not None and len(out) < n):
            k, i = cbor_dec(b, i)
            x, i = cbor_dec(b, i)
            out[k if not isinstance(k, list) else tuple(k)] = x
        return out, i + (1 if n is None else 0)
    if major == 6:
        return cbor_dec(b, i)
    raise ValueError(f"cbor major {major}")


# ---- WebSocket client (RFC 6455, client side, binary frames) ---------------
class Ws:
    def __init__(self, host, port, token=None):
        ctx = ssl.create_default_context()
        # The scratch node serves its own per-installation certificate; the
        # connection stays on the loopback interface of the gate host.
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        self.s = ctx.wrap_socket(socket.create_connection((host, port), timeout=60), server_hostname=host)
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        lines = [
            "GET /ws/api HTTP/1.1", f"Host: {host}:{port}", "Upgrade: websocket",
            "Connection: Upgrade", f"Sec-WebSocket-Key: {key}", "Sec-WebSocket-Version: 13",
        ]
        if token:
            lines.append(f"Sec-WebSocket-Protocol: bearer.{token}")
        self.s.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        head = b""
        while b"\r\n\r\n" not in head:
            chunk = self.s.recv(4096)
            if not chunk:
                raise RuntimeError("connection closed during the WebSocket upgrade")
            head += chunk
        head, self.buf = head.split(b"\r\n\r\n", 1)
        status = head.split(b"\r\n", 1)[0]
        if b" 101 " not in status:
            raise RuntimeError(f"WebSocket upgrade refused: {status.decode(errors='replace')}")
        self.corr = 0
        self.seq = 0
        self.version = schema_version()
        self.call_raw("MetaSchemaVersionCheck", {"client_version": self.version}, kind=0xF001)

    def _read(self, n):
        while len(self.buf) < n:
            chunk = self.s.recv(65536)
            if not chunk:
                raise RuntimeError("connection closed")
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def _send_frame(self, opcode, payload):
        mask = secrets.token_bytes(4)
        n = len(payload)
        if n < 126:
            hdr = bytes([0x80 | opcode, 0x80 | n])
        elif n < 1 << 16:
            hdr = bytes([0x80 | opcode, 0x80 | 126]) + struct.pack(">H", n)
        else:
            hdr = bytes([0x80 | opcode, 0x80 | 127]) + struct.pack(">Q", n)
        self.s.sendall(hdr + mask + bytes(p ^ mask[i % 4] for i, p in enumerate(payload)))

    def _recv_message(self):
        data = b""
        while True:
            b0, b1 = self._read(2)
            n = b1 & 0x7F
            if n == 126:
                n = struct.unpack(">H", self._read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self._read(8))[0]
            mask = self._read(4) if b1 & 0x80 else None
            payload = self._read(n)
            if mask:
                payload = bytes(p ^ mask[i % 4] for i, p in enumerate(payload))
            opcode = b0 & 0x0F
            if opcode == 0x9:
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:
                continue
            if opcode == 0x8:
                raise RuntimeError(f"server closed the WebSocket: {payload[2:].decode(errors='replace')}")
            data += payload
            if b0 & 0x80:
                return data

    def call_raw(self, variant, fields, kind=0x0001):
        self.corr += 1
        self.seq += 1
        # A variant without fields is its bare name.
        body = cbor_enc(variant if fields is None else {variant: fields})
        env = {
            "schema_version": self.version, "correlation_id": self.corr, "sequence": self.seq,
            "message_kind": kind, "flags": 0, "routing": "Direct",
            "forwarded_session_claim": None, "body": body,
        }
        self._send_frame(0x2, cbor_enc(env))
        deadline = time.time() + 120
        while time.time() < deadline:
            env, _ = cbor_dec(self._recv_message())
            if env.get("correlation_id") != self.corr:
                continue  # heartbeats and pushed events
            reply, _ = cbor_dec(env["body"])
            if env.get("flags", 0) & 1 or (isinstance(reply, dict) and "Error" in reply):
                raise RuntimeError(f"{variant}: error {reply}")
            return reply
        raise RuntimeError(f"{variant}: no reply within 120 s")

    def call(self, variant, fields):
        reply = self.call_raw(variant, fields)
        if not isinstance(reply, dict) or len(reply) != 1:
            raise RuntimeError(f"{variant}: unexpected reply {reply!r}")
        return next(iter(reply.values()))

    def s3(self, variant, fields):
        reply = self.call_raw("S3Body", {variant: fields})
        inner = reply.get("S3Body") if isinstance(reply, dict) else None
        if not isinstance(inner, dict) or len(inner) != 1:
            raise RuntimeError(f"S3 {variant}: unexpected reply {reply!r}")
        return next(iter(inner.values()))

    def close(self):
        try:
            self._send_frame(0x8, struct.pack(">H", 1000))
        finally:
            self.s.close()


def login(host, port, user, password):
    ws = Ws(host, port)
    try:
        r = ws.call("AuthLoginRequestBody", {"username": user, "password": password})
    finally:
        ws.close()
    return r["jwt"], r["must_change_password"]


def wait_api(host, port, seconds=180):
    deadline = time.time() + seconds
    last = None
    while time.time() < deadline:
        try:
            Ws(host, port).close()
            return
        except Exception as e:  # noqa: BLE001 - any failure means "not up yet"
            last = e
            time.sleep(1)
    raise RuntimeError(f"node API {host}:{port} not reachable: {last}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--api", required=True)
    ap.add_argument("--env-out", required=True)
    ap.add_argument("--volume", required=True)
    ap.add_argument("--bind", required=True)
    ap.add_argument("--plain-bind", default="")
    ap.add_argument("--cert", required=True)
    ap.add_argument("--key", required=True)
    ap.add_argument("--durability", default="strict")
    ap.add_argument("--region", default="us-east-1")
    ap.add_argument("--pab", choices=("on", "off"), default="off")
    a = ap.parse_args()
    host, port = a.api.rsplit(":", 1)
    port = int(port)

    wait_api(host, port)
    password = "gates-" + secrets.token_hex(12)
    jwt, must_change = login(host, port, "admin", "admin")
    if must_change:
        ws = Ws(host, port, jwt)
        ws.call_raw("AuthPasswordChangeRequest", {"current_password": "admin", "new_password": password})
        ws.close()
    jwt, must_change = login(host, port, "admin", password)
    if must_change:
        raise RuntimeError("password change did not clear must_change_password")
    ws = Ws(host, port, jwt)

    r = ws.call("AddonInstanceBody", {"ReqInstall": {
        "package_id": "s3", "version": "1.0.0", "display_name": "Gates", "config": []}})
    r = r.get("ResInstall") if isinstance(r, dict) else None
    if not r or not r.get("ok"):
        raise RuntimeError(f"install: {r}")
    inst = r["addon_id"]
    r = ws.call("AddonToggleRequestBody", {"addon_id": inst, "enabled": True})
    if not r.get("ok"):
        raise RuntimeError(f"enable: {r}")
    print(f"instance {inst} installed and enabled")

    r = ws.s3("NodeSettingsSetRequest", {"instance_id": inst, "settings": {
        "volume_path": a.volume, "bind": a.bind, "plain_bind": a.plain_bind or None,
        "region": a.region, "tls_cert_path": a.cert, "tls_key_path": a.key,
        "durability": a.durability, "access_log_retention_days": 30}})
    if not r["running"]:
        raise RuntimeError(f"instance not running after the settings: {r.get('error')}")
    print(f"listeners up on {a.bind} and {a.plain_bind or '-'}")

    env = {"S3_TF_INSTANCE": inst, "S3_TF_ADMIN_PASSWORD": password,
           "S3_TF_SCHEMA_VERSION": str(schema_version())}
    keys = {}
    for role in ROLES:
        r = ws.s3("KeyCreateRequest", {"instance_id": inst, "spec": {
            "kind": "service", "name": f"gates-{role.lower()}", "project_id": None,
            "scope": {"buckets": [], "prefixes": [], "actions": [], "create_buckets": True},
            "expires_at_ms": None}})
        keys[role] = r["key"]["access_key_id"]
        env[f"S3_{role}_AK"] = keys[role]
        # Canonical owner id the server reports for this key (s3-tests checks it).
        env[f"S3_{role}_OWNER"] = r["key"]["subject"]
        env[f"S3_{role}_SK"] = r["secret"]
        env[f"S3_{role}_ARN"] = f"arn:aws:iam::{ORG}:key/{keys[role]}"
    r = ws.s3("KeyCreateRequest", {"instance_id": inst, "spec": {
        "kind": "service", "name": "gates-disabled", "project_id": None,
        "scope": {"buckets": [], "prefixes": [], "actions": [], "create_buckets": True},
        "expires_at_ms": None}})
    env["S3_DISABLED_AK"] = r["key"]["access_key_id"]
    env["S3_DISABLED_SK"] = r["secret"]
    r = ws.s3("KeySetStatusRequest", {"instance_id": inst, "access_key_id": env["S3_DISABLED_AK"],
                                      "active": False})
    if r["key"]["status"] != "inactive":
        raise RuntimeError(f"disable key: {r}")
    # A person's key: the admin's own (`s3.admin` of the organization). Owner
    # decision P18: only people remove a legal hold, never a service key
    # such as MAIN (G2 awscli and mc, G5 object-lock and legal-hold-off).
    # It creates buckets too: the G2 mc lock bucket is a person's.
    r = ws.s3("KeyCreateRequest", {"instance_id": inst, "spec": {
        "kind": "user", "name": "gates-person", "project_id": None,
        "scope": {"buckets": [], "prefixes": [], "actions": [], "create_buckets": True},
        "expires_at_ms": None}})
    if r["key"]["kind"] != "user" or not r["key"]["subject"].startswith("user:"):
        raise RuntimeError(f"person key: {r['key']}")
    env["S3_PERSON_AK"] = r["key"]["access_key_id"]
    env["S3_PERSON_SK"] = r["secret"]
    env["S3_PERSON_ARN"] = f"arn:aws:iam::{ORG}:key/{env['S3_PERSON_AK']}"
    print(f"{len(ROLES)} service keys, one disabled key and the admin's own key created")

    for bucket in ("warehouse", "landing"):
        ws.s3("BucketCreateRequest", {"instance_id": inst, "name": bucket,
                                      "owner_access_key_id": keys["MAIN"]})
        for role in LAKEHOUSE_ROLES:
            for action in ("read", "write"):
                ws.s3("AclSetRequest", {"instance_id": inst, "bucket": bucket, "grant": {
                    "subject_type": "key", "subject_id": keys[role], "action": action,
                    "effect": "allow"}})
    print("buckets warehouse and landing (owner MAIN) with lakehouse grants")
    ws.s3("BucketCreateRequest", {"instance_id": inst, "name": "g5-quota",
                                  "owner_access_key_id": keys["MAIN"]})
    ws.s3("BucketQuotaSetRequest", {"instance_id": inst, "bucket": "g5-quota",
                                    "limits": {"bytes": 1 << 20, "objects": None},
                                    "project_id": None})
    print("bucket g5-quota (owner MAIN) with a 1 MiB quota")

    settings = {"block_public_access": a.pab == "on", "sts_enabled": True,
                "sts_max_session_secs": 43200}
    same = lambda got: {k: got.get(k) for k in settings} == settings  # noqa: E731
    r = ws.s3("SecuritySetRequest", {"instance_id": inst, "settings": settings})
    # The answer also carries the session cutoff (`sts_not_before_ms`, audit
    # W5), which only the server moves.
    if not same(r["settings"]):
        raise RuntimeError(f"security settings: {r}")
    r = ws.s3("SecurityGetRequest", {"instance_id": inst})
    if not same(r["settings"]):
        raise RuntimeError(f"security settings read back: {r['settings']}")
    r = ws.s3("BucketSecurityGetRequest", {"instance_id": inst, "bucket": "warehouse"})
    sec = r["security"]
    if sec["encryption"] != "default" or sec["policy"] is not None:
        raise RuntimeError(f"bucket security of warehouse: {sec}")
    print(f"instance security: public access block {a.pab}, STS on (gates); "
          f"warehouse encryption {sec['encryption']} (SSE-S3)")
    ws.close()

    fd = os.open(a.env_out, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        for k, v in env.items():
            f.write(f"{k}={v}\n")
    print(f"env written to {a.env_out}")


if __name__ == "__main__":
    try:
        main()
    except Exception as e:  # noqa: BLE001
        print(f"PROVISION FAILED: {e}", file=sys.stderr)
        sys.exit(1)
