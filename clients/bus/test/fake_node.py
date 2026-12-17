#!/usr/bin/env python3
"""A tiny in-memory stand-in for the TentaBus REST surface, for smoke-testing
run-interop.sh without a node. It follows the documented behaviour of the
records, commit and schema registry routes (strict query parsing, Bearer auth,
nested and flat error shapes, `commit=auto|manual` reads, the idempotent commit
route, Content-Length required on bodies, NDJSON publish) but it is NOT the
node: the real interop run is against a live TentaFlow. It has one partition.

Topics named `partial.<answer>` have two partitions. The first publish of
each payload tag to one is answered with the recorded node answer
`answers/<answer>.json` (500 `bus_partially_published`, one state per record
sent in `error.record_states`), and the records are kept as that answer says:
a `stored` or `uncertain` record in the topic, a `dlq` record in
`__dlq.partial.<answer>`, a `not_stored` or `duplicate` record nowhere (a
duplicate stands for a copy stored before, which the fake does not hold).
Later publishes store everything (test/partial_publish.sh).

Usage: fake_node.py <port> <api_key> <org_id> <instance_id>
"""
import base64
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, unquote, urlsplit

PORT, KEY, ORG, INSTANCE = int(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4]
LOCK = threading.Lock()
TOPICS = {}   # topic -> list of record dicts
OFFSETS = {}  # (topic, group) -> next index
SUBJECTS = {}  # subject -> list of schema texts
ANSWERS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "answers")
PARTIAL_DONE = set()  # (topic, tag) already answered with a partial publish


def recorded_answer(topic):
    """The recorded node answer a `partial.<answer>` topic replays, or None."""
    if not topic.startswith("partial."):
        return None
    name = topic[len("partial."):]
    if not name.replace("_", "").isalnum():
        return None
    try:
        with open(os.path.join(ANSWERS, name + ".json"), encoding="utf-8") as f:
            return json.load(f)
    except OSError:
        return None


def partition_of(rec):
    """The partition of a record of a two-partition topic: its key's last number, modulo 2."""
    try:
        return int(base64.b64decode(rec.get("key") or "").decode().rsplit("-", 1)[1]) % 2
    except (ValueError, IndexError):
        return 0


def tag_of(rec):
    try:
        return json.loads(base64.b64decode(rec["payload_b64"])).get("tag", "")
    except (ValueError, AttributeError):
        return ""


def nested(status, code, message):
    return status, {"error": {"type": code, "message": message, "code": code}}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def handle_any(self, method):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        url = urlsplit(self.path)
        if method in ("POST", "PUT") and self.headers.get("Content-Length") is None:
            return self.reply(*nested(411, "length_required", "request body must declare Content-Length"))
        if self.headers.get("Authorization") != f"Bearer {KEY}":
            return self.reply(*nested(401, "invalid_api_key", "bad key"))
        try:
            pairs = parse_qsl(url.query, keep_blank_values=True, strict_parsing=False)
        except ValueError:
            return self.reply(*nested(400, "invalid_request_error", "bad query"))
        query = dict(pairs)
        if len(query) != len(pairs):
            return self.reply(*nested(400, "invalid_request_error", "duplicate query key"))
        segs = [unquote(s) for s in url.path.strip("/").split("/")]
        if query.get("org_id") in (None, ""):
            return self.reply(*nested(400, "invalid_request_error", "missing required query parameter 'org_id'"))
        if segs[:2] != ["v1", "bus"]:
            return self.reply(*nested(404, "not_found_error", "unknown endpoint"))
        rest = segs[2:]
        if rest[:1] == ["instances"]:
            if rest[1] != INSTANCE:
                return self.reply(404, {"error": "bus_instance_not_found"})
            rest = rest[2:]
        elif rest[:1] == ["topics"]:
            pass
        else:
            return self.reply(*nested(404, "not_found_error", "unknown endpoint"))
        if query["org_id"] != ORG:
            return self.reply(*nested(403, "permission_error", "no rights in this org"))
        if len(rest) == 3 and rest[0] == "topics" and rest[2] == "records":
            return self.records(method, rest[1], query, body)
        if len(rest) == 3 and rest[0] == "topics" and rest[2] == "commit" and method == "POST":
            return self.commit(rest[1], query, body)
        if len(rest) == 4 and rest[0] == "topics" and rest[2] == "schemas" and method == "GET":
            return self.reply(*nested(404, "not_found_error", "no such schema"))
        if rest[:2] == ["schemas", "subjects"]:
            return self.registry(method, rest[2:], body)
        return self.reply(*nested(404, "not_found_error", "unknown endpoint"))

    def records(self, method, topic, query, body):
        allowed = {"org_id", "group", "max_records", "wait_ms", "create_if_missing", "commit"}
        if set(query) - allowed:
            return self.reply(*nested(400, "invalid_request_error", "unknown_query_key"))
        mode = query.get("commit", "auto")
        if mode not in ("auto", "manual"):
            return self.reply(*nested(400, "invalid_request_error", "invalid_commit"))
        if method == "POST":
            records = []
            for n, line in enumerate(body.decode().splitlines(), 1):
                if not line.strip():
                    continue
                try:
                    rec = json.loads(line)
                    base64.b64decode(rec["payload_b64"], validate=True)
                    if "key" in rec:
                        base64.b64decode(rec["key"], validate=True)
                    for v in rec.get("headers", {}).values():
                        base64.b64decode(v, validate=True)
                except Exception as e:  # noqa: BLE001
                    return self.reply(*nested(400, "invalid_request_error", f"line {n}: {e}"))
                records.append(rec)
            if not records or len(records) > 1000:
                return self.reply(*nested(400, "invalid_request_error", "publish batch has no records"))
            answer = recorded_answer(topic)
            with LOCK:
                first = answer is not None and (topic, tag_of(records[0])) not in PARTIAL_DONE
                mismatch = first and len(answer["error"]["record_states"]) != len(records)
                if mismatch:
                    states, placed = [], []
                elif first:
                    states = answer["error"]["record_states"]
                    placed = answer["error"]["record_partitions"]
                    PARTIAL_DONE.add((topic, tag_of(records[0])))
                else:
                    states = ["stored"] * len(records)
                    placed = [partition_of(rec) if answer is not None else 0 for rec in records]
                for rec, state, p in zip(records, states, placed):
                    if state in ("stored", "uncertain"):
                        self.append(topic, p, rec)
                    elif state == "dlq":
                        self.append("__dlq." + topic, 0, rec)
            if mismatch:
                return self.reply(*nested(400, "invalid_request_error",
                                          f"the answer of {topic} is for another number of records"))
            if first:
                return self.reply(500, answer)
            return self.reply(200, {"published": len(records), "schema_rejected": 0,
                                    "schema_dropped": 0, "correlation_id": self.headers.get("X-Correlation-Id"),
                                    "correlation_ids": ["id"] * len(records)})
        group = query.get("group")
        if not group:
            return self.reply(*nested(400, "invalid_request_error", "missing required query parameter 'group'"))
        limit = min(max(int(query.get("max_records", 100)), 1), 1000)
        wait = min(int(query.get("wait_ms", 5000)), 5000) / 1000
        deadline = time.time() + wait
        while True:
            with LOCK:
                log = TOPICS.get(topic, [])
                start = OFFSETS.get((topic, group), 0)
                chunk = log[start:start + limit]
                if mode == "auto":
                    OFFSETS[(topic, group)] = start + len(chunk)
            if chunk or time.time() >= deadline:
                return self.reply(200, {"records": chunk})
            time.sleep(0.05)

    @staticmethod
    def append(topic, partition, rec):
        log = TOPICS.setdefault(topic, [])
        log.append({"topic": topic, "partition": partition, "offset": len(log),
                    "timestamp_ms": int(time.time() * 1000),
                    "key": rec.get("key"), "headers": rec.get("headers", {}),
                    "payload": rec["payload_b64"], "schema_id": 0})

    def commit(self, topic, query, body):
        allowed = {"org_id", "group"}
        if set(query) - allowed:
            return self.reply(*nested(400, "invalid_request_error", "unknown_query_key"))
        group = query.get("group")
        if not group:
            return self.reply(*nested(400, "invalid_request_error", "missing required query parameter 'group'"))
        try:
            req = json.loads(body)
            if set(req) != {"offsets"}:
                raise ValueError("body must be exactly {offsets}")
            entries = []
            for e in req["offsets"]:
                if set(e) != {"partition", "offset"}:
                    raise ValueError("bad entry")
                if not (isinstance(e["partition"], int) and isinstance(e["offset"], int) and e["offset"] >= 0 and e["partition"] >= 0):
                    raise ValueError("bad numbers")
                entries.append((e["partition"], e["offset"]))
        except Exception as ex:  # noqa: BLE001
            return self.reply(*nested(400, "invalid_request_error", f"invalid JSON body: {ex}"))
        if not entries or len(entries) > 1024 or len({p for p, _ in entries}) != len(entries):
            return self.reply(*nested(400, "invalid_request_error", "bad list of offsets"))
        with LOCK:
            log = TOPICS.get(topic)
            if log is None:
                return self.reply(*nested(404, "not_found_error", "topic not found"))
            # Offsets of a two-partition topic are positions in its one log.
            partitions = 2 if topic.startswith("partial.") else 1
            if any(p >= partitions for p, _ in entries):
                return self.reply(*nested(400, "invalid_request_error", "partition out of range"))
            if any(o > len(log) for _, o in entries):
                return self.reply(*nested(400, "invalid_request_error", "offset beyond the end"))
            for p, o in entries:
                OFFSETS[(topic, group)] = max(OFFSETS.get((topic, group), 0), o)
            done = [{"partition": p, "offset": OFFSETS.get((topic, group), 0)} for p, _ in sorted(entries)]
        return self.reply(200, {"committed": done})

    def registry(self, method, rest, body):
        if method == "POST" and len(rest) == 2 and rest[1] == "versions":
            req = json.loads(body)
            with LOCK:
                versions = SUBJECTS.setdefault(rest[0], [])
                if req["schema_text"] in versions:
                    version, status, dedup = versions.index(req["schema_text"]) + 1, 200, True
                else:
                    versions.append(req["schema_text"])
                    version, status, dedup = len(versions), 201, False
            return self.reply(status, {"subject": rest[0], "version": version,
                                       "schema_ref_id": 100 + version, "deduplicated": dedup})
        if method == "GET" and len(rest) == 3 and rest[1] == "versions":
            versions = SUBJECTS.get(rest[0])
            if not versions:
                return self.reply(*nested(404, "not_found_error", "subject not found"))
            version = len(versions) if rest[2] == "latest" else int(rest[2])
            return self.reply(200, {"subject": rest[0], "version": version, "schema_ref_id": 100 + version,
                                    "content_hash": "h", "created_at_ms": 1, "schema_text": versions[version - 1]})
        return self.reply(*nested(404, "not_found_error", "unknown endpoint"))

    def do_GET(self):
        self.handle_any("GET")

    def do_POST(self):
        self.handle_any("POST")


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
