# Builds dist/nova-server-<version>-windows-x86_64.zip containing
# nova-server.exe (static CRT: no Visual C++ Redistributable) and
# README.md: the headless server for Windows.
#
#   ./packaging/server/package.ps1 -Version 0.1.0
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [string]$Target = 'x86_64-pc-windows-msvc'
)

$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '../..')
Set-Location $root

cargo --config packaging/windows/cargo-config.toml build --profile dist --locked -p nova-server --target $Target
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$exe = "target/$Target/dist/nova-server.exe"
& ./packaging/windows/check-runtime.ps1 -Exe $exe

$stage = Join-Path ([System.IO.Path]::GetTempPath()) "nova-server-$Version"
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $stage
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $exe (Join-Path $stage 'nova-server.exe')
Copy-Item packaging/server/README.md (Join-Path $stage 'README.md')

New-Item -ItemType Directory -Force dist | Out-Null
$zip = "dist/nova-server-$Version-windows-x86_64.zip"
Compress-Archive -Force -Path (Join-Path $stage '*') -DestinationPath $zip
Remove-Item -Recurse -Force $stage
Write-Output $zip
