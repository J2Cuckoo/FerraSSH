param(
  [switch]$SkipBuild,
  [string]$UpdateBase = "http://39.97.184.134:9000/updates/ferrassh/win/"
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

# Ensure Cargo is available when launched from an IDE without profile PATH
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
  if (Test-Path (Join-Path $cargoBin "cargo.exe")) {
    $env:PATH = "$cargoBin;$env:PATH"
  }
}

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
