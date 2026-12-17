param([string]$Version)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$root = (Get-Location).Path

if (Select-String -Path update/key.go -Pattern '^const releaseKeyBase64 = ""' -Quiet) {
	throw 'update/key.go has no release public key; releases are refused until it is set'
}
if (git status --porcelain) {
	throw 'working tree is not clean; commit or stash first'
}
if (-not $Version) {
	$Version = git describe --tags --exact-match 2>$null
	if (-not $Version) {
		throw 'HEAD has no tag; tag it or pass a version: scripts/release.ps1 1.2.3'
	}
}
$Version = $Version -replace '^v', ''
if ($Version -notmatch '^[0-9A-Za-z.-]+$') {
	throw "bad version: $Version"
}
if (-not (Select-String -Path CHANGELOG.md -Pattern ('^## v?' + [regex]::Escape($Version) + '\s*$') -Quiet)) {
	throw "CHANGELOG.md has no '## $Version' section; rename Unreleased to it before releasing"
}

$out = Join-Path $root 'release'
$work = Join-Path ([IO.Path]::GetTempPath()) ('switchboard-' + [guid]::NewGuid())
$src = Join-Path $work 'src'
$stage = Join-Path $work 'stage'
New-Item -ItemType Directory -Force -Path $out, $stage | Out-Null
git worktree add --detach --quiet $src HEAD
if ($LASTEXITCODE -ne 0) { throw 'git worktree add failed' }
try {
	# winapp sets its own -ldflags, so the version goes in as a source file
	# in the throwaway checkout instead.
	Set-Content -Path (Join-Path $src 'version_release.go') -Value "package main`n`nfunc init() { version = `"$Version`" }"
	Push-Location $src
	& (Join-Path $src 'scripts/hostd.ps1')
	if (@(Get-ChildItem (Join-Path $src 'hostdbin/switchboard-hostd-*')).Count -ne 4) { throw 'the helper builds are missing' }
	go run github.com/nullentropy/caution/cmd/winapp -pkg . -name Switchboard -icon icon.png -o $stage -cc gcc
	if ($LASTEXITCODE -ne 0) { throw 'winapp failed' }
	Pop-Location

	$zip = Join-Path $out "Switchboard-$Version-windows-amd64.zip"
	$latest = Join-Path $out 'Switchboard-windows-amd64.zip'
	Remove-Item -Force -ErrorAction SilentlyContinue $zip, $latest
	Compress-Archive -Path (Join-Path $stage 'Switchboard.exe') -DestinationPath $zip
	Copy-Item $zip $latest
	Write-Output $zip
	Write-Output $latest
} finally {
	Set-Location $root
	git worktree remove --force $src 2>$null
	Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $work
}
