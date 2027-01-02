#!/usr/bin/env python3
"""Print a --trace Perfetto file's per-task CPU time and hottest functions.

Usage: trace-view.py [--print] FILE.json

The emulator's --trace writes Chrome Trace Event JSON. This summarises it:
total time per thread (task) and the top functions by self time, without
needing a Perfetto UI. Exits 1 on a missing/unparseable file.
"""
import json
import sys
from collections import defaultdict


def main() -> int:
    args = [a for a in sys.argv[1:] if a != "--print"]
    if len(args) != 1:
        print("usage: trace-view.py [--print] FILE.json", file=sys.stderr)
        return 2
    try:
        with open(args[0], encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError) as e:
        print(f"trace-view: {e}", file=sys.stderr)
        return 1
    events = data.get("traceEvents", data) if isinstance(data, dict) else data
    by_thread = defaultdict(float)
    by_fn = defaultdict(float)
    count = 0
    for ev in events:
        if ev.get("ph") != "X":
            continue
        dur = float(ev.get("dur", 0) or 0)
        tid = ev.get("tid", ev.get("name", "?"))
        name = ev.get("name", "?")
        by_thread[str(tid)] += dur
        by_fn[str(name)] += dur
        count += 1
    if count == 0:
        print("trace-view: no complete (X) events found", file=sys.stderr)
        return 1
    total = sum(by_thread.values())
    print(f"{args[0]}: {count} events, {total / 1e6:.3f}s of traced span")
    print("\nper thread (task):")
    for tid, us in sorted(by_thread.items(), key=lambda kv: -kv[1]):
        print(f"  {tid:>24} {us / 1e3:9.3f} ms  {100 * us / total:5.1f}%")
    print("\nhottest functions (self span):")
    for name, us in sorted(by_fn.items(), key=lambda kv: -kv[1])[:20]:
        print(f"  {name:>40} {us / 1e3:9.3f} ms  {100 * us / total:5.1f}%")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
