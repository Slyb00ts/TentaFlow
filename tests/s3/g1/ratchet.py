"""G1 verdict from the s3-tests JUnit report and the ratchet list.

Every test in tests/s3/s3tests-pass.txt must pass (a ratchet test that fails
is a regression). Tests that pass but are not on the list are reported as new
passes; `S3_GATES_UPDATE_RATCHET=1` writes the new list (only without
regressions). Only a full run against the devserver writes it, the server the
list is kept for: a binary run judges a smaller list (P4/P18 deselections) and
a partial run did not run everything. Per-category numbers cover the milestone
categories of plan 11.3.
"""
import os
import sys
import xml.etree.ElementTree as ET

out = sys.argv[1]
partial = len(sys.argv) > 2 and sys.argv[2] != ""
root = ET.parse(os.path.join(out, "junit.xml")).getroot()
status = {}
for tc in root.iter("testcase"):
    path = tc.get("classname", "").replace(".", "/")
    tid = f"{path}.py::{tc.get('name')}"
    kinds = {c.tag for c in tc}
    if "failure" in kinds or "error" in kinds:
        status[tid] = "fail"
    elif "skipped" in kinds:
        status[tid] = "skip"
    else:
        status[tid] = "pass"

def read_list(path):
    try:
        with open(path) as f:
            return {l.split()[0] for l in f if l.strip() and not l.startswith("#")}
    except FileNotFoundError:
        return set()

ratchet = read_list("/gates/s3tests-pass.txt")
# Deselected on the TentaFlow binary by plan decision P4 and owner decision
# P18 (run on devserver).
if os.environ.get("S3_SERVER_KIND") == "tentaflow":
    ratchet -= read_list("/gates/s3tests-p4-deselect.txt")
    ratchet -= read_list("/gates/s3tests-p18-deselect.txt")
passed = {t for t, s in status.items() if s == "pass"}
failed = sorted(t for t, s in status.items() if s == "fail")
skipped = sum(1 for s in status.values() if s == "skip")
# A partial run (S3_G1_SELECT) judges only the ratchet tests it ran.
regressions = sorted((ratchet & set(status)) - passed if partial else ratchet - passed)
new = sorted(passed - ratchet)

print(f"METRIC g1 run={len(status)} passed={len(passed)} failed={len(failed)} skipped={skipped} "
      f"ratchet={len(ratchet)} new_passes={len(new)}")
for m in ["list_objects_v2", "checksum", "conditional_write", "copy", "auth_aws4"]:
    ids = read_list(os.path.join(out, f"cat-{m}.txt"))
    p = len(ids & passed)
    failing = sorted(i.split('::')[-1] for i in ids - passed)
    more = f" and {len(failing) - 12} more" if len(failing) > 12 else ""
    print(f"METRIC g1 category {m}: {p}/{len(ids)} pass"
          + (f" (failing: {', '.join(failing[:12])}{more})" if failing else ""))
with open(os.path.join(out, "failed.txt"), "w") as f:
    f.write("\n".join(failed) + "\n")
for t in new:
    print(f"NOTE g1 new pass (not in the ratchet): {t}")
for t in regressions:
    print(f"NOTE g1 regression: {t} ({status.get(t, 'not run')})")

if not passed:
    print(f"RESULT g1.ratchet FAIL no test passed ({len(status)} ran): setup or server broken")
elif not ratchet and os.environ.get("S3_GATES_UPDATE_RATCHET") != "1":
    print("RESULT g1.ratchet FAIL tests/s3/s3tests-pass.txt is empty, nothing is guarded; "
          "seed it with S3_GATES_UPDATE_RATCHET=1")
elif regressions:
    print(f"RESULT g1.ratchet FAIL {len(regressions)} of {len(ratchet)} ratchet tests do not pass")
else:
    print(f"RESULT g1.ratchet PASS {len(ratchet)} ratchet tests pass, {len(new)} new passes, "
          f"{len(failed)} failing outside the ratchet")
if partial or os.environ.get("S3_SERVER_KIND", "devserver") != "devserver":
    sys.exit(0)
with open(os.path.join(out, "ratchet-new.txt"), "w") as f:
    f.write("# ceph/s3-tests ids that must pass (G1 ratchet, scripts/s3-gates.sh).\n")
    f.write("# Grows with S3_GATES_UPDATE_RATCHET=1; a listed test that fails is a FAIL.\n")
    f.write("\n".join(sorted(passed | ratchet)) + "\n")
