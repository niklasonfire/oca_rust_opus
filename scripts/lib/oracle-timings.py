#!/usr/bin/env python3
"""Extract per-test verdicts and timings from the pinned suite's console."""

import re
import sys

TEST = re.compile(
    r"\b(CheckTree|CheckPath|CheckRoleMap|Locking|PropertyChanges|CheckCallbackMethod)\b"
)
VERDICT = re.compile(r"\b(OK|failed|Test times out\.)", re.IGNORECASE)
TIME = re.compile(r"(\d+(?:\.\d+)?)\s*(ms|s)\b")
COLOR = re.compile(r"\x1b\[[0-9;]*m")


def timings(lines):
    passes = {}
    results = []
    phase = None
    for line in lines:
        line = COLOR.sub("", line)
        if "Testing device at " in line:
            phase = "fragmented" if "with packet fragmentation" in line else "plain"
        test = TEST.search(line)
        if not test:
            continue
        verdict = VERDICT.search(line, test.end())
        if not verdict:
            continue
        name = test[1]
        run = passes.get(name, 0)
        passes[name] = run + 1
        attempt = phase or (("plain", "fragmented")[run] if run < 2 else str(run + 1))
        time = TIME.search(line, test.end())
        ms = round(float(time[1]) * (1000 if time[2] == "s" else 1)) if time else "-"
        state = "timeout" if verdict[1].lower().startswith("test times") else verdict[1].lower()
        results.append(f"{attempt}.{name}:{state}@{ms}")
    return ",".join(results) or "unavailable"


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8", errors="replace") as log:
        print(timings(log))
