param(
  [switch]$SkipBuild,
  [string]$UpdateBase = "http://39.97.184.134:9000/updates/ferrassh/win/"
)

$ErrorActionPreference = "Stop"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if (-not $SkipBuild) {
  Push-Location $root
  try {
    & cargo build --release -p ferrassh
    if ($LASTEXITCODE -ne 0) {
      throw "cargo build failed with exit $LASTEXITCODE"
    }
  } finally {
    Pop-Location
  }
}

$exe = Join-Path $root "target\release\ferrassh.exe"
if (-not (Test-Path $exe)) {
  throw "Release binary not found: $exe"
}

& (Join-Path $root "packaging\windows\build-setup.ps1") -Root $root -Exe $exe -UpdateBase $UpdateBase
