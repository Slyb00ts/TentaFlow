# ============ File: acceptance.py - Offline message-level audit of annotated inputs and actual protected text. ============
import argparse
from collections import Counter
import json
from math import exp, fsum, lgamma, log
from pathlib import Path
import re
import sys

TOKEN = re.compile(r"(?:\[\[[A-Z][A-Z0-9_]{0,40}_[A-Za-z0-9-]{1,48}\]\]|\[ukryto\]|)")


def require(valid):
    if not valid:
        raise ValueError("Invalid input")


def intervals(rows, width, original):
    require(type(rows) is list)
    cursor = 0
    for row in rows:
        require(type(row) is list and len(row) == width)
        a, b = row[:2]
        require(type(a) is int and type(b) is int and cursor <= a < b <= len(original))
        if width == 2:
            require(bool(original[a:b].strip()))
        cursor = b
        yield row


def verify(record):
    require(type(record) is dict)
    state = record["state"]
    require(state in ("auto", "review", "blocked"))
    text = record["original"]
    require(type(text) is str)
    text.encode("utf-8")
    gold = list(intervals(record["expected"], 2, text))
    metrics = Counter({"total": 1, "positive" if gold else "negative": 1, state: 1})
    if state != "auto":
        require(record.get("actual") is None and not record.get("replacements"))
        metrics["positive_not_automatic" if gold else "negative_not_automatic"] = 1
        return metrics
    require(type(record["actual"]) is str)
    reference = bytearray(len(text))
    covered = bytearray(len(text))
    for a, b in gold:
        reference[a:b] = b"\1" * (b-a)
    cursor = 0
    pieces = []
    for a, b, marker in intervals(record["replacements"], 3, text):
        require(type(marker) is str and TOKEN.fullmatch(marker) is not None)
        require(not marker or marker not in text)
        pieces.extend((text[cursor:a], marker))
        cursor = b
        covered[a:b] = b"\1" * (b-a)
    pieces.append(text[cursor:])
    differs = "".join(pieces).encode("utf-8") != record["actual"].encode("utf-8")
    missed = any(ref and not hit and not ch.isspace()
                 for ref, hit, ch in zip(reference, covered, text, strict=True))
    excess = any(hit and not ref for ref, hit in zip(reference, covered, strict=True))
    metrics["actual_mismatch"] = int(differs)
    metrics["outside_pii"] = int(excess)
    metrics["missed"] = int(missed)
    metrics["complete_auto_positive"] = int(bool(gold) and not missed and not differs)
    metrics["correct_auto"] = int(not missed and not differs and not excess)
    return metrics


def exact_tail(n, failures):
    # Upper tail of successes under the boundary p=0.995, evaluated in the log domain.
    if not n or failures*200 > n:
        return None
    def terms():
        for k in range(failures+1):
            yield (lgamma(n+1)-lgamma(k+1)-lgamma(n-k+1)
                   + k * log(.005) + (n-k) * log(.995))
    top = max(terms())
    return top + log(fsum(exp(v-top) for v in terms()))


def summary(data):
    n = data["positive"]
    failures = n - data["complete_auto_positive"]
    log_p = exact_tail(n, failures)
    unchanged = data["outside_pii"] == data["actual_mismatch"] == 0
    result = {k: data[k] for k in ("total", "positive", "negative", "auto", "review", "blocked",
                                   "positive_not_automatic", "negative_not_automatic", "missed",
                                   "actual_mismatch", "outside_pii", "complete_auto_positive", "correct_auto")}
    result.update(
        coverage_percent=round(100*(n-failures)/n, 6) if n else None,
        allowed_failures=n//200, failures=failures, integrity_pass=unchanged,
        observed_threshold_pass=bool(n and failures*200 <= n and unchanged),
        # This is conditional on a representative, independent sample and a frozen policy.
        evidence_95_if_independent=bool(unchanged and log_p is not None and log_p <= log(.05))
    )
    return result


def main():
    parser = argparse.ArgumentParser(description="Evaluate locally. Reports contain only aggregate counts.")
    parser.add_argument("file", type=Path)
    args = parser.parse_args()
    counts = Counter()
    line = 0
    try:
        with args.file.open("rb") as stream:
            for line, raw in enumerate(stream, start=1):
                counts.update(verify(json.loads(raw.decode("utf-8"))))
        require(line > 0)
    except (OSError, ValueError, KeyError, TypeError, RecursionError):
        print(f"Input rejected at record {line}. Contents withheld.", file=sys.stderr)
        return 2
    result = summary(counts)
    print(json.dumps(result, indent=2))
    return 0 if result["observed_threshold_pass"] else 1


if __name__ == "__main__":
    sys.exit(main())
