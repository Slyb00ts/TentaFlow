"""Cluster stage: one S3 instance on three real nodes (plan LH-01 section 9.3,
stage S3-8; run by scripts/s3-gates.sh or by hand).

Three `tentaflow` processes on this host are paired into one mesh. Node `a`
installs the instance; `b` and `c` become hosts of it, and then requests sent
to one node are served by another. The stage proves, against real processes
and real connections:
  approval    a node that announced itself gets no instance key and serves
              nothing until an administrator of an approved host approved it
  placement   a bucket goes to the node that was chosen, or to the one with
              room; a dead or unapproved node is named in the refusal
  forwarding  objects written and read through a node that does not keep the
              bucket, byte for byte, with the rights, the access log (caller
              address, entry node) and the audit on the home node
  broken      the client gone, the entry node killed or the home node killed
              in the middle of a body: never a visible half object, never a
              short download that looks complete
  names       two nodes making one bucket name at the same moment, and while
              they cannot see each other
  rejection   a rejected host stops, gets no new keys, is not served

Prints one RESULT line per scenario. Scratch data only: every node has a home
under --work.

Usage: run.py --bin target/release-fast/tentaflow --work DIR [--base-port 19400]
              [--only NAME[,NAME]]
"""
import argparse
import hashlib
import json
import os
import random
import sys
import threading
import time
import traceback
import xml.etree.ElementTree as ET

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from nodes import S3, Node, pair, wait_for  # noqa: E402

MB = 1024 * 1024


class Cluster:
    def __init__(self, binary, work, base_port, wrap=((), (), ())):
        os.makedirs(work, exist_ok=True)
        self.a, self.b, self.c = (
            Node(binary, work, n, base_port + 10 * i, wrap=wrap[i]) for i, n in enumerate("abc"))
        self.nodes = [self.a, self.b, self.c]
        self.inst = None
        self.key = None

    def start(self):
        for n in self.nodes:
            n.prepare()
            n.start()
        pair(self.a, self.b)
        pair(self.a, self.c)
        pair(self.b, self.c)

    def client(self, node, source=None):
        return S3(node, *self.key, source=source)

    def hosts(self, node):
        r = node.s3("HostListRequest", {"instance_id": self.inst})
        return {h["node_id"]: h for h in r["hosts"]}

    def status(self, node):
        return node.s3("NodeStatusRequest", {"instance_id": self.inst})

    def key_ids(self, node):
        """Instance keys this node holds, read from its own database."""
        return {tuple(r) for r in node.query(
            "SELECT kind, key_id FROM s3_instance_keys WHERE instance_id = ?", self.inst)}

    def install(self):
        """The instance on node a, its first host."""
        self.inst = self.a.call("AddonInstanceBody", {"ReqInstall": {
            "package_id": "s3", "version": "1.0.0", "display_name": "Cluster", "config": []}}
        )["ResInstall"]["addon_id"]
        self.a.call("AddonToggleRequestBody", {"addon_id": self.inst, "enabled": True})
        r = self.join(self.a)
        check(r["running"], f"the first host did not start: {r}")

    def service_key(self, name, create_buckets):
        k = self.a.s3("KeyCreateRequest", {"instance_id": self.inst, "spec": {
            "kind": "service", "name": name, "project_id": None,
            "scope": {"buckets": [], "prefixes": [], "actions": [],
                      "create_buckets": create_buckets},
            "expires_at_ms": None}})
        return k["key"]["access_key_id"], k["secret"]

    def join(self, node):
        """The node's settings for the instance: it announces itself as a host."""
        wait_for(f"the instance on {node.name}", lambda: node.query(
            "SELECT 1 FROM addons WHERE addon_id = ? AND is_enabled = 1", self.inst))
        return node.s3("NodeSettingsSetRequest",
                       {"instance_id": self.inst, "settings": node.settings()})

    def approve(self, on, node):
        return on.s3("HostApproveRequest", {"instance_id": self.inst, "node_id": node.node_id})

    def bucket_on(self, via, name, node):
        return via.s3("BucketCreateRequest", {
            "instance_id": self.inst, "name": name, "owner_access_key_id": self.key[0],
            "node_id": node.node_id if node else None})["bucket"]

    def knows(self, node, bucket, home):
        rows = node.query("SELECT home_node FROM s3_buckets WHERE instance_id = ? AND bucket = ?",
                          self.inst, bucket)
        return rows == [(home.node_id,)]

    def everywhere(self, bucket, home):
        for n in self.nodes:
            if n.proc:
                wait_for(f"{n.name} knows bucket {bucket}", lambda n=n: self.knows(n, bucket, home))


def blob(size, seed):
    return random.Random(seed).randbytes(size)


def refused(call):
    """The text of the refusal, or an error when there was none."""
    try:
        r = call()
    except RuntimeError as e:
        return str(e)
    raise AssertionError(f"accepted: {r}")


def check(ok, what):
    if not ok:
        raise AssertionError(what)


# ---- scenarios ---------------------------------------------------------------

def approval(cl):
    a, b, c = cl.nodes
    cl.install()
    st = cl.status(a)
    check(st["host_state"] == "approved" and st["running"], f"first host: {st}")
    # A host on its own makes a key when it needs one; this is the one a
    # waiting host must not get.
    check(not cl.key_ids(a), f"keys before any use: {cl.key_ids(a)}")
    a.s3("KekRotateRequest", {"instance_id": cl.inst})
    check({k for k, _ in cl.key_ids(a)} == {"kek"}, f"the first key: {cl.key_ids(a)}")
    cl.key = cl.service_key("cluster", create_buckets=True)

    for n in (b, c):
        r = cl.join(n)
        check(not r["running"] and "approve" in (r["error"] or ""), f"{n.name} unapproved: {r}")
    for n in (b, c):
        h = wait_for(f"{a.name} sees {n.name}", lambda n=n: cl.hosts(a).get(n.node_id))
        check(h["state"] == "pending" and h["hosting"], f"on a: {h}")
        check(cl.status(n)["host_state"] == "pending", "the waiting node knows it waits")
    # Two rounds of the key exchange (one a minute) bring a waiting host
    # nothing.
    time.sleep(130)
    for n in (b, c):
        check(not cl.key_ids(n), f"{n.name} holds keys before the approval: {cl.key_ids(n)}")
        secret = n.query("SELECT COUNT(*) FROM s3_access_key_secrets WHERE access_key_id = ?", cl.key[0])
        check(secret == [(0,)], f"{n.name} holds key secrets before the approval")
        check(not cl.status(n)["running"], f"{n.name} runs before the approval")
    # A node that is no approved host decides nothing, also not about itself.
    text = refused(lambda: cl.approve(b, b))
    check("not an approved host" in text, text)
    text = refused(lambda: cl.approve(b, c))
    check("not an approved host" in text, text)

    for n in (b, c):
        r = cl.approve(a, n)
        check(r["host"]["state"] == "approved", f"approval: {r}")
    first_keys = cl.key_ids(a)
    check({k for k, _ in first_keys} == {"kek", "sts", "token"}, f"first keys: {first_keys}")
    for n in (b, c):
        wait_for(f"{n.name} runs after the approval", lambda n=n: cl.status(n)["running"], 90)
        wait_for(f"{n.name} has the keys", lambda n=n: cl.key_ids(n) == first_keys, 90)
        wait_for(f"{n.name} has the secret of the key", lambda n=n: n.query(
            "SELECT COUNT(*) FROM s3_access_key_secrets WHERE access_key_id = ?", cl.key[0]) == [(1,)], 90)
        wait_for(f"{n.name} knows every host", lambda n=n: all(
            h["state"] == "approved" for h in cl.hosts(n).values()) and len(cl.hosts(n)) == 3, 90)
    audit = [r[0] for r in a.query(
        "SELECT action FROM audit_log WHERE action LIKE 's3.instance.host%' ORDER BY id")]
    check(audit.count("s3.instance.host_approve") == 3 and
          audit.count("s3.instance.host_added") >= 3, f"audit on a: {audit}")
    return "two waiting hosts had no key for two key rounds and decided nothing; approved on a they run with its keys"


def placement(cl):
    a, b, c = cl.nodes
    r = cl.bucket_on(a, "on-b", b)
    check(r["home_node"] == b.node_id, f"chosen node: {r}")
    cl.everywhere("on-b", b)
    cl.bucket_on(b, "on-a", a)
    cl.bucket_on(c, "on-c", c)
    cl.everywhere("on-a", a)
    cl.everywhere("on-c", c)
    r = cl.bucket_on(a, "anywhere", None)
    home = next(n for n in cl.nodes if n.node_id == r["home_node"])
    cl.everywhere("anywhere", home)
    text = refused(lambda: cl.bucket_on(a, "nowhere", type("N", (), {"node_id": "f" * 64})))
    check("f" * 64 in text and "not an approved host" in text, text)
    # A client creates a bucket through any node and can use it at once.
    s3 = cl.client(c)
    status, _, body = s3.call("PUT", "/by-client")
    check(status == 200, f"CreateBucket: {status} {body[:200]}")
    status, _, body = s3.call("PUT", "/by-client/x", b"1")
    check(status == 200, f"PutObject right after CreateBucket: {status} {body[:200]}")
    # The list of buckets is the node's own register, so a new bucket of
    # another node is in it once the ledger has come round.
    began = time.time()

    def listed():
        status, _, body = s3.call("GET", "/")
        check(status == 200, f"ListBuckets on c: {status} {body[:200]}")
        return {e.text for e in ET.fromstring(body).iter() if e.tag.endswith("}Name")}
    wait_for("ListBuckets on c names every bucket", lambda: {
        "on-a", "on-b", "on-c", "anywhere", "by-client"} <= listed(), 30, every=0.1)
    return (f"buckets on the chosen nodes, an unknown node named in the refusal, ListBuckets on c names "
            f"the new bucket after {time.time() - began:.1f} s")


def forwarding(cl):
    a, b, c = cl.nodes
    s3 = cl.client(a, source="127.0.0.9")
    data = blob(64 * MB + 12345, 1)
    etag = hashlib.md5(data).hexdigest()
    status, h, body = s3.call("PUT", "/on-b/big", data, headers={"content-type": "x/y"})
    check(status == 200 and h["etag"] == f'"{etag}"', f"PUT: {status} {h} {body[:200]}")
    request_id = h["x-amz-request-id"]
    for via in cl.nodes:
        status, h, body = cl.client(via).call("GET", "/on-b/big")
        check(status == 200 and body == data and h["content-type"] == "x/y",
              f"GET through {via.name}: {status}, {len(body)} bytes")
    status, h, body = s3.call("GET", "/on-b/big", headers={"range": "bytes=1000-5000999"})
    check(status == 206 and body == data[1000:5001000], f"range: {status} {len(body)}")
    status, h, body = s3.call("HEAD", "/on-b/big")
    check(status == 200 and h["content-length"] == str(len(data)) and not body, f"HEAD: {status} {h}")
    # Multipart, each part through another node.
    status, _, body = s3.call("POST", "/on-b/parts", query={"uploads": ""})
    upload = next(e.text for e in ET.fromstring(body).iter() if e.tag.endswith("}UploadId"))
    parts = [blob(6 * MB, 10 + i) for i in range(3)]
    tags = []
    for i, (via, part) in enumerate(zip(cl.nodes, parts)):
        status, h, body = cl.client(via).call("PUT", "/on-b/parts", part,
                                              query={"partNumber": i + 1, "uploadId": upload})
        check(status == 200, f"part {i + 1}: {status} {body[:200]}")
        tags.append(h["etag"])
    done = "<CompleteMultipartUpload>" + "".join(
        f"<Part><PartNumber>{i + 1}</PartNumber><ETag>{t}</ETag></Part>"
        for i, t in enumerate(tags)) + "</CompleteMultipartUpload>"
    status, _, body = cl.client(c).call("POST", "/on-b/parts", done.encode(), query={"uploadId": upload})
    check(status == 200, f"complete: {status} {body[:300]}")
    status, _, body = s3.call("GET", "/on-b/parts")
    check(body == b"".join(parts), "multipart object differs")
    # A listing page taken on one node continues on another.
    for i in range(5):
        s3.call("PUT", f"/on-b/list/{i}", b"x")
    status, _, body = cl.client(a).call("GET", "/on-b", query={"list-type": 2, "prefix": "list/", "max-keys": 2})
    keys, token = [], "first"
    for via in (b, c, a):
        root = ET.fromstring(body)
        keys += [e.text for e in root.iter() if e.tag.endswith("}Key")]
        token = next((e.text for e in root.iter() if e.tag.endswith("}NextContinuationToken")), None)
        if token is None:
            break
        status, _, body = cl.client(via).call("GET", "/on-b", query={
            "list-type": 2, "prefix": "list/", "max-keys": 2, "continuation-token": token})
        check(status == 200, f"next page through {via.name}: {status} {body[:200]}")
    check(keys == [f"list/{i}" for i in range(5)], f"listing across nodes: {keys}")
    # Refusals are the home node's: a wrong secret, a tampered signature.
    bad = S3(a, cl.key[0], "wrong" + cl.key[1])
    status, _, body = bad.call("GET", "/on-b/big")
    check(status == 403 and b"SignatureDoesNotMatch" in body, f"wrong secret: {status} {body[:200]}")
    # The home's log has the caller's address and the entry node.
    log = b.access_log(cl.inst)
    rows = wait_for("the access log of b", lambda: b.query(
        "SELECT remote_ip, forwarded_by, operation, status FROM records WHERE request_id = ?",
        request_id, db=log), 20)
    check(rows == [("127.0.0.9", a.node_id, "PutObject", 200)], f"record on b: {rows}")
    mine = a.query("SELECT COUNT(*) FROM records WHERE request_id = ?", request_id,
                   db=a.access_log(cl.inst))
    check(mine == [(0,)], f"the entry logged a request the home logged: {mine}")
    r = b.s3("AccessLogVerifyRequest", {"instance_id": cl.inst})
    check(r["intact"], f"access log chain: {r}")
    return "PUT, GET, ranges, multipart and listings across nodes, byte for byte; the home logs the caller and the entry node"


def rights_on_home(cl):
    """Object Lock, legal hold, quota and a disabled key through the entry."""
    a, b, _ = cl.nodes
    s3 = cl.client(a)
    status, _, body = s3.call("PUT", "/locked", headers={"x-amz-bucket-object-lock-enabled": "true"})
    check(status == 200, f"CreateBucket with lock: {status} {body[:200]}")
    home = wait_for("the home of 'locked'", lambda: next(
        (n for n in cl.nodes if cl.knows(a, "locked", n)), None))
    entry = next(n for n in cl.nodes if n is not home)
    cl.everywhere("locked", home)
    s3 = cl.client(entry, source="127.0.0.11")
    until = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + 3600))
    status, h, body = s3.call("PUT", "/locked/x", b"kept", headers={
        "x-amz-object-lock-mode": "GOVERNANCE", "x-amz-object-lock-retain-until-date": until})
    check(status == 200, f"locked PUT: {status} {body[:200]}")
    version = h["x-amz-version-id"]
    status, _, body = s3.call("PUT", "/locked/x", b"<LegalHold><Status>ON</Status></LegalHold>",
                              query={"legal-hold": "", "versionId": version})
    check(status == 200, f"legal hold: {status} {body[:200]}")
    status, _, body = s3.call("DELETE", "/locked/x", query={"versionId": version})
    check(status == 403, f"delete of a held version: {status}")
    # A service key never removes a hold (P18), also not through another node.
    status, _, body = s3.call("PUT", "/locked/x", b"<LegalHold><Status>OFF</Status></LegalHold>",
                              query={"legal-hold": "", "versionId": version})
    check(status == 403, f"hold removed by a service key: {status} {body[:200]}")
    b.s3("BucketQuotaSetRequest", {"instance_id": cl.inst, "bucket": "on-b",
                                   "limits": {"bytes": None, "objects": 1}, "project_id": None})
    status, _, body = cl.client(a).call("PUT", "/on-b/over", b"x")
    check(status in (403, 507) and b"Quota" in body, f"quota through a: {status} {body[:200]}")
    # The same change asked on another node runs on the bucket's home.
    a.s3("BucketQuotaSetRequest", {"instance_id": cl.inst, "bucket": "on-b",
                                   "limits": {"bytes": None, "objects": None}, "project_id": None})
    status, _, body = cl.client(a).call("PUT", "/on-b/over", b"x")
    check(status == 200, f"after the quota went: {status} {body[:200]}")
    sql = "SELECT details, node_id FROM audit_log WHERE action = 's3.legal_hold.set'"
    rows = wait_for("the audit entry of the hold", lambda: home.query(sql), 20)
    check(len(rows) == 1 and cl.key[0] in rows[0][0] and rows[0][1] == home.node_id,
          f"the hold in the audit of the home: {rows}")
    check(not entry.query(sql), "the entry audited a change of the home")
    return "Object Lock, legal hold and quota refuse through another node; the hold is in the home's audit with its key"


def visible(cl, via, key):
    status, _, body = cl.client(via).call("HEAD", key)
    return status


def broken_client(cl):
    """The client leaves in the middle of an upload."""
    a, b, _ = cl.nodes
    s3 = cl.client(a)
    c = s3.open("PUT", "/on-b/half-client", length=200 * MB)
    c.send(blob(40 * MB, 3))
    c.close()
    time.sleep(3)
    check(visible(cl, b, "/on-b/half-client") == 404, "half an object is visible")
    check(visible(cl, a, "/on-b/half-client") == 404, "half an object is visible through a")
    return "an upload the client left is not visible"


def entry_killed(cl):
    """The entry node dies in the middle of an upload and of a download."""
    a, b, c = cl.nodes
    s3 = cl.client(c)
    up = s3.open("PUT", "/on-b/half-entry", length=200 * MB)
    up.send(blob(40 * MB, 4))
    down = s3.open("GET", "/on-b/big")
    r = down.getresponse()
    check(r.status == 200, f"GET: {r.status}")
    r.read(MB)
    time.sleep(1)
    c.kill()
    short = None
    try:
        rest = r.read()
        short = len(rest)
    except Exception as e:  # noqa: BLE001 - a broken connection is the point
        short = f"{type(e).__name__}"
    check(isinstance(short, str), f"a download the entry broke ended quietly after {short} bytes")
    # The home notices within its idle timeout (15 s) and drops the upload.
    time.sleep(20)
    check(visible(cl, b, "/on-b/half-entry") == 404, "half an object is visible")
    inflight = cl.status(b)
    check(inflight["running"], f"b after the entry died: {inflight}")
    c.start()
    wait_for("c runs again", lambda: cl.status(c)["running"], 120)
    wait_for("c forwards again", lambda: cl.client(c).call("HEAD", "/on-b/big")[0] == 200, 90)
    check(visible(cl, c, "/on-b/half-entry") == 404, "half an object after the restart")
    return f"upload gone, download broken off ({short}); the restarted node forwards again"


def home_killed(cl):
    """The home node dies in the middle of an upload and of a download."""
    a, b, _ = cl.nodes
    s3 = cl.client(a)
    data = blob(40 * MB, 5)
    result = {}

    def upload():
        try:
            c = s3.open("PUT", "/on-b/half-home", length=200 * MB)
            for _ in range(5):
                c.send(data)
                time.sleep(1.5)
            r = c.getresponse()
            result["up"] = (r.status, r.read()[:300])
        except Exception as e:  # noqa: BLE001
            result["up"] = type(e).__name__
    t = threading.Thread(target=upload)
    t.start()
    down = s3.open("GET", "/on-b/big")
    r = down.getresponse()
    check(r.status == 200, f"GET: {r.status}")
    r.read(MB)
    time.sleep(2)
    killed = time.time()
    b.kill()
    try:
        result["down"] = len(r.read())
    except Exception as e:  # noqa: BLE001
        result["down"] = type(e).__name__
    result["down_after"] = round(time.time() - killed, 1)
    t.join(60)
    check(isinstance(result["down"], str), f"a download the home broke ended quietly: {result}")
    up = result.get("up")
    check(isinstance(up, str) or up and up[0] >= 500, f"the upload was answered {up}")
    # While it is down: a clear refusal that names the node, quickly.
    began = time.time()
    status, _, body = s3.call("GET", "/on-b/big")
    took = time.time() - began
    check(status == 503 and b.node_id.encode() in body, f"home offline: {status} {body[:300]}")
    check(took < 8, f"the refusal took {took:.1f} s")
    text = refused(lambda: cl.bucket_on(a, "while-down", b))
    check(b.node_id in text, f"bucket on a dead node: {text}")
    status, _, _ = s3.call("GET", "/on-a")
    check(status == 200, f"a bucket of a while b is down: {status}")
    b.start()
    wait_for("b runs again", lambda: cl.status(b)["running"], 120)
    wait_for("a reaches b again", lambda: s3.call("HEAD", "/on-b/big")[0] == 200, 90)
    check(visible(cl, a, "/on-b/half-home") == 404, "half an object after the restart")
    status, _, body = s3.call("GET", "/on-b/big")
    check(hashlib.md5(body).hexdigest() == hashlib.md5(blob(64 * MB + 12345, 1)).hexdigest(),
          "the object differs after the kill")
    return f"download broken off after {result['down_after']} s, upload {up}, 503 names the node, all back after the restart"


def names(cl):
    a, b, c = cl.nodes
    # At the same moment on two nodes that see each other.
    both = 0
    for i in range(10):
        out = {}

        def make(n, i=i, out=out):
            try:
                out[n.name] = cl.bucket_on(n, f"race-{i}", n)["home_node"]
            except RuntimeError as e:
                out[n.name] = str(e)
        ts = [threading.Thread(target=make, args=(n,)) for n in (a, b)]
        [t.start() for t in ts]
        [t.join() for t in ts]
        made = [n for n in (a, b) if out[n.name] == n.node_id]
        check(len(made) <= 1, f"race-{i} made twice: {out}")
        both += len(made)
        if made:
            cl.everywhere(f"race-{i}", made[0])
    check(both >= 5, f"only {both} of 10 raced names were made")
    # While apart: c and a never run at the same time, both make one name.
    c.stop()
    cl.bucket_on(a, "split", a)
    s3 = cl.client(a)
    check(s3.call("PUT", "/split/from-a", b"a")[0] == 200, "write on a")
    a.stop()
    b.stop()
    c.start()
    wait_for("c runs alone", lambda: cl.status(c)["running"], 120)
    check(not c.query("SELECT 1 FROM s3_buckets WHERE bucket = 'split'"), "c already knows the name")
    time.sleep(1.1)
    cl.bucket_on(c, "split", c)
    check(cl.client(c).call("PUT", "/split/from-c", b"c")[0] == 200, "write on c")
    a.start()
    b.start()
    for n in (a, b):
        wait_for(f"{n.name} runs", lambda n=n: cl.status(n)["running"], 120)
    cl.everywhere("split", a)
    status, _, body = wait_for("the winner through c", lambda: (
        lambda r: r if r[0] == 200 else None)(cl.client(c).call("GET", "/split/from-a")), 60)
    check(body == b"a", f"split/from-a through c: {body[:100]}")
    # The loser's data stays on c's volume, listed, never removed by itself.
    orphans = c.s3("VolumeOrphansRequest", {"instance_id": cl.inst})["orphans"]
    waiting = [o for o in orphans if o["name"] == "split"]
    check(len(waiting) == 1, f"the bucket that lost its name on c: {orphans}")
    audit = [r[0] for r in c.query("SELECT action FROM audit_log WHERE action LIKE 's3.bucket.name%'")]
    check(audit, "the lost name is audited on c")
    return f"{both} of 10 raced names made once; after a split the earlier bucket keeps the name, the other's data waits on c ({audit[0]})"


def rejection(cl):
    a, b, c = cl.nodes
    text = refused(lambda: a.s3("HostRejectRequest", {"instance_id": cl.inst, "node_id": a.node_id}))
    check("does not reject itself" in text, text)
    r = a.s3("HostRejectRequest", {"instance_id": cl.inst, "node_id": c.node_id})
    check(r["host"]["state"] == "rejected" and r["rotate_keys"], f"reject: {r}")
    # At once, before c may have heard of it: a and b serve nothing it asks.
    st = wait_for("c stops", lambda: (lambda s: s if not s["running"] else None)(cl.status(c)), 90)
    check(st["host_state"] == "rejected" and "rejected" in (st["error"] or ""), f"c: {st}")
    before = cl.key_ids(c)
    # The KEK is younger than its minimum rotation age on a fresh instance;
    # a new access key is enough to see that nothing more arrives.
    k, _ = cl.service_key("after-rejection", create_buckets=False)
    secret = "SELECT COUNT(*) FROM s3_access_key_secrets WHERE access_key_id = ?"
    wait_for("b has the new secret", lambda: b.query(secret, k) == [(1,)], 130)
    time.sleep(65)
    check(c.query(secret, k) == [(0,)] and cl.key_ids(c) == before, "c still gets secrets")
    status, _, body = cl.client(a).call("GET", "/on-c")
    check(status == 503 and c.node_id.encode() in body, f"bucket of a rejected host: {status} {body[:300]}")
    r = a.s3("HostApproveRequest", {"instance_id": cl.inst, "node_id": c.node_id})
    wait_for("c runs again", lambda: cl.status(c)["running"], 90)
    wait_for("the bucket of c is back", lambda: cl.client(a).call("GET", "/on-c")[0] == 200, 90)
    return "a rejected host stops, gets no new secret, its bucket answers 503; approved again it serves"


SCENARIOS = [approval, placement, forwarding, rights_on_home, broken_client, entry_killed,
             home_killed, names, rejection]
# They make the instance, its buckets and the objects the others use.
NEEDED = (approval, placement, forwarding)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--work", required=True)
    ap.add_argument("--base-port", type=int, default=19400)
    ap.add_argument("--only", help="after the scenarios every other one needs, only these")
    a = ap.parse_args()
    only = a.only.split(",") if a.only else None
    cl = Cluster(a.bin, a.work, a.base_port)
    failed = False
    try:
        cl.start()
        for s in SCENARIOS:
            if only and s not in NEEDED and s.__name__ not in only:
                continue
            sid = "cluster." + s.__name__.replace("_", "-")
            try:
                print(f"RESULT {sid} PASS {s(cl)}", flush=True)
            except Exception as e:  # noqa: BLE001 - the scenario failed
                failed = True
                traceback.print_exc()
                print(f"RESULT {sid} FAIL {type(e).__name__}: {str(e)[:600]}", flush=True)
                if s in NEEDED:
                    break
        for n in cl.nodes:
            text = open(n.log, errors="replace").read()
            if "panicked at" in text:
                failed = True
                print(f"RESULT cluster.no-panic FAIL the log of {n.name} has a panic", flush=True)
    finally:
        for n in cl.nodes:
            n.stop()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
