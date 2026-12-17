#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
rm -f hostdbin/switchboard-hostd-*
for target in linux/amd64 linux/arm64 darwin/arm64 darwin/amd64; do
	os=${target%/*}
	arch=${target#*/}
	CGO_ENABLED=0 GOOS=$os GOARCH=$arch go build -trimpath -ldflags "-s -w" \
		-o "hostdbin/switchboard-hostd-$os-$arch" ./cmd/switchboard-hostd
done
