#!/bin/sh
# Records the docs page's clips and stills into docs/video and docs/img. Needs ffmpeg (libx264, libvpx-vp9), cwebp,
# Node 22 or later and Google Chrome. term has no frame capture, so this builds it from the caution module with
# scripts/record.patch applied. Every recording runs against -demo, whose sessions, hosts and operators are made up.
# Then scripts/diorama.mjs sets each recording on a tilted window in headless Chrome, frame by frame.
set -eu
cd "$(dirname "$0")/.."
vid=${1:-docs/video}
img=${2:-docs/img}
rate=25
mkdir -p "$vid" "$img"
work=$(mktemp -d)
trap 'pkill -f "$work/switchboard" 2>/dev/null; pkill -f "$work/tokenproxy" 2>/dev/null; rm -rf "$work"' EXIT
go build -p 4 -o "$work/switchboard" .
go build -o "$work/tokenproxy" ./scripts/tokenproxy
cp -R "$(go list -m -f '{{.Dir}}' github.com/nullentropy/caution)" "$work/caution"
chmod -R u+w "$work/caution"
patch -s -d "$work/caution" -p1 <scripts/record.patch
(cd "$work/caution" && go build -p 4 -o "$work/term" ./cmd/term)
port=$((20000 + $$ % 10000))

# Each recording gets a fresh demo server, because the demo's timeline runs from server start.
# -addr only accepts connections carrying the token the server prints, and term can't send it, so term goes through tokenproxy.
serve() {
	pkill -f "$work/switchboard" 2>/dev/null || true
	pkill -f "$work/tokenproxy" 2>/dev/null || true
	port=$((port + 1))
	"$work/switchboard" -demo -addr "127.0.0.1:$port" >>"$work/server.log" 2>&1 &
	sleep 1
	t=""
	for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
		t=$(grep -o "http://127.0.0.1:$port/?token=[0-9a-f]*" "$work/server.log" | tail -1)
		[ -n "$t" ] && break
		sleep 0.2
	done
	"$work/tokenproxy" -listen "127.0.0.1:$((port + 100))" -target "$t" 2>>"$work/server.log" &
	sleep 0.3
	url="ws://127.0.0.1:$((port + 100))/ws"
}

record() {
	serve
	mkdir -p "$work/$1"
	"$work/term" -url "$url" -shot "$work/$1-end.png" -w 1440 -h 900 -settle "$2" \
		-record "$work/$1" -rate $rate -clicks "$3" >/dev/null
}

still() {
	serve
	"$work/term" -url "$url" -shot "$work/still-$1.png" -w 1440 -h 900 -settle "$2" -clicks "${3:-}" >/dev/null
}

typing() {
	printf %s "$1" | awk -v t="$2" '{ for (i = 1; i <= length($0); i += 2) printf "%stype:%s@%d", (i > 1 ? ";" : ""), substr($0, i, 2), t + (i - 1) * 35 }'
}

# Clicks are in 1x pixels at 1440 by 900. Each move: afterwards parks the pointer where it shows no tooltip.
# wall: Answer on the top card, the first option, Answer, back to the wall, then the project filter, opened and closed.
record wall 15000 "1355,249@3500;421,418@5200;1005,614@6200;298,73@7400;move:900,170@7700;39,97@10200;move:900,170@10500;39,97@13200;move:900,170@13500"
# session: open fix-login-redirect, rest on the Claude label for its timestamp, open the running helper, then Esc back.
record session 10500 "126,361@2000;move:318,281@3000;500,762@4400;move:1300,600@4700;key:Escape@8400"
# changes: open fix-login-redirect, Changes, redirect.go with its note, Discuss, Start a Critique, and its reply.
record changes 17000 "126,361@2000;812,72@3200;334,184@4400;move:1100,700@4700;1402,146@8000;move:1100,800@8300;944,589@9500;move:1100,800@9800"
record swarm 11000 "400,872@1000;$(typing "Speed up CI: cache the Go modules, split the tests into four shards, and drop the duplicate lint step." 1400);key:Enter@5400;move:900,170@5600"
# ui: Settings, the Phosphor, Amber and Graphite themes, then the Focus interface.
record ui 11500 "menu:2@1000;key:cmd+2@1400;move:1300,860@1600;885,366@2400;1044,366@3500;569,366@4600;move:1300,860@4800;1000,738@5800;934,795@6600;1113,773@7400;move:900,170@7700"

still wall 6500
still session 4200 "126,361@2000;move:1300,600@2300"
still operators 3200 "menu:2@1200;key:cmd+2@1600;353,393@2400;move:1300,860@2600"
still hosts 3200 "menu:2@1200;key:cmd+2@1600;339,360@2400;move:1300,860@2600"

shots="wall dispatcher new session changes operators hosts"
node scripts/diorama.mjs "$work" intro interface $(printf "shot-%s " $shots)

web() {
	name=$1
	vf="format=rgb48le,scale=1440:900:flags=area+accurate_rnd:out_color_matrix=bt709:out_range=tv"
	tags="-colorspace bt709 -color_primaries bt709 -color_trc bt709"
	x264="aq-mode=3:aq-strength=1.3:deblock=-2,-2:deadzone-inter=0:deadzone-intra=0:no-dct-decimate=1:no-fast-pskip=1:psy-rd=1.0,0.2:ipratio=1.2:pbratio=1.1"
	ffmpeg -y -v error -framerate $rate -i "$work/out-$name/%05d.png" -vf "format=gbrp16le,deband=1thr=0.012:2thr=0.012:3thr=0.012:range=48,$vf:sws_dither=ed,format=yuv420p" \
		$tags -an -c:v libx264 -preset veryslow -crf 24 -x264-params "$x264" -movflags +faststart "$vid/$name.mp4"
	ffmpeg -y -v error -framerate $rate -i "$work/out-$name/%05d.png" -vf "$vf,format=yuv420p10le" $tags -an -c:v libvpx-vp9 -profile:v 2 -b:v 0 -crf 34 -row-mt 1 -deadline good -cpu-used 1 \
		"$vid/$name.webm"
	cwebp -quiet -q 82 -resize 1440 900 "$work/out-$name/$(printf %05d "$2").png" -o "$vid/$name.webp"
	echo "$name: mp4 $(($(wc -c <"$vid/$name.mp4") / 1024)) KB, webm $(($(wc -c <"$vid/$name.webm") / 1024)) KB"
}

# The second argument is the poster frame.
web intro 150
web interface 60
for s in $shots; do
	cwebp -quiet -q 84 -resize 1600 1000 "$work/out-shot-$s.png" -o "$img/$s.webp"
done
