$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
Remove-Item -Force -ErrorAction SilentlyContinue hostdbin\switchboard-hostd-*
$saved = @{ GOOS = $env:GOOS; GOARCH = $env:GOARCH; CGO_ENABLED = $env:CGO_ENABLED }
try {
	foreach ($t in 'linux/amd64', 'linux/arm64', 'darwin/arm64', 'darwin/amd64') {
		$os, $arch = $t.Split('/')
		$env:GOOS = $os; $env:GOARCH = $arch; $env:CGO_ENABLED = '0'
		go build -trimpath -ldflags '-s -w' -o "hostdbin/switchboard-hostd-$os-$arch" ./cmd/switchboard-hostd
		if ($LASTEXITCODE -ne 0) { throw "building the helper for $t failed" }
	}
} finally {
	$env:GOOS = $saved.GOOS; $env:GOARCH = $saved.GOARCH; $env:CGO_ENABLED = $saved.CGO_ENABLED
}
