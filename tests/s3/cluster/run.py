"""Cluster stage: one S3 instance on three real nodes (plan LH-01 section 9.3,
stage S3-8; run by scripts/s3-gates.sh or by hand).

Three `tentaflow` processes on this host are paired into one mesh. Node `a`
installs the instance; `b` and `c` become hosts of it, and then requests sent
to one node are served by another. A fourth one, `d`, is never paired. The
stage proves, against real processes and real connections:
  joining     a paired node becomes a host by its settings alone: the first
              host makes the instance's keys once, sends them at once, and
              the new host starts by itself
  placement   a bucket goes to the node that was chosen, or to the one with
              room; a node that is no host is named in the refusal
  forwarding  objects written and read through a node that does not keep the
              bucket, byte for byte, with the rights, the access log (caller
              address, entry node) and the audit on the home node
  console     the console of one node works on a bucket another one keeps:
              files, links, settings, who may use it, rights and keys; the
              home decides and audits, and refuses what was decided on another
              state of the file
  broken      the client gone, the entry node killed or the home node killed
              in the middle of a body: never a visible half object, never a
              short download that looks complete
  names       two nodes making one bucket name at the same moment, and while
              they cannot see each other
  name-given-back  a name one host refuses is free on the others at once
  stalled     a client that reads none of its downloads holds up nobody else
              and loses them within two minutes
  crowd       several clients together, each within its own limit, do not
              take the line between two nodes away from another client
  unpaired    a node that was never paired, and believes it is a host, gets
              nothing
  mesh-removal  a host removed from the mesh in the middle of work loses the
              connections it has and gets no secret made afterwards, also
              when its own database says it is still paired
  removal     a host that is gone for good goes with its settings

Prints one RESULT line per scenario. Scratch data only: every node has a home
under --work.

Usage: run.py --bin target/release-fast/tentaflow --work DIR [--base-port 19400]
              [--only NAME[,NAME]]
"""
import argparse
import hashlib
import http.client
import json
import os
import random
import ssl
import sys
import threading
import time
import traceback
import urllib.error
import urllib.request
import xml.etree.ElementTree as ET

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from nodes import S3, Node, pair, wait_for  # noqa: E402

MB = 1024 * 1024


class Cluster:
    def __init__(self, binary, work, base_port, wrap=((), (), ())):
        os.makedirs(work, exist_ok=True)
        self.binary, self.work, self.base_port = binary, work, base_port
        self.nodes = [Node(binary, work, n, base_port + 10 * i, wrap=wrap[i]) for i, n in enumerate("abc")]
        self.a, self.b, self.c = self.nodes
        self.d = None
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

    def service_key(self, name, create_buckets, on=None):
        k = (on or self.a).s3("KeyCreateRequest", {"instance_id": self.inst, "spec": {
            "kind": "service", "name": name, "project_id": None,
            "scope": {"buckets": [], "prefixes": [], "actions": [],
                      "create_buckets": create_buckets},
            "expires_at_ms": None}})
        return k["key"]["access_key_id"], k["secret"]

    def join(self, node):
        """The node's settings for the instance: they make it a host."""
        wait_for(f"the instance on {node.name}", lambda: node.query(
            "SELECT 1 FROM addons WHERE addon_id = ? AND is_enabled = 1", self.inst))
        return node.s3("NodeSettingsSetRequest",
                       {"instance_id": self.inst, "settings": node.settings()})

    def secrets_of(self, node, access_key):
        return node.query("SELECT COUNT(*) FROM s3_access_key_secrets WHERE access_key_id = ?",
                          access_key)[0][0]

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

def joining(cl):
    a, b, c = cl.nodes
    cl.install()
    check(list(cl.hosts(a)) == [a.node_id] and cl.status(a)["running"], f"first host: {cl.status(a)}")
    # A host on its own makes a key when it needs one.
    check(not cl.key_ids(a), f"keys before any use: {cl.key_ids(a)}")
    cl.key = cl.service_key("cluster", create_buckets=True)
    wait_for("the instance on b", lambda: b.query("SELECT 1 FROM addons WHERE addon_id = ?", cl.inst))
    # A key made on a node that is no host is as good as any other.
    early, _ = cl.service_key("early", create_buckets=False, on=b)
    wait_for("the host has its secret", lambda: cl.secrets_of(a, early) == 1, 30)
    began = time.time()
    for n in (b, c):
        cl.join(n)
    for n in (b, c):
        wait_for(f"{n.name} runs", lambda n=n: cl.status(n)["running"], 90)
    took = time.time() - began
    first_keys = cl.key_ids(a)
    check({k for k, _ in first_keys} == {"kek", "sts", "token"}, f"first keys: {first_keys}")
    for n in (b, c):
        check(cl.key_ids(n) == first_keys, f"{n.name} runs with keys of its own: {cl.key_ids(n)}")
        made = n.query("SELECT COUNT(*) FROM audit_log WHERE action = 's3.instance_key.create'")
        check(made == [(0,)], f"{n.name} made {made} instance keys")
    for n in cl.nodes:
        for k in (cl.key[0], early):
            wait_for(f"{n.name} has the secret of a key", lambda n=n, k=k: cl.secrets_of(n, k) == 1, 90)
        wait_for(f"{n.name} knows every host", lambda n=n: set(cl.hosts(n)) == {
            m.node_id for m in cl.nodes}, 90)
    check(took < 30, f"the new hosts ran after {took:.1f} s, the keys waited for a round")
    audit = a.query("SELECT COUNT(*) FROM audit_log WHERE action = 's3.instance.host_added'")
    check(audit[0][0] >= 2, f"new hosts in the audit of a: {audit}")
    return f"two nodes got their settings and ran {took:.1f} s later with the keys of the first host"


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
    check("f" * 64 in text and "not a host" in text, text)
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
    return (f"buckets on the chosen nodes, a node that is no host named in the refusal, ListBuckets on c names "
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


def follow(link, body=None):
    """Uses a link like a browser does, whatever certificate the node has."""
    req = urllib.request.Request(link["url"], data=body, method=link["method"],
                                 headers={h["name"]: h["value"] for h in link["headers"]})
    trust = ssl.create_default_context()
    trust.check_hostname = False
    trust.verify_mode = ssl.CERT_NONE
    with urllib.request.urlopen(req, timeout=60, context=trust) as r:
        return r.read()


def console(cl):
    """The console of `a` (and `c`) and the bucket `on-b`, kept by `b`."""
    a, b, c = cl.nodes

    def ask(via, variant, **fields):
        return via.s3(variant, {"instance_id": cl.inst, "bucket": "on-b", **fields})

    def listed(via, view="current"):
        r = ask(via, "ObjectListRequest", prefix="konsola/", view=view, cursor=None, limit=100)
        return {o["key"]: o for o in r["objects"]}

    # An administrator of the instance is not a reader of its files.
    text = refused(lambda: listed(a))
    check("access_denied" in text, text)
    me = a.query("SELECT id FROM user_accounts WHERE username = 'admin'")[0][0]
    access = ask(a, "BucketAccessGetRequest")["access"]
    stale = ask(c, "BucketAccessGetRequest")["access"]
    check(access == stale, f"two nodes show two states: {access} / {stale}")
    grants = [{"subject_type": "user", "subject_id": me, "action": x, "effect": "allow"}
              for x in ("read", "write", "admin")]
    saved = ask(a, "BucketAccessSetRequest", revision=access["revision"], grants=access["grants"] + grants,
                policy=access["policy"])["access"]
    check(len(saved["grants"]) == len(access["grants"]) + 3, f"saved: {saved}")
    text = refused(lambda: ask(c, "BucketAccessSetRequest", revision=stale["revision"], grants=[], policy=None))
    check("access_changed" in text, text)
    check(ask(b, "BucketAccessGetRequest")["access"] == saved, "the second save changed something")

    # Settings, each saved by itself, from both other nodes.
    r = ask(a, "BucketVersioningSetRequest", enabled=True)["config"]
    check(r["versioning"] == "enabled", f"versions: {r}")
    rule = {"id": "wersje", "enabled": True, "prefix": "", "noncurrent_days": 30}
    ask(c, "BucketCleanupSetRequest", rules=[rule])
    r = ask(b, "BucketConfigGetRequest")["config"]
    check(r["versioning"] == "enabled" and r["cleanup"][0]["noncurrent_days"] == 30, f"on the home: {r}")

    # A file sent with a link, read with another, deleted, brought back,
    # deleted for good.
    key, data = "konsola/wynik badania.pdf", blob(3 * MB, 21)

    def link(via, operation, **conditions):
        return ask(via, "ObjectPresignRequest", key=key, operation=operation, version_id=None, upload_id=None,
                   part_numbers=[], content_type=None, download_name=None, ttl_secs=600, origin=None,
                   **conditions)["links"][0]

    def too_late(condition):
        try:
            follow(condition, b"late")
        except urllib.error.HTTPError as e:
            return e.code == 412
        return False
    follow(link(a, "upload"), data)
    check(follow(link(c, "download")) == data, "the file differs")
    ask(a, "ObjectTagsSetRequest", key=key, version_id=None, tags=[{"name": "stan", "value": "nowy"}])
    r = ask(c, "ObjectHeadRequest", key=key, version_id=None)["object"]
    check(r["tags"] == [{"name": "stan", "value": "nowy"}] and r["entry"]["size"] == len(data), f"details: {r}")
    r = ask(c, "ObjectDeleteRequest", keys=[key], permanent=False)["results"]
    check(r[0]["marker_version_id"], f"delete: {r}")
    check(not listed(a) and listed(a, "latest")[key]["deleted"], "a deleted file")
    ask(a, "ObjectRestoreRequest", key=key, version_id=None)
    check(follow(link(a, "download")) == data, "the file brought back differs")

    def purge(via, confirm, **fields):
        return ask(via, "ObjectPurgeRequest", key=key, version_ids=[], bypass_governance=False,
                   dry_run=confirm is None, confirm=confirm or "", **fields)
    text = refused(lambda: purge(a, "wynik"))
    check("confirm_required" in text, text)

    # Two people at two nodes: what one decided on does not fall on what the
    # other has made of it since.
    seen, plan = listed(a)[key], purge(a, None)["plan"]
    check(too_late(link(c, "upload", only_new=True)), "a link for a new file replaced one")
    replace = [link(via, "upload", expected_etag=seen["etag"]) for via in (a, c)]
    follow(replace[1], data[::-1])
    check(too_late(replace[0]), "a link replaced a file nobody had seen")
    r = ask(a, "ObjectDeleteRequest", keys=[key], permanent=False,
            expected=[{"key": key, "version_id": seen["version_id"], "etag": seen["etag"]}])["results"]
    check(r[0]["error"]["code"] == "object_changed", f"delete of a replaced file: {r}")
    text = refused(lambda: ask(a, "ObjectTagsSetRequest", key=key, version_id=None, tags=[],
                               expected_etag=seen["etag"]))
    check("object_changed" in text, text)
    text = refused(lambda: purge(a, "wynik badania.pdf", plan=plan))
    check("plan_changed" in text, text)
    check(listed(b)[key]["by_name"], "nobody wrote the file")
    text = refused(lambda: ask(a, "ObjectPurgeStatusRequest", key=key, work="w"))
    check("work_unknown" in text, text)
    old = ask(a, "BucketConfigGetRequest")["config"]["cleanup_revision"]
    ask(c, "BucketCleanupSetRequest", rules=[{**rule, "noncurrent_days": 60}], revision=old)
    text = refused(lambda: ask(a, "BucketCleanupSetRequest", rules=[], revision=old))
    check("cleanup_changed" in text, text)
    text = refused(lambda: ask(a, "BucketPolicySetRequest", policy=None, only_if_unreadable=True))
    check("policy_readable" in text, text)

    told = purge(c, None)
    r = purge(a, "wynik badania.pdf", plan=told["plan"])
    check(r["removed"] == told["removed"] == 2 and not r["kept"] and not listed(c, "latest"),
          f"deleted for good: {r}")
    sql = "SELECT action FROM audit_log WHERE action LIKE 's3.object.purge%' ORDER BY id"
    check([x for x, in b.query(sql)] == ["s3.object.purge", "s3.object.purge_done"], f"audit of b: {b.query(sql)}")
    check(not a.query(sql), "the entry audited a deletion of the home")

    # Rights: of the caller, of a key in the buckets of every node, and the
    # buckets shared with the caller.
    r = ask(c, "BucketRightsRequest", subject_type="me", subject_id="")["rights"]
    check(all(x["allowed"] for x in r if x["action"] in ("read", "write", "delete")), f"rights: {r}")
    r = a.s3("SharedBucketListRequest", {"instance_id": cl.inst})
    check("on-b" in {x["name"] for x in r["buckets"] if x["home_node"] == b.node_id} and not r["away"],
          f"shared with me: {r}")
    r = a.s3("KeyRightsRequest", {"instance_id": cl.inst, "access_key_ids": [cl.key[0]]})
    check({"on-a", "on-b", "on-c"} <= {x["bucket"] for x in r["keys"][0]["buckets"] if x["write"]["allowed"]},
          f"rights of the key: {r}")

    # A key with its rights, made on `c`, works through `a` on `b`'s bucket.
    k = c.s3("KeyCreateRequest", {"instance_id": cl.inst, "spec": {
        "kind": "service", "name": "czytnik", "project_id": None, "expires_at_ms": None,
        "scope": {"buckets": ["on-b"], "prefixes": [], "actions": [], "create_buckets": False}},
        "grants": [{"bucket": "on-b", "actions": ["read"]}]})
    reader = S3(a, k["key"]["access_key_id"], k["secret"])
    began = time.time()
    wait_for("the new key reads", lambda: reader.call("GET", "/on-b/list/0")[0] == 200, 60)
    took = time.time() - began
    check(reader.call("PUT", "/on-b/list/0", b"x")[0] == 403, "a reader's key writes")
    # When it was last used, only the nodes it was used on know.
    r = c.s3("KeyRightsRequest", {"instance_id": cl.inst, "access_key_ids": [k["key"]["access_key_id"]]})
    used = r["keys"][0]["last_used_at_ms"]
    check(used and used >= began * 1000 - 1000, f"last use of the key: {r}")

    # A space on the chosen node, and that node's certificate.
    r = a.s3("SpaceCreateRequest", {"instance_id": cl.inst, "spec": {
        "template": "other", "name": "space-on-c", "project_id": None, "quota_bytes": None, "group_id": None,
        "owner_access_key_id": cl.key[0], "node_id": c.node_id, "object_lock": True,
        "default_retention": {"mode": "GOVERNANCE", "days": 1, "years": None}}})["bucket"]
    check(r["home_node"] == c.node_id and r["object_lock"], f"the space: {r}")

    # The lists tell what only the home of a bucket knows.
    r = a.s3("BucketListRequest", {"instance_id": cl.inst})
    shown = {x["name"]: x for x in r["buckets"]}
    check(not r["away"] and all(x["bytes"] is not None and x["used"] for x in shown.values()), f"buckets: {r}")
    check(shown["on-b"]["bytes"] > 0 and shown["space-on-c"]["template"] == "other", f"buckets: {shown}")
    r = a.s3("SharedBucketListRequest", {"instance_id": cl.inst})["buckets"]
    r = next(x for x in r if x["name"] == "on-b")
    check(r["admin"]["used"]["bytes"] == shown["on-b"]["used"]["bytes"], f"shared, to an administrator: {r}")
    r = a.s3("HostListRequest", {"instance_id": cl.inst})["hosts"]
    check(len(r) == 3 and all(h["free_bytes"] for h in r), f"free space: {r}")
    r = c.s3("SubjectFindRequest", {"instance_id": cl.inst, "text": "adm"})["subjects"]
    check(me in {s["subject_id"] for s in r}, f"found: {r}")
    shown = {n.name: a.s3("CertificateGetRequest", {"instance_id": cl.inst, "node_id": n.node_id})
             for n in cl.nodes}
    check(all(shown[n.name]["node_id"] == n.node_id for n in cl.nodes), f"certificates: {shown}")
    check(len({x["sha256"] for x in shown.values()}) == 3, "one certificate for three nodes")
    return ("files, links, settings, access, rights and keys of a bucket on b through a and c; the home audits; "
            f"a second save is told; a key made on c reads through a after {took:.1f} s")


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
    status, h, body = s3.call("GET", "/on-b/big")
    took = time.time() - began
    check(status == 503 and b"ServiceUnavailable" in body, f"home offline: {status} {body[:300]}")
    check(b.node_id.encode() not in body, f"the refusal names the node: {body[:300]}")
    check(took < 8, f"the refusal took {took:.1f} s")
    # Which node and why is for the administrator, in the log of the entry.
    request_id = h["x-amz-request-id"]
    line = next((x for x in open(a.log, errors="replace") if request_id in x), "")
    check(b.node_id in line, f"the log of a about request {request_id}: {line!r}")
    # Without a valid signature it is a bucket like any that does not exist.
    nobody = S3(a, "nobody", "nothing")
    (s1, _, gone), (s2, _, none) = (nobody.call("GET", p) for p in ("/on-b/big", "/no-such-bucket/big"))
    check(s1 == s2 != 503 and b.node_id.encode() not in gone, f"told a stranger: {s1} {gone[:300]} / {s2} {none[:300]}")
    text = refused(lambda: cl.bucket_on(a, "while-down", b))
    check(b.node_id in text, f"bucket on a dead node: {text}")
    # The console is told which node is away, by a code.
    for variant, fields in (
            ("ObjectListRequest", {"prefix": "", "view": "current", "cursor": None, "limit": 10}),
            ("BucketConfigGetRequest", {}), ("BucketVersioningSetRequest", {"enabled": True})):
        text = refused(lambda v=variant, f=fields: a.s3(v, {"instance_id": cl.inst, "bucket": "on-b", **f}))
        check("node_unreachable" in text and b.node_id in text, f"{variant} on a dead node: {text}")
    r = a.s3("SharedBucketListRequest", {"instance_id": cl.inst})
    check([n["node_id"] for n in r["away"]] == [b.node_id], f"shared buckets without b: {r}")
    r = a.s3("BucketListRequest", {"instance_id": cl.inst})
    shown = {x["name"]: x for x in r["buckets"]}
    check([n["node_id"] for n in r["away"]] == [b.node_id] and shown["on-b"]["bytes"] is None
          and shown["on-a"]["bytes"] is not None, f"buckets without b: {r}")
    status, _, _ = s3.call("GET", "/on-a")
    check(status == 200, f"a bucket of a while b is down: {status}")
    b.start()
    wait_for("b runs again", lambda: cl.status(b)["running"], 120)
    wait_for("a reaches b again", lambda: s3.call("HEAD", "/on-b/big")[0] == 200, 90)
    check(visible(cl, a, "/on-b/half-home") == 404, "half an object after the restart")
    status, _, body = s3.call("GET", "/on-b/big")
    check(hashlib.md5(body).hexdigest() == hashlib.md5(blob(64 * MB + 12345, 1)).hexdigest(),
          "the object differs after the kill")
    return f"download broken off after {result['down_after']} s, upload {up}, 503 with the node in the log only, all back after the restart"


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


def name_given_back(cl):
    """Two hosts keep a new name for one that asks, the last one refuses it
    (review S3-8-1-2 I3): the next one to ask gets it at once, not after the
    minute a name is kept for a node that does not answer any more."""
    first, second, last = sorted(cl.nodes, key=lambda n: n.node_id)
    table, columns, rows = last.rows("s3_buckets", "instance_id = ? AND bucket = 'on-b'", cl.inst)
    # A bucket only the last node to be asked knows of.
    theirs = dict(zip(columns, rows[0])) | {
        "bucket": "given-back", "bucket_id": "known-to-one-node", "home_node": "0" * 64}
    last.stop()
    last.put_rows((table, columns, [tuple(theirs[c] for c in columns)]))
    last.start()
    wait_for(f"{last.name} runs", lambda: cl.status(last)["running"], 120)
    reaches = lambda: cl.client(first).call("GET", f"/on-{last.name}")[0] == 200  # noqa: E731
    wait_for(f"{first.name} reaches {last.name}", reaches, 90)
    text = refused(lambda: cl.bucket_on(first, "given-back", first))
    check("taken" in text, f"a name the last node knows: {text}")
    last.stop()
    last.execute("DELETE FROM s3_buckets WHERE bucket_id = ?", "known-to-one-node")
    began = time.time()
    r = cl.bucket_on(second, "given-back", second)
    took = time.time() - began
    check(r["home_node"] == second.node_id, f"made on {r}")
    check(took < 30, f"the name was free after {took:.1f} s")
    last.start()
    wait_for(f"{last.name} runs", lambda: cl.status(last)["running"], 120)
    cl.everywhere("given-back", second)
    wait_for(f"{first.name} reaches {last.name}", reaches, 90)
    return f"refused by one of three hosts, the name was another node's {took:.1f} s later"


def stalled(cl):
    """One client asks for 64 downloads through `a` and reads none (audit
    S3-8-1 B5): everybody else's requests go on, its own further downloads
    wait, and within two minutes its places are free again. An upload that
    brings nothing more is given up as well."""
    a, b, _ = cl.nodes
    s3 = cl.client(a, source="127.0.0.21")
    other = cl.client(a, source="127.0.0.22")
    upload = other.open("PUT", "/on-b/half-stalled", length=200 * MB)
    upload.send(blob(MB, 6))
    held = []
    for _ in range(64):
        held.append(s3.open("GET", "/on-b/big"))
    began = time.time()
    time.sleep(5)
    slowest = 0
    for i in range(20):
        t = time.time()
        status, _, body = other.call("GET", "/on-b/parts", headers={"range": "bytes=0-65535"}, timeout=20)
        check(status == 206 and len(body) == 65536, f"another client: {status} {body[:200]}")
        slowest = max(slowest, time.time() - t)
    check(slowest < 5, f"another client waited {slowest:.1f} s")
    status, _, body = s3.call("GET", "/on-b/parts")
    check(status == 503 and b"SlowDown" in body, f"one download too many: {status} {body[:200]}")
    # A short answer needs no place.
    status, _, body = s3.call("GET", "/on-b/parts", headers={"range": "bytes=0-9"})
    check(status == 206 and len(body) == 10, f"a short answer of the same client: {status} {body[:200]}")

    def free():
        return s3.call("GET", "/on-b/parts")[0] == 200
    wait_for("the stalled downloads are dropped", free, 90, every=2)
    freed = time.time() - began
    check(freed > 50, f"dropped after {freed:.0f} s, before the minute was over")
    # Each goes between one and two minutes after its client stopped.
    time.sleep(max(0, began + 125 - time.time()))
    cut = 0
    for c in held:
        try:
            r = c.getresponse()
            if len(r.read()) < 64 * MB:
                cut += 1
        except Exception:  # noqa: BLE001 - a broken connection is the point
            cut += 1
        c.close()
    check(cut == 64, f"only {cut} of 64 downloads nobody read were dropped")
    upload.sock.settimeout(5)
    try:
        gave_up = upload.getresponse().status
        check(gave_up >= 400, f"a stalled upload: {gave_up}")
    except TimeoutError:
        raise AssertionError("a stalled upload is still waited for") from None
    except (OSError, http.client.HTTPException) as e:
        gave_up = type(e).__name__
    upload.close()
    check(visible(cl, b, "/on-b/half-stalled") == 404, "a stalled upload is visible")
    return (f"64 unread downloads: another client waited {slowest:.2f} s at most, the 65th download got "
            f"SlowDown, the first place was free after {freed:.0f} s and all within 125 s; a stalled upload ended with {gave_up}")


def crowd(cl):
    """Six clients ask `a` for 64 downloads each and read none (audit
    S3-8-1-3 A1): more than the line to `b` carries. Another client, with a
    key of its own (one key may have 256 requests at once on a node), still
    gets its answers, whole, and nobody's signature is needed to be told no."""
    a, b, _ = cl.nodes
    key = cl.service_key("another", create_buckets=False)
    # The bucket's home answers about its grants.
    wait_for("b knows the other key", lambda: b.query(
        "SELECT 1 FROM s3_access_keys WHERE access_key_id = ?", key[0]), 30)
    a.s3("AclSetRequest", {"instance_id": cl.inst, "bucket": "on-b", "grant": {
        "subject_type": "key", "subject_id": key[0], "action": "read", "effect": "allow"}})
    other = S3(a, *key, source="127.0.0.22")
    wait_for("the other key may read",
             lambda: other.call("HEAD", "/on-b/parts")[0] == 200, 30)
    held = []
    for i in range(6):
        s3 = cl.client(a, source=f"127.0.0.{31 + i}")
        held += [s3.open("GET", "/on-b/big") for _ in range(64)]
    slowest = 0
    for _ in range(5):
        t = time.time()
        status, _, body = other.call("GET", "/on-b/parts", timeout=60)
        check(status == 200 and len(body) == 18 * MB, f"another client: {status}, {len(body)} bytes")
        status, _, _ = other.call("HEAD", "/on-b/parts", timeout=60)
        check(status == 200, f"HEAD of another client: {status}")
        slowest = max(slowest, time.time() - t)
    check(slowest < 10, f"another client waited {slowest:.1f} s")
    claimed = S3(a, "claimed", "nothing", source="127.0.0.23")
    t = time.time()
    status, _, body = claimed.call("GET", "/on-b/big", timeout=60)
    check(status == 403 and time.time() - t < 10, f"a key nobody has: {status} after {time.time() - t:.1f} s")
    for c in held:
        c.close()
    return f"384 unread downloads of 6 clients: another client's 18 MB took {slowest:.2f} s at most"


# What makes a node believe it is paired with others.
TRUST = ("trusted_nodes", "sync_nodes", "peer_persisted", "peer_hints")


def unpaired(cl):
    """Node `d` was never paired with anybody. Its database is written so that
    it believes it is, and that it is a host of the instance: it dials the
    others like a host does."""
    a, b, c = cl.nodes
    d = cl.d = Node(cl.binary, cl.work, "d", cl.base_port + 30)
    d.prepare()
    d.start()
    d.identity()
    d.stop()
    d.put_rows(*(c.rows(t) for t in TRUST), c.rows("addons", "addon_id = ?", cl.inst),
               c.rows("addon_config", "addon_id = ?", cl.inst),
               c.rows("s3_buckets", "instance_id = ?", cl.inst),
               c.rows("s3_access_keys", "instance_id = ?", cl.inst))
    d.start()
    cl.join(d)
    d.stop()
    # The first host of all, so it waits for nobody's keys.
    d.execute("UPDATE addon_config SET value = json_set(value, '$.host_since', 1) WHERE key = ?",
              f"__s3_node/{d.node_id}")
    d.start()
    wait_for("d runs", lambda: cl.status(d)["running"], 60)
    check(set(cl.hosts(d)) == {n.node_id for n in (*cl.nodes, d)}, f"d believes: {cl.hosts(d)}")
    for home, key in ((b, "/on-b/big"), (a, "/on-a")):
        for _ in range(2):
            status, _, body = cl.client(d).call("GET", key)
            check(status >= 400 and len(body) < 2000, f"{key} through d: {status} {body[:200]}")
        said = [x for x in open(home.log, errors="replace") if "s3: untrusted peer" in x and d.node_id in x]
        check(said, f"{home.name} was never asked over the S3 connection")
    # One round of the key exchange (one a minute).
    time.sleep(65)
    keys, mine = cl.key_ids(a), cl.key_ids(d)
    check(not keys & mine, "d holds instance keys")
    check(cl.secrets_of(d, cl.key[0]) == 0, "d holds the secret of a key")
    for n in cl.nodes:
        check(d.node_id not in cl.hosts(n) and cl.key_ids(n) == keys, f"{n.name} heard d")
    d.stop()
    return "its requests are refused before they are read, it holds no key and no secret, and nobody heard of it"


def mesh_removal(cl):
    """`a` removes `c` from the mesh while `c` passes a download and an
    upload on to `b`. Then `c` comes back with a database that says it is
    still paired."""
    a, b, c = cl.nodes
    trust = [c.rows(t) for t in TRUST]
    keys = cl.key_ids(c)
    s3 = cl.client(c)
    up = s3.open("PUT", "/on-b/half-removed", length=200 * MB)
    up.send(blob(40 * MB, 6))
    down = s3.open("GET", "/on-b/big")
    r = down.getresponse()
    check(r.status == 200, f"GET: {r.status}")
    r.read(MB)
    began = time.time()
    a.call("MeshTrustRevokeRequestBody", {"node_id": c.node_id})
    for n in (a, b):
        wait_for(f"{n.name} removed c", lambda n=n: n.query(
            "SELECT 1 FROM revoked_nodes WHERE node_id = ?", c.node_id), 30, every=0.1)
    time.sleep(3)
    try:
        ended = len(r.read())
    except Exception as e:  # noqa: BLE001 - a broken connection is the point
        ended = type(e).__name__
    check(isinstance(ended, str), f"the download of a removed host went on for {ended} bytes")
    broken = time.time() - began
    up.close()
    check(visible(cl, b, "/on-b/half-removed") == 404, "half an object is visible")
    for n in (a, b):
        check(c.node_id not in cl.hosts(n), f"{n.name} still counts c as a host")
    status, _, body = cl.client(a).call("GET", "/on-c")
    check(status == 503 and b"ServiceUnavailable" in body, f"bucket of a removed host: {status} {body[:300]}")

    c.stop()
    c.put_rows(*trust)
    c.start()
    wait_for("c runs", lambda: cl.status(c)["running"], 120)
    check(cl.client(c).call("GET", "/on-c")[0] == 200, "c does not serve its own bucket")
    since = os.path.getsize(b.log)
    for _ in range(3):
        status, _, body = cl.client(c).call("GET", "/on-b/big")
        check(status == 503, f"c is served as an entry: {status}, {len(body)} bytes")
        time.sleep(1)
    with open(b.log, errors="replace") as log:
        log.seek(since)
        check("s3: untrusted peer" in log.read(), "b was never asked by c")
    # A key made and one rotated after the removal.
    made, _ = cl.service_key("after-removal", create_buckets=False)
    old, _ = cl.service_key("to-rotate", create_buckets=False)
    rotated = a.s3("KeyRotateRequest", {"instance_id": cl.inst, "access_key_id": old, "overlap_secs": 0,
                                        "revoke_sessions": True})["key"]["access_key_id"]
    for k in (made, rotated):
        wait_for("b has the new secret", lambda k=k: cl.secrets_of(b, k) == 1, 30)
    # Sent by itself at once, not with the next exchange within a minute.
    a.s3("StsRotateRequest", {"instance_id": cl.inst})
    wait_for("b has the new STS key", lambda: cl.key_ids(b) == cl.key_ids(a) != keys, 10)
    time.sleep(65)
    check(cl.key_ids(c) == keys, f"c got instance keys: {cl.key_ids(c) - keys}")
    for k in (made, rotated):
        check(cl.secrets_of(c, k) == 0, "c got the secret of a new key")
    return (f"the download through it broke off ({ended}, at most {broken:.1f} s after the removal), its upload is not "
            "visible; with its trust written back by hand it is refused and gets no new secret")


def removal(cl):
    """`c` is gone for good; its settings for the instance go everywhere."""
    a, b, c = cl.nodes
    c.kill()

    def remove(node, confirm):
        return a.s3("HostRemoveRequest", {"instance_id": cl.inst, "node_id": node.node_id, "confirm": confirm})
    text = refused(lambda: remove(c, "c"))
    check("type the node id" in text, text)
    text = refused(lambda: remove(b, b.node_id))
    check("is connected" in text, text)
    r = remove(c, c.node_id)
    check("on-c" in r["buckets"], f"the buckets that stay behind: {r['buckets']}")
    for n in (a, b):
        wait_for(f"{n.name} dropped the settings of c", lambda n=n: not n.query(
            "SELECT 1 FROM addon_config WHERE key = ?", f"__s3_node/{c.node_id}"), 90)
        check(set(cl.hosts(n)) == {a.node_id, b.node_id}, f"hosts on {n.name}: {cl.hosts(n)}")
        check(cl.knows(n, "on-c", c), f"{n.name} forgot the bucket of c")
    check(cl.client(b).call("GET", "/on-a")[0] == 200, "the two others serve on")
    return f"its settings are gone on both others, {len(r['buckets'])} buckets named; a connected host is not removed"


SCENARIOS = [joining, placement, forwarding, rights_on_home, console, broken_client, entry_killed,
             home_killed, names, name_given_back, stalled, crowd, unpaired, mesh_removal, removal]
# They make the instance, its buckets and the objects the others use.
NEEDED = (joining, placement, forwarding)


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
        for n in filter(None, [*cl.nodes, cl.d]):
            text = open(n.log, errors="replace").read()
            if "panicked at" in text:
                failed = True
                print(f"RESULT cluster.no-panic FAIL the log of {n.name} has a panic", flush=True)
    finally:
        for n in filter(None, [*cl.nodes, cl.d]):
            n.stop()
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
