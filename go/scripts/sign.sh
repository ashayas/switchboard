#!/bin/sh
set -eu

if [ $# -ne 1 ]; then
	echo "usage: scripts/sign.sh path/to/SHA256SUMS" >&2
	exit 2
fi
sums=$1

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
umask 077

if [ -n "${SWITCHBOARD_SIGNING_KEY_FILE:-}" ]; then
	key=$SWITCHBOARD_SIGNING_KEY_FILE
elif [ -n "${SWITCHBOARD_SIGNING_KEY:-}" ]; then
	key="$work/key.pem"
	printf '%s\n' "$SWITCHBOARD_SIGNING_KEY" >"$key"
else
	echo "set SWITCHBOARD_SIGNING_KEY_FILE to the release key's path, or SWITCHBOARD_SIGNING_KEY to its PEM text" >&2
	exit 1
fi

openssl pkeyutl -sign -rawin -inkey "$key" -in "$sums" -out "$sums.sig"
openssl pkey -in "$key" -pubout -out "$work/pub.pem"
openssl pkeyutl -verify -rawin -pubin -inkey "$work/pub.pem" -in "$sums" -sigfile "$sums.sig" >/dev/null
echo "$sums.sig"
