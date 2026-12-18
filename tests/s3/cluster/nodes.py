"""Real `tentaflow` nodes for the cluster stage (plan LH-01 stage S3-8).

A node is one process of the binary under test with its own home, database,
identity and ports on this host. It is driven like an operator drives it,
through its binary API (tests/s3/tentaflow_provision.py), and paired with the
others by the invite PIN of the dashboard. mDNS, DHT and the relay are off, so
the scratch nodes see only one another.

Also here: a small SigV4 client over plain sockets, so a test can stop in the
middle of a body and choose the address it calls from.

Standard library only.
"""
import datetime
import hashlib
import hmac
import http.client
import os
import re
import secrets
import signal
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.parse

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from tentaflow_provision import Ws, login, wait_api  # noqa: E402


def wait_for(what, check, seconds=120, every=0.5):
    """The first true value of `check`, or an error naming `what`."""
    deadline = time.time() + seconds
    last = None
    while time.time() < deadline:
        try:
            value = check()
            if value:
                return value
        except Exception as e:  # noqa: BLE001 - not there yet
            last = e
        time.sleep(every)
    raise RuntimeError(f"{what}: not within {seconds} s (last error: {last})")


# Accounts are replicated, so the nodes of a mesh have one administrator with
# one password; with one each, the last change would lock out the others.
PASSWORD = "cluster-" + secrets.token_hex(12)


class Node:
    def __init__(self, binary, root, name, port, host="127.0.0.1", wrap=()):
        """`wrap`: a command the node runs under (`taskset -c ...`)."""
        self.bin, self.name, self.host, self.port, self.wrap = binary, name, host, port, wrap
        self.api_port, self.s3_port, self.plain_port = port, port + 1, port + 2
        self.home = os.path.join(root, name)
        self.volume = os.path.join(root, f"{name}-vol")
        self.log = os.path.join(root, f"{name}.log")
        self.proc, self.ws, self.node_id = None, None, None
        os.makedirs(self.home)
        os.makedirs(self.volume, exist_ok=True)
        self.config = os.path.join(self.home, "config.toml")
        subprocess.run([binary, "init-config", "--output", self.config], check=True,
                       stdout=subprocess.DEVNULL, env=self._env())
        text = open(self.config).read()
        head, mesh = text.split("[mesh]\n", 1)
        for key, value in (("enabled", "true"), ("mdns_enabled", "false"), ("dht_enabled", "false")):
            mesh, n = re.subn(rf"(?m)^{key} = .*$", f"{key} = {value}", mesh, count=1)
            if n != 1:
                raise RuntimeError(f"no {key} in [mesh] of the default configuration")
        open(self.config, "w").write(f"{head}[mesh]\n{mesh}")

    def _env(self):
        env = {k: v for k, v in os.environ.items() if not k.startswith("TENTAFLOW")}
        env.update(HOME=self.home, RUST_LOG=os.environ.get("RUST_LOG", "info"))
        return env

    def prepare(self):
        """The first start, without the mesh, makes the node's database; the
        relay it would register with is replaced there (the database wins
        over config.toml) before the node ever joins a mesh."""
        self.start("--no-mesh", first=True)
        self.stop()
        conn = sqlite3.connect(os.path.join(self.home, "data/tentaflow.db"))
        with conn:
            n = conn.execute("UPDATE settings SET value = 'http://127.0.0.1:9/' "
                             "WHERE key = 'mesh.iroh_relay_url'").rowcount
        conn.close()
        if n != 1:
            raise RuntimeError("no relay setting in the node's database")

    def start(self, *extra, first=False):
        out = open(self.log, "ab")
        self.proc = subprocess.Popen(
            [*self.wrap, self.bin, "--home", self.home, "--config", self.config, "--port", str(self.api_port),
             *extra],
            cwd=self.home, env=self._env(), stdout=out, stderr=subprocess.STDOUT,
            start_new_session=True)
        wait_api(self.host, self.api_port)
        if first:
            jwt, _ = login(self.host, self.api_port, "admin", "admin")
            ws = Ws(self.host, self.api_port, jwt)
            ws.call_raw("AuthPasswordChangeRequest",
                        {"current_password": "admin", "new_password": PASSWORD})
            ws.close()
        self._login()

    def _login(self):
        jwt, _ = login(self.host, self.api_port, "admin", PASSWORD)
        self.ws = Ws(self.host, self.api_port, jwt)

    def kill(self):
        """SIGKILL, like a power cut of the process."""
        os.kill(self.proc.pid, signal.SIGKILL)
        self.proc.wait()
        self.proc, self.ws = None, None

    def stop(self):
        if self.proc is None:
            return
        self.proc.terminate()
        try:
            self.proc.wait(60)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        self.proc, self.ws = None, None

    def _ask(self, how, variant, fields):
        """The node closes a console session that was idle while a scenario
        worked with the others; the question then goes over a new one."""
        try:
            return getattr(self.ws, how)(variant, fields)
        except (OSError, RuntimeError) as e:
            if "connection closed" not in str(e) and not isinstance(e, OSError):
                raise
            self._login()
            return getattr(self.ws, how)(variant, fields)

    def s3(self, variant, fields):
        return self._ask("s3", variant, fields)

    def call(self, variant, fields):
        return self._ask("call", variant, fields)

    def identity(self):
        i = self.call("MeshIdentityRequest", None)
        self.node_id = i["node_id"]
        return i

    def settings(self):
        return {"volume_path": self.volume, "bind": f"{self.host}:{self.s3_port}",
                "plain_bind": f"{self.host}:{self.plain_port}", "region": "us-east-1",
                "tls_cert_path": None, "tls_key_path": None, "durability": "strict",
                "access_log_retention_days": 30}

    def query(self, sql, *args, db="data/tentaflow.db"):
        """A read of the node's own database, as an auditor would."""
        conn = sqlite3.connect(f"file:{os.path.join(self.home, db)}?mode=ro", uri=True, timeout=10)
        try:
            return conn.execute(sql, args).fetchall()
        finally:
            conn.close()

    def rows(self, table, where="1", *args):
        """Rows of a table, for `put_rows` on another node."""
        conn = sqlite3.connect(f"file:{os.path.join(self.home, 'data/tentaflow.db')}?mode=ro", uri=True, timeout=10)
        try:
            cur = conn.execute(f"SELECT * FROM {table} WHERE {where}", args)
            return table, [c[0] for c in cur.description], cur.fetchall()
        finally:
            conn.close()

    def execute(self, sql, *args, rows=None):
        """Changes the database of this node, which is stopped: what somebody
        who owns the machine can do to it."""
        if self.proc:
            raise RuntimeError(f"{self.name} is running")
        conn = sqlite3.connect(os.path.join(self.home, "data/tentaflow.db"), timeout=10)
        with conn:
            conn.executemany(sql, [args] if rows is None else rows)
        conn.close()

    def put_rows(self, *tables):
        """Writes what `rows` read on another node into this one."""
        for table, columns, rows in tables:
            self.execute(f"INSERT OR REPLACE INTO {table} ({', '.join(columns)}) "
                         f"VALUES ({', '.join('?' * len(columns))})", rows=rows)

    def access_log(self, instance):
        """Path of the instance's access log, relative to the home."""
        for base, _, files in os.walk(self.home):
            if "access_log.db" in files and instance in base:
                return os.path.relpath(os.path.join(base, "access_log.db"), self.home)
        raise RuntimeError(f"{self.name}: no access log of {instance}")


def lan_address():
    """This host's own address: the pairing refuses the loopback. Asks the
    routing table only; nothing is sent."""
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect(("192.0.2.1", 9))
        return s.getsockname()[0]
    finally:
        s.close()


def pair(a, b):
    """`b` joins `a` with the invite PIN of `a`'s dashboard."""
    i = a.identity()
    b.identity()
    try:
        b.call("MeshPairingStartRequestBody", {
            "remote_address": i["node_id"], "pin_hint": i["invite_pin"],
            "remote_public_key": i["public_key"],
            "remote_addresses": [f"{lan_address()}:{a.port}"],
            "remote_relay_url": "", "remote_hostname": i["hostname"]})
    except RuntimeError as e:
        # On a host with several addresses the mesh may drop the first link
        # as soon as it is made (plan, open points outside S3-8). The nodes
        # are paired and connect again by themselves.
        if "pairing completed" not in str(e):
            raise

    def trusts(x, y):
        r = x.call("MeshTrustedListRequest", None)
        return any(t["node_id"] == y.node_id for t in r["trusted"])
    wait_for(f"{a.name} and {b.name} paired", lambda: trusts(a, b) and trusts(b, a))


class S3:
    """SigV4 over plain HTTP with an unsigned or streamed body."""

    def __init__(self, node, access_key, secret, source=None, host=None, port=None):
        self.host, self.port = host or node.host, port or node.plain_port
        self.ak, self.sk, self.source = access_key, secret, source

    def _headers(self, method, path, query, headers, payload_hash):
        now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        h = {"host": f"{self.host}:{self.port}", "x-amz-date": now,
             "x-amz-content-sha256": payload_hash}
        h.update({k.lower(): str(v) for k, v in (headers or {}).items()})
        names = ";".join(sorted(h))
        canonical_query = "&".join(
            f"{urllib.parse.quote(k, safe='-_.~')}={urllib.parse.quote(str(v), safe='-_.~')}"
            for k, v in sorted((query or {}).items()))
        canonical = "\n".join([method, urllib.parse.quote(path, safe="/-_.~"), canonical_query,
                               "".join(f"{k}:{h[k].strip()}\n" for k in sorted(h)), names,
                               payload_hash])
        scope = f"{now[:8]}/us-east-1/s3/aws4_request"
        to_sign = "\n".join(["AWS4-HMAC-SHA256", now, scope,
                             hashlib.sha256(canonical.encode()).hexdigest()])
        key = ("AWS4" + self.sk).encode()
        for part in (now[:8], "us-east-1", "s3", "aws4_request"):
            key = hmac.new(key, part.encode(), hashlib.sha256).digest()
        sig = hmac.new(key, to_sign.encode(), hashlib.sha256).hexdigest()
        h["authorization"] = (f"AWS4-HMAC-SHA256 Credential={self.ak}/{scope}, "
                              f"SignedHeaders={names}, Signature={sig}")
        url = urllib.parse.quote(path, safe="/-_.~") + (f"?{canonical_query}" if canonical_query else "")
        return url, h

    def open(self, method, path, query=None, headers=None, length=None, timeout=120):
        """Sends the request head; the caller sends the body."""
        headers = dict(headers or {})
        if length is not None:
            headers["content-length"] = length
        url, h = self._headers(method, path, query, headers, "UNSIGNED-PAYLOAD")
        c = http.client.HTTPConnection(self.host, self.port, timeout=timeout,
                                       source_address=(self.source, 0) if self.source else None)
        c.putrequest(method, url, skip_host=True, skip_accept_encoding=True)
        for k, v in h.items():
            c.putheader(k, v)
        c.endheaders()
        return c

    def call(self, method, path, body=b"", query=None, headers=None, timeout=120):
        c = self.open(method, path, query, headers, len(body), timeout)
        try:
            if body:
                c.send(body)
            r = c.getresponse()
            return r.status, dict((k.lower(), v) for k, v in r.getheaders()), r.read()
        finally:
            c.close()
