#!/usr/bin/env python3
"""Pixel-diff for Go-vs-Rust parity screenshots.

Run with -I (isolated mode) so nothing next to the images can be imported:

    python3 -I crates/caution-demo/tools/pixdiff.py A.png B.png  [-o OUTDIR]
    python3 -I crates/caution-demo/tools/pixdiff.py DIR_A DIR_B  [-o OUTDIR] [--json report.json]

Directory mode pairs files by name (A/x.png <-> B/x.png) and reports each pair.

Per image it prints two kinds of numbers:

* per-pixel: mean and max absolute channel difference (0..255, max over RGB per
  pixel), and the share of pixels whose difference is above --tol (default 8);
* caution's own goldens metric (cmd/goldens/diff.go, copied 1:1): 32-px cells,
  per-cell mean colour, soft% (cells > 12), hard% (cells > 48), the largest
  4-connected blob of soft cells, p50/p95/max of cell deltas, and the same
  ok/DRIFT verdict (hard <= 0.1%, blob <= 6, soft <= 0.5%).

For every pair it writes OUTDIR/<name>-heat.png: A | B | heatmap, where the
heatmap is B dimmed to 35% with per-pixel differences painted black->red->yellow->white.

Needs numpy and Pillow. Exit status 1 if any pair drifts or sizes mismatch.
"""
import argparse
import json
import os
import sys

import numpy as np
from PIL import Image

CELL = 32
SOFT_TOL, HARD_TOL = 12, 48
MAX_HARD, MAX_BLOB, MAX_SOFT = 0.1, 6, 0.5


def load(path):
    return np.asarray(Image.open(path).convert("RGB"), dtype=np.int16)


def largest_blob(mask):
    gh, gw = mask.shape
    seen = np.zeros_like(mask, dtype=bool)
    best = 0
    for y0 in range(gh):
        for x0 in range(gw):
            if seen[y0, x0] or not mask[y0, x0]:
                continue
            seen[y0, x0] = True
            stack, size = [(y0, x0)], 0
            while stack:
                y, x = stack.pop()
                size += 1
                for ny, nx in ((y, x - 1), (y, x + 1), (y - 1, x), (y + 1, x)):
                    if 0 <= ny < gh and 0 <= nx < gw and mask[ny, nx] and not seen[ny, nx]:
                        seen[ny, nx] = True
                        stack.append((ny, nx))
            best = max(best, size)
    return best


def cell_means(img):
    h, w, _ = img.shape
    gh, gw = (h + CELL - 1) // CELL, (w + CELL - 1) // CELL
    pad = np.zeros((gh * CELL, gw * CELL, 3), dtype=np.float64)
    cnt = np.zeros((gh * CELL, gw * CELL), dtype=np.float64)
    pad[:h, :w] = img
    cnt[:h, :w] = 1
    s = pad.reshape(gh, CELL, gw, CELL, 3).sum(axis=(1, 3))
    n = cnt.reshape(gh, CELL, gw, CELL).sum(axis=(1, 3))
    return s / n[..., None]


def heat_colour(d):
    """0..255 diff -> RGB ramp black -> red -> yellow -> white."""
    t = np.clip(d / 64.0, 0, 1)  # saturate at 64 so small drift is visible
    r = np.clip(t * 3, 0, 1)
    g = np.clip(t * 3 - 1, 0, 1)
    b = np.clip(t * 3 - 2, 0, 1)
    return np.stack([r, g, b], axis=-1) * 255


def diff(a_path, b_path, out_dir, name, tol):
    a, b = load(a_path), load(b_path)
    if a.shape != b.shape:
        return {"name": name, "error": f"size mismatch {a.shape[1]}x{a.shape[0]} vs {b.shape[1]}x{b.shape[0]}",
                "verdict": "DRIFT"}
    px = np.abs(a - b).max(axis=2).astype(np.float64)
    cd = np.abs(cell_means(a) - cell_means(b)).max(axis=2)
    flat = np.sort(cd.ravel())
    res = {
        "name": name,
        "size": [int(a.shape[1]), int(a.shape[0])],
        "mean": float(px.mean()),
        "max": int(px.max()),
        "over_tol_pct": float(100 * (px > tol).mean()),
        "soft_pct": float(100 * (cd > SOFT_TOL).mean()),
        "hard_pct": float(100 * (cd > HARD_TOL).mean()),
        "blob": int(largest_blob(cd > SOFT_TOL)),
        "cell_p50": float(flat[len(flat) // 2]),
        "cell_p95": float(flat[len(flat) * 95 // 100]),
        "cell_max": float(flat[-1]),
    }
    res["verdict"] = "ok" if (res["hard_pct"] <= MAX_HARD and res["blob"] <= MAX_BLOB
                              and res["soft_pct"] <= MAX_SOFT) else "DRIFT"
    if out_dir:
        h, w = px.shape
        gut = 16
        canvas = np.full((h, w * 3 + gut * 2, 3), (24, 24, 28), dtype=np.float64)
        canvas[:, :w] = a
        canvas[:, w + gut:2 * w + gut] = b
        dim = b * 0.35
        hot = heat_colour(px)
        alpha = (px > 0)[..., None] * 0.85
        canvas[:, 2 * (w + gut):] = dim * (1 - alpha) + hot * alpha
        p = os.path.join(out_dir, name + "-heat.png")
        Image.fromarray(canvas.astype(np.uint8)).save(p, optimize=True)
        res["heatmap"] = p
    return res


def pairs(a, b):
    if os.path.isdir(a) and os.path.isdir(b):
        names = sorted(n for n in os.listdir(a) if n.lower().endswith(".png"))
        for n in names:
            stem = n[:-4]
            if os.path.exists(os.path.join(b, n)):
                yield stem, os.path.join(a, n), os.path.join(b, n)
            else:
                yield stem, os.path.join(a, n), None
    else:
        yield os.path.splitext(os.path.basename(b))[0], a, b


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("a", help="reference PNG or directory (Go baseline)")
    ap.add_argument("b", help="candidate PNG or directory (Rust port)")
    ap.add_argument("-o", "--out", default="pixdiff-out", help="heatmap directory ('' to skip)")
    ap.add_argument("--tol", type=int, default=8, help="per-pixel tolerance for over_tol_pct")
    ap.add_argument("--json", help="write all results here")
    args = ap.parse_args()
    if args.out:
        os.makedirs(args.out, exist_ok=True)
    results = []
    print(f"{'image':28} {'mean':>6} {'max':>4} {'>tol%':>7} {'soft%':>7} {'hard%':>7} {'blob':>5} "
          f"{'p50':>5} {'p95':>5} {'cmax':>6}  verdict")
    for name, pa, pb in pairs(args.a, args.b):
        if pb is None:
            r = {"name": name, "error": "missing in B", "verdict": "DRIFT"}
        else:
            r = diff(pa, pb, args.out, name, args.tol)
        results.append(r)
        if "error" in r:
            print(f"{name:28} {r['error']}  DRIFT")
        else:
            print(f"{name:28} {r['mean']:6.2f} {r['max']:4d} {r['over_tol_pct']:7.3f} {r['soft_pct']:7.2f} "
                  f"{r['hard_pct']:7.2f} {r['blob']:5d} {r['cell_p50']:5.1f} {r['cell_p95']:5.1f} "
                  f"{r['cell_max']:6.1f}  {r['verdict']}")
    if args.json:
        with open(args.json, "w") as f:
            json.dump(results, f, indent=1)
    sys.exit(1 if any(r["verdict"] != "ok" for r in results) else 0)


if __name__ == "__main__":
    main()
