#!/bin/sh
# Regenerate every Go baseline in crates/caution-demo/baseline/ without touching
# the Switchboard repo or the read-only Go module cache. All scratch goes to $WORK.
#
#   crates/caution-demo/tools/capture-go-baselines.sh [shots|goldens|bench|all]
#
# Needs: go, Google Chrome (goldens' browser half), python3 with numpy+Pillow.
# No credentials, no network logins. Switchboard runs with -demo and a scratch HOME.
set -eu
WHAT=${1:-all}
HERE=$(cd "$(dirname "$0")/.." && pwd)            # crates/caution-demo
OUT=$HERE/baseline
WORK=${WORK:-/tmp/cparity}
SB=${SB:-$(cd "$HERE/../../../go" && pwd)}
MOD=${MOD:-$(go env GOMODCACHE)/github.com/nullentropy/caution@v1.9.3}
export GOWORK=off
mkdir -p "$WORK" "$OUT"

# Writable copy of caution (goldens and benches write build output/bundles).
if [ ! -d "$WORK/caution" ]; then
  cp -R "$MOD" "$WORK/caution" && chmod -R u+w "$WORK/caution"
fi

shots() {
  # Switchboard has no -shot flag, so build it against a copy of caution whose
  # native.Run also reads CAUTION_SHOT/CAUTION_SETTLE/CAUTION_W/CAUTION_H/CAUTION_CLICKS.
  # The copy is wired in with an out-of-tree go.work (GOWORK=...), so the
  # Switchboard checkout is not modified.
  rm -rf "$WORK/caution-shot" && cp -R "$WORK/caution" "$WORK/caution-shot"
  python3 -I - "$WORK/caution-shot/native/native.go" <<'EOF'
import sys
p = sys.argv[1]; s = open(p).read()
s = s.replace('import (\n', 'import (\n\t"strconv"\n', 1)
s = s.replace('func Run(mount caution.MountFunc, o Options) error {\n', '''func Run(mount caution.MountFunc, o Options) error {
	if v := os.Getenv("CAUTION_SHOT"); v != "" {
		o.Shot = v
		if s, err := strconv.ParseFloat(os.Getenv("CAUTION_SETTLE"), 64); err == nil {
			o.SettleMs = s
		}
		if w, err := strconv.Atoi(os.Getenv("CAUTION_W")); err == nil {
			o.W = w
		}
		if h, err := strconv.Atoi(os.Getenv("CAUTION_H")); err == nil {
			o.H = h
		}
		o.Clicks = os.Getenv("CAUTION_CLICKS")
	}
''', 1)
open(p, 'w').write(s)
EOF
  mkdir -p "$WORK/sbwork" "$WORK/home" "$OUT/switchboard" "$OUT/sbscenes"
  printf 'go %s\nuse %s\nreplace github.com/nullentropy/caution v1.9.3 => %s\n' \
    "$(awk '/^go /{print $2}' "$SB/go.mod")" "$SB" "$WORK/caution-shot" > "$WORK/sbwork/go.work"
  (cd "$SB" && GOWORK="$WORK/sbwork/go.work" go build -o "$WORK/sb-go-shot" .)
  shot() { # name w h settle [clicks]
    HOME="$WORK/home" CAUTION_SHOT="$OUT/switchboard/$1.png" CAUTION_W=$2 CAUTION_H=$3 \
      CAUTION_SETTLE=$4 CAUTION_CLICKS="${5:-}" "$WORK/sb-go-shot" -demo >/dev/null 2>&1
    echo "wrote switchboard/$1.png"
  }
  shot demo-1320x860-run1 1320 860 4000
  shot demo-1320x860-run2 1320 860 4000
  shot demo-1000x700 1000 700 4000
  shot demo-1320x860-open-session 1320 860 5000 "200,367@3500"

  # Switchboard widgets the goldens scenes do not cover (go/sbscenes).
  (cd "$HERE/go" && go build -o "$WORK/sbscenes" ./sbscenes)
  for s in sb-chrome sb-overlay sb-fx sb-termgrid sb-compact; do
    "$WORK/sbscenes" -scene $s -shot "$OUT/sbscenes/$s.png" >/dev/null 2>&1
    echo "wrote sbscenes/$s.png"
  done
}

goldens() {
  mkdir -p "$OUT/goldens"
  (cd "$WORK/caution" && go run ./cmd/goldens -out "$WORK/goldens-out") | grep -v '"level"' | tee "$OUT/goldens.txt"
  for f in "$WORK"/goldens-out/*-native.png; do
    cp "$f" "$OUT/goldens/$(basename "$f" -native.png).png"
  done
}

bench() {
  cd "$WORK/caution"
  go test -run '^$' -bench . -benchmem -count 10 ./terminal/ui/ ./terminal/gfx/ | tee "$OUT/bench-go.txt"
  go build -o "$WORK/damageprobe" ./cmd/damageprobe && "$WORK/damageprobe" | tee "$OUT/damageprobe-go.txt"
  go build -o "$WORK/loopprobe" ./cmd/loopprobe
  for m in "" -leaks -browser "-present -fullscreen=false"; do
    # shellcheck disable=SC2086
    "$WORK/loopprobe" $m 2>&1 | tee "$OUT/loopprobe-go$(echo "$m" | tr ' =' '__').txt" || true
  done
}

case $WHAT in
  shots) shots ;; goldens) goldens ;; bench) bench ;;
  all) shots; goldens; bench ;;
  *) echo "usage: $0 [shots|goldens|bench|all]" >&2; exit 2 ;;
esac
