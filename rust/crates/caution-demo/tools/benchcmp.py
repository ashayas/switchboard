#!/usr/bin/env python3
"""Compare the Rust frame benches against the Go baseline table in baseline/BASELINE.md.

    cargo bench -p caution-demo --bench frame [--features ui-bench]
    python3 -I crates/caution-demo/tools/benchcmp.py [--target DIR] [--baseline FILE]

Rust time is criterion's median (target/criterion/<Name>/new/estimates.json). Rust B/op and
allocs/op come from the bench's counting allocator (target/criterion/caution-demo-allocs.json).
Go numbers are parsed from the "Frame-time benchmarks" table in BASELINE.md (median and min ns/op,
B/op, allocs/op). Standard library only. The exit status is 1 if any measured bench is slower than
Go's *min* or allocates more per op than Go.
"""
import argparse
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))  # crates/caution-demo
NAMES = ["BuildFrameFull", "BuildFrameOneLabel", "BuildFrameClean", "LayoutOnly", "PaintOnly",
         "DiffDamageClean", "DiffDamageMoved"]


def go_baseline(path):
    rows = {}
    for line in open(path, encoding="utf-8"):
        m = re.match(r"\|\s*(?:ui|gfx) (\w+)\s*\|([^|]+)\|([^|]+)\|([^|]+)\|([^|]+)\|([^|]+)\|", line)
        if not m:
            continue
        num = lambda s: float(s.strip().replace(",", ""))
        rows[m[1]] = {"median": num(m[2]), "min": num(m[3]), "bytes": num(m[5]), "allocs": num(m[6])}
    return rows


def default_target():
    if os.environ.get("CARGO_TARGET_DIR"):
        return os.environ["CARGO_TARGET_DIR"]
    return os.path.join(HERE, "..", "..", "target")


def rust_results(target):
    crit = os.path.join(target, "criterion")
    out = {}
    for n in NAMES:
        p = os.path.join(crit, n, "new", "estimates.json")
        if os.path.exists(p):
            est = json.load(open(p))
            out[n] = {"median": est["median"]["point_estimate"]}
    ap = os.path.join(crit, "caution-demo-allocs.json")
    if os.path.exists(ap):
        for a in json.load(open(ap)):
            out.setdefault(a["name"], {}).update(bytes=a["bytes_per_op"], allocs=a["allocs_per_op"])
    return out


def fmt(v, spec):
    return "-" if v is None else format(v, spec)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--target", default=default_target(), help="cargo target dir (default $CARGO_TARGET_DIR or ./target)")
    ap.add_argument("--baseline", default=os.path.join(HERE, "baseline", "BASELINE.md"))
    args = ap.parse_args()
    go = go_baseline(args.baseline)
    rs = rust_results(args.target)
    if not go:
        sys.exit(f"no Go bench table found in {args.baseline}")

    hdr = (f"{'benchmark':20} {'go med ns':>11} {'go min ns':>11} {'rust med ns':>12} {'rust/go-min':>11}"
           f" {'go B/op':>10} {'rust B/op':>10} {'go allocs':>9} {'rust allocs':>11}  verdict")
    print(hdr)
    print("-" * len(hdr))
    bad = 0
    for n in NAMES:
        g, r = go.get(n, {}), rs.get(n, {})
        rm, gmin = r.get("median"), g.get("min")
        ratio = rm / gmin if rm is not None and gmin else None
        verdict = "not run"
        if rm is not None or "allocs" in r:
            fails = []
            if ratio is not None and ratio > 1.0:
                fails.append("slower")
            if r.get("bytes") is not None and r["bytes"] > g.get("bytes", float("inf")):
                fails.append("more B")
            if r.get("allocs") is not None and r["allocs"] > g.get("allocs", float("inf")):
                fails.append("more allocs")
            verdict = "ok" if not fails else "WORSE: " + ", ".join(fails)
            bad += bool(fails)
        print(f"{n:20} {fmt(g.get('median'), ',.0f'):>11} {fmt(gmin, ',.0f'):>11} {fmt(rm, ',.0f'):>12}"
              f" {fmt(ratio, '.2f'):>11} {fmt(g.get('bytes'), ',.0f'):>10} {fmt(r.get('bytes'), ',.0f'):>10}"
              f" {fmt(g.get('allocs'), ',.0f'):>9} {fmt(r.get('allocs'), ',.2f'):>11}  {verdict}")
    print(f"\nRust: {args.target}/criterion   Go: {args.baseline}")
    print("Go timings were taken under load (see BASELINE.md). Rerun both back to back on a quiet machine before calling a result final.")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
