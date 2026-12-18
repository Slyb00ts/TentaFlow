"""What passing requests on to another node costs (plan LH-01 section 9.3,
stage S3-8): information, no verdict.

Two hosts of one instance on this machine, a bucket on the second one, and
warp writing and reading it through the second (`direct`) and through the
first (`forwarded`), so every byte of `forwarded` crosses the node link once
more. `direct-tls` is `direct` over HTTPS: what TLS over TCP costs the same
node, to weigh the QUIC link against. The link is the loopback interface: the numbers say what the two
processes can do, not what a network card adds. Put --work on a tmpfs, or the
disk is what is measured. The CPU time of both nodes per GB is printed too: it
says what forwarding costs where the three parties do not share one machine.

Usage: throughput.py --bin target/release-fast/tentaflow --work /dev/shm/DIR
                     [--cpus-entry 0-3] [--cpus-home 4-7] [--cpus-client 8-15]
                     [--duration 8s]
                     [--streams 1,8,32] [--size 64MiB]
"""
import argparse
import os
import re
import subprocess
import sys
import time

from run import Cluster, check, wait_for
from nodes import pair

WARP = "minio/warp:v1.3.1"


def cpu_seconds(node):
    """User and system time the node's process has used."""
    fields = open(f"/proc/{node.proc.pid}/stat").read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def moved(cl, home):
    """Bytes the home has taken and given, from its access log (written in
    batches, so a moment after the last request)."""
    time.sleep(3)
    return home.query("SELECT COALESCE(SUM(bytes_in + bytes_out), 0) FROM records",
                      db=home.access_log(cl.inst))[0][0]


def warp(cl, node, tls, op, streams, a):
    cmd = ["docker", "run", "--rm", "--network", "host"]
    if a.cpus_client:
        cmd += ["--cpuset-cpus", a.cpus_client]
    port = node.s3_port if tls else node.plain_port
    cmd += [WARP, op, "--host", f"{node.host}:{port}", "--access-key", cl.key[0],
            "--secret-key", cl.key[1], "--bucket", "far", "--lookup", "path", "--no-color",
            "--obj.size", a.size, "--concurrent", str(streams), "--disable-multipart",
            "--disable-sha256-payload", "--duration", a.duration]
    if tls:
        cmd += ["--tls", "--insecure"]
    if op == "get":
        cmd += ["--objects", "32"]
    r = subprocess.run(cmd, capture_output=True, text=True)
    found = re.findall(r"Average: ([0-9.]+) ([KMG]iB)/s", r.stdout)
    errors = re.findall(r"Errors?: ?(\d+)", r.stdout)
    check(r.returncode == 0 and found, f"warp {op}: {r.stdout[-800:]} {r.stderr[-800:]}")
    value, unit = found[0]
    return float(value) * {"KiB": 2**10, "MiB": 2**20, "GiB": 2**30}[unit] / 1e6, errors


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True)
    ap.add_argument("--work", required=True)
    ap.add_argument("--base-port", type=int, default=19440)
    ap.add_argument("--cpus-entry")
    ap.add_argument("--cpus-home")
    ap.add_argument("--cpus-client")
    ap.add_argument("--duration", default="8s")
    ap.add_argument("--streams", default="1,8,32")
    ap.add_argument("--size", default="64MiB")
    a = ap.parse_args()
    wrap = [["taskset", "-c", c] if c else [] for c in (a.cpus_entry, a.cpus_home, None)]
    cl = Cluster(a.bin, a.work, a.base_port, wrap)
    entry, home = cl.a, cl.b
    try:
        for n in (entry, home):
            n.prepare()
            n.start()
        pair(entry, home)
        cl.install()
        cl.key = cl.service_key("throughput", create_buckets=True)
        cl.join(home)
        wait_for("the new host announced", lambda: cl.hosts(entry).get(home.node_id))
        cl.approve(entry, home)
        wait_for("the second host runs", lambda: cl.status(home)["running"])
        cl.bucket_on(entry, "far", home)
        wait_for("both know the bucket", lambda: all(cl.knows(n, "far", home) for n in (entry, home)))
        for op in ("put", "get"):
            for streams in map(int, a.streams.split(",")):
                rate = {}
                for name, node, tls in (("direct", home, False), ("direct-tls", home, True),
                                        ("forwarded", entry, False)):
                    bytes0, cpu0 = moved(cl, home), [cpu_seconds(n) for n in (entry, home)]
                    rate[name], errors = warp(cl, node, tls, op, streams, a)
                    check(not any(map(int, errors)), f"warp {op} {name}: errors {errors}")
                    cpu = [cpu_seconds(n) - c for n, c in zip((entry, home), cpu0)]
                    gb = (moved(cl, home) - bytes0) / 1e9
                    print(f"METRIC cluster {op} {a.size} x{streams} {name}: {rate[name]:.0f} MB/s, "
                          f"CPU per GB: entry {cpu[0] / gb:.2f} s, home {cpu[1] / gb:.2f} s", flush=True)
                print(f"METRIC cluster {op} {a.size} x{streams} forwarded/direct: "
                      f"{rate['forwarded'] / rate['direct']:.2f}", flush=True)
    finally:
        for n in (entry, home):
            n.stop()
    return 0


if __name__ == "__main__":
    sys.exit(main())
