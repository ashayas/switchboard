#!/bin/sh
# THEME picks the theme for every shot: Graphite (default), Paper, Phosphor, Amber or Gruvbox.
set -eu
out=${1:?usage: [THEME=name] scripts/shoot.sh OUTDIR [WIDTH HEIGHT]}
w=${2:-1440}
h=${3:-900}
theme=${THEME:-Graphite}
case $theme in
Graphite) tx=570 ty=399 ;;
Paper) tx=731 ty=399 ;;
Phosphor) tx=892 ty=399 ;;
Amber) tx=1053 ty=399 ;;
Gruvbox) tx=570 ty=513 ;;
*) echo "unknown THEME $theme" >&2; exit 2 ;;
esac
cd "$(dirname "$0")/.."
mkdir -p "$out"
bin=$(mktemp -d)
go build -o "$bin/switchboard" .
go build -o "$bin/term" github.com/nullentropy/caution/cmd/term
go build -o "$bin/tokenproxy" ./scripts/tokenproxy
port=$((20000 + $$ % 10000))
ms() { perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'; }
"$bin/switchboard" -demo -addr "127.0.0.1:$port" >"$out/server.log" 2>&1 &
pid=$!
t0=$(ms)
trap 'kill $pid 2>/dev/null; pkill -f "$bin/tokenproxy"; rm -rf "$bin"' EXIT
# -addr only accepts connections carrying the token the server prints, and term can't send it, so term goes through tokenproxy.
signin() {
	t=""
	for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
		t=$(grep -o "http://127.0.0.1:$1/?token=[0-9a-f]*" "$out/server.log" | tail -1)
		[ -n "$t" ] && break
		sleep 0.2
	done
	"$bin/tokenproxy" -listen "127.0.0.1:$(($1 + 100))" -target "$t" 2>>"$out/server.log" &
	sleep 0.3
	url="ws://127.0.0.1:$(($1 + 100))/ws"
}
sleep 1
signin $port
shot() { name=$1; shift; "$bin/term" -url "$url" -shot "$out/$name.png" -w "$w" -h "$h" "$@" >/dev/null; }
# -demo ignores -state, so pick the theme card on Settings' Appearance tab.
# The server keeps the theme, so every later shot against it uses it.
settheme() {
	"$bin/term" -url "$url" -shot "$bin/theme.png" -w 1440 -h 900 -settle 3000 \
		-clicks "menu:2@1200;key:cmd+2@1600;$tx,$ty@2100;1113,773@2600" >/dev/null
}
settheme
# The demo's timeline is seeded and runs from server start. From about 5.9s to 7.8s
# all five sessions are working and none changes, so a wall shot aimed at 6.8s
# catches no relayout or fade.
shot wall -settle $((6800 - ($(ms) - t0)))
# Clicked about 11s in, while flaky-ci waits beside sso-callback, so fix-login-redirect is the first working tile.
shot session-working -settle 5000 -clicks "250,450@3200"
shot session-diff -settle 6000 -clicks "400,215@3200;330,297@4800"
shot wall-later -settle 20000
shot new -settle 4500 -clicks "$((w - 30)),30@3200"
shot dispatcher -settle 5000 -clicks "400,$((h - 75))@3200"
shot session-waiting -settle 5000 -clicks "400,215@3200"
shot goal-filter -settle 5000 -clicks "110,100@3200"
"$bin/term" -url "$url" -shot "$bin/ui.png" -w 1440 -h 900 -settle 3600 \
	-clicks "menu:2@1200;key:cmd+2@1600;1010,610@2100;943,666@2600;1113,773@3100" >/dev/null
shot interface -settle 5500
state=$(mktemp -d)
printf '{"settings":{"theme":"%s","sounds":true,"mode":"default"},"sessions":[]}\n' "$theme" >"$state/state.json"
"$bin/switchboard" -state "$state/state.json" -claude /usr/bin/true -addr "127.0.0.1:$((port + 1))" >>"$out/server.log" 2>&1 &
pid2=$!
trap 'kill $pid $pid2 2>/dev/null; pkill -f "$bin/tokenproxy"; rm -rf "$bin" "$state"' EXIT
sleep 2
signin $((port + 1))
shot empty -settle 3000
kill $pid2 2>/dev/null
"$bin/switchboard" -demo -demo-sessions 20 -addr "127.0.0.1:$((port + 2))" >>"$out/server.log" 2>&1 &
pid3=$!
trap 'kill $pid $pid2 $pid3 2>/dev/null; pkill -f "$bin/tokenproxy"; rm -rf "$bin" "$state"' EXIT
sleep 2
signin $((port + 2))
settheme
shot many -settle 12000
echo "screenshots in $out"
