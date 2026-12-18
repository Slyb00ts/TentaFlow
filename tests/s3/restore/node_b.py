"""Restore stage, node side (plan section 18.3; run by scripts/s3-gates.sh).

Against a fresh node whose S3 instance is pointed at a copy of the first
node's volume, through the node's binary API like an operator:
  1. the instance does not start on a volume of another instance (owner
     decision P14) and the instance status says why;
  2. the volume is claimed (`VolumeClaimRequest`, typed confirmation) and the
     instance starts;
  3. the bucket trees of the volume are listed as orphans, never removed
     (P12), and each is registered again under its own bucket id with a new
     service key as owner (`VolumeOrphanAdoptRequest`, the bucket name typed
     again). One of them carries the mark of a delete interrupted on the
     first node before its registration went (review S3-6-3 B4): a finished
     sweeper pass over the empty registry keeps it, and its adoption clears
     the mark;
  4. the node makes a KEK of its own first (as any node that served SSE-S3
     before), then the key bundle is imported: KEKs only, retired next to the
     node's current KEK, and a new STS key (P15);
  5. the instance is restarted, so the sweeper runs again over the
     registered buckets; no orphan is left, and every start's sweeper pass
     is seen to finish (the "s3 sweeper pass finished" log line, review D8);
  6. the re-wrap moves every data key of the copy from the imported KEKs to
     the node's own KEK.

Standard library only (tests/s3/tentaflow_provision.py). Prints RESULT lines
and writes the new key and the admin password to an env file (mode 0600).

Usage: node_b.py --api 127.0.0.1:19310 --env-out FILE --volume DIR
       --bind HOST:PORT --plain-bind HOST:PORT --cert PEM --key PEM
       --work DIR (the gate's /work, with restore/manifest.json)
       --log FILE (the node's log) --intent-id BUCKET_ID
"""
import argparse
import json
import os
import secrets
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from tentaflow_provision import Ws, login, wait_api  # noqa: E402


def result(sid, ok, note):
    print(f"RESULT {sid} {'PASS' if ok else 'FAIL'} {note}")
    return ok


def sweeper_passes(log):
    """Finished and failed sweeper passes in the node's log so far."""
    try:
        lines = open(log, errors="replace").read().splitlines()
    except FileNotFoundError:
        return 0, 0
    return (sum(1 for line in lines if "s3 sweeper pass finished" in line),
            sum(1 for line in lines if "s3 sweeper failed" in line))


def wait_passes(log, n, seconds=90):
    deadline = time.time() + seconds
    while True:
        done, failed = sweeper_passes(log)
        if done >= n or failed or time.time() > deadline:
            return done, failed
        time.sleep(1)


def main():
    ap = argparse.ArgumentParser()
    for a in ("--api", "--env-out", "--volume", "--bind", "--plain-bind", "--cert", "--key", "--work",
              "--log", "--intent-id"):
        ap.add_argument(a, required=True)
    a = ap.parse_args()
    host, port = a.api.rsplit(":", 1)
    port = int(port)
    manifest = json.load(open(os.path.join(a.work, "restore", "manifest.json")))
    source = manifest["source_instance"]

    wait_api(host, port)
    password = "restore-" + secrets.token_hex(12)
    jwt, must_change = login(host, port, "admin", "admin")
    if must_change:
        ws = Ws(host, port, jwt)
        ws.call_raw("AuthPasswordChangeRequest", {"current_password": "admin", "new_password": password})
        ws.close()
    jwt, _ = login(host, port, "admin", password)
    ws = Ws(host, port, jwt)
    r = ws.call("AddonInstanceBody", {"ReqInstall": {
        "package_id": "s3", "version": "1.0.0", "display_name": "Restored", "config": []}})["ResInstall"]
    inst = r["addon_id"]
    ws.call("AddonToggleRequestBody", {"addon_id": inst, "enabled": True})
    settings = {"volume_path": a.volume, "bind": a.bind, "plain_bind": a.plain_bind,
                "region": "us-east-1", "tls_cert_path": a.cert, "tls_key_path": a.key,
                "durability": "strict", "access_log_retention_days": 30}
    try:
        r = ws.s3("NodeSettingsSetRequest", {"instance_id": inst, "settings": settings})
        running, error = r["running"], r.get("error") or ""
    except RuntimeError as e:
        running, error = False, str(e)
    status = ws.s3("NodeStatusRequest", {"instance_id": inst})
    ok = (not running and source in error and not status["running"]
          and source in (status.get("error") or ""))
    if not result("restore.identity", ok,
                  f"the instance did not start on the volume of {source}: {(status.get('error') or '')[:160]}"
                  if ok else f"running={running} error={error[:200]!r} status={status}"):
        return 1

    wrong = None
    try:
        ws.s3("VolumeClaimRequest", {"instance_id": inst, "confirm": "not-" + source})
        wrong = "a claim with the wrong confirmation was accepted"
    except RuntimeError:
        pass
    r = ws.s3("VolumeClaimRequest", {"instance_id": inst, "confirm": source})
    ok = wrong is None and r["running"] and r["previous_instance_id"] == source
    if not result("restore.claim", ok,
                  "typed confirmation required; the instance runs on the claimed volume"
                  if ok else f"{wrong or ''} {r}"):
        return 1

    # The first sweeper pass on the claimed volume runs over an empty
    # registry: every bucket is an orphan, one with the mark of an
    # interrupted delete (B4). It has to finish and keep them all.
    done, failed = wait_passes(a.log, 1)
    orphans = ws.s3("VolumeOrphansRequest", {"instance_id": inst})["orphans"]
    status = ws.s3("NodeStatusRequest", {"instance_id": inst})
    marked = [o for o in orphans if o["bucket_id"] == a.intent_id]
    mark = os.path.join(a.volume, ".tfs3", "tombstones", a.intent_id + ".deleting")
    ok = (done >= 1 and not failed and len(marked) == 1 and marked[0].get("delete_intent")
          and marked[0]["database"] and marked[0]["data"] and os.path.exists(mark))
    if not result("restore.b4-intent", ok,
                  f"a finished sweeper pass over the empty registry kept bucket {a.intent_id}, "
                  f"marked as an interrupted delete" if ok else
                  f"passes={done} failed={failed} orphan={marked} mark={os.path.exists(mark)}"):
        return 1
    k = ws.s3("KeyCreateRequest", {"instance_id": inst, "spec": {
        "kind": "service", "name": "restore-owner", "project_id": None,
        "scope": {"buckets": [], "prefixes": [], "actions": [], "create_buckets": True},
        "expires_at_ms": None}})
    ak, sk = k["key"]["access_key_id"], k["secret"]
    adopted, failures = [], []
    for o in orphans:
        try:
            b = ws.s3("VolumeOrphanAdoptRequest", {"instance_id": inst, "bucket_id": o["bucket_id"],
                                                   "name": None, "owner_access_key_id": ak,
                                                   "confirm": o.get("name") or ""})["bucket"]
            adopted.append(b["name"])
        except RuntimeError as e:
            failures.append(f"{o['bucket_id']} ({o.get('name')}): {e}")
    want = set(manifest["buckets"])
    # Every orphan is a bucket with its database; an empty bucket has no data
    # tree, the seeded ones do.
    ok = (not failures and want <= set(adopted) and status.get("volume_orphans") == len(orphans)
          and all(o["database"] for o in orphans)
          and all(o["data"] for o in orphans if o["name"] in want)
          and not os.path.exists(mark))
    if not result("restore.adopt", ok,
                  f"{len(orphans)} orphan(s) on the volume, all registered again under their own ids: "
                  f"{sorted(adopted)}" if ok else f"orphans={orphans} adopted={adopted} "
                  f"failures={failures} status={status.get('volume_orphans')}"):
        return 1

    own_kek = ws.s3("KekRotateRequest", {"instance_id": inst})["kek_id"]
    bundle = open(os.path.join(a.work, "restore", "bundle.txt")).read()
    passphrase = open(os.path.join(a.work, "restore", "passphrase.txt")).read()
    r = ws.s3("KeyBundleImportRequest", {"instance_id": inst, "bundle": bundle, "passphrase": passphrase})
    keys = ws.s3("SecurityGetRequest", {"instance_id": inst})["keys"]
    sts = [x for x in keys if x["kind"] == "sts" and x["current"]]
    keks = [x["key_id"] for x in keys if x["kind"] == "kek" and x["current"]]
    ok = (sorted(r["imported"]) == sorted(manifest["kek_ids"]) and not r["ignored_sts"]
          and r["source_instance_id"] == source and len(sts) == 1
          and sts[0]["key_id"] == r["sts_key_id"] and keks == [own_kek])
    if not result("restore.keys-import", ok,
                  f"{len(r['imported'])} KEK(s) imported next to the node's current KEK {own_kek}, "
                  f"new STS key {r['sts_key_id']}" if ok else f"import={r} keys={keys} own={own_kek}"):
        return 1

    # A restart runs the sweeper again, now over the registered buckets.
    ws.call("AddonToggleRequestBody", {"addon_id": inst, "enabled": False})
    ws.call("AddonToggleRequestBody", {"addon_id": inst, "enabled": True})
    deadline = time.time() + 60
    while time.time() < deadline:
        status = ws.s3("NodeStatusRequest", {"instance_id": inst})
        if status["running"]:
            break
        time.sleep(1)
    # The pass of the restart has to finish too.
    done, failed = wait_passes(a.log, 2)
    ok = status["running"] and status.get("volume_orphans") == 0 and done >= 2 and not failed
    result("restore.restart", ok,
           f"running again, no orphan left, {done} sweeper passes finished" if ok
           else f"{status} passes={done} failed={failed}")

    # The re-wrap runs at every start: the data keys of the copy leave the
    # imported KEKs for the node's own one.
    imported = {k.split(":", 1)[1] for k in manifest["kek_ids"]}
    deadline = time.time() + 120
    while True:
        keks = {x["key_id"]: x.get("data_keys_here") for x in
                ws.s3("SecurityGetRequest", {"instance_id": inst})["keys"] if x["kind"] == "kek"}
        left = {k: keks.get(k) for k in imported if keks.get(k) != 0}
        moved = keks.get(own_kek) or 0
        if (not left and moved > 0) or time.time() > deadline:
            break
        time.sleep(2)
    rewrapped = not left and moved > 0
    result("restore.rewrap", rewrapped,
           f"{moved} data key(s) of the copy moved to {own_kek}, the imported KEKs wrap none"
           if rewrapped else f"left under imported KEKs: {left}, under {own_kek}: {moved}")
    ws.close()

    fd = os.open(a.env_out, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(f"S3_RESTORE_AK={ak}\nS3_RESTORE_SK={sk}\nS3_TF_INSTANCE={inst}\n"
                f"S3_TF_ADMIN_PASSWORD={password}\n")
    return 0 if ok and rewrapped else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as e:  # noqa: BLE001
        print(f"RESTORE NODE FAILED: {type(e).__name__}: {e}", file=sys.stderr)
        sys.exit(1)
