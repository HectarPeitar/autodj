# Packages the release binaries as dist/autodj-VERSION-windows-x64.zip.
# Usage: scripts/bundle-windows.ps1 -Version 0.1.0
param([Parameter(Mandatory)] [string] $Version)
$ErrorActionPreference = "Stop"

New-Item -ItemType Directory -Force dist | Out-Null
$stage = "dist/autodj-$Version-windows-x64"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory $stage | Out-Null

$binaries = @(
  "autodj-ui-rune.exe",
  "autodj-brain.exe",
  "autodj-engine-sidecar.exe",
  "autodj-terminal-driver.exe"
)
foreach ($name in $binaries) {
  $path = "target/release/$name"
  if (-not (Test-Path $path)) { throw "missing $path" }
  Copy-Item $path "$stage/$name"
}

Copy-Item README.md, LICENSE, assets/LICENSE-GPL3.txt $stage
$notes = @"
autodj $Version for Windows x64 (preview)

Run autodj-ui-rune.exe. Keep autodj-brain.exe and autodj-engine-sidecar.exe
next to it. autodj-terminal-driver.exe is the headless driver.

Settings, the Library and Crates live under %APPDATA%\autodj. Session logs
are written to logs\<session-id>\ in the current working directory.

This is an unsigned preview build. Windows SmartScreen may warn on first run.

The Engine includes the Steinberg ASIO SDK through cpal, so this Windows
build is distributed under GPL-3.0-or-later; see LICENSE and
LICENSE-GPL3.txt. Source: https://github.com/HectarPeitar/autodj
"@
Set-Content -Path "$stage/WINDOWS.txt" -Value $notes -Encoding utf8

$zip = "dist/autodj-$Version-windows-x64.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path $stage -DestinationPath $zip
Write-Host "Packaged $zip"
