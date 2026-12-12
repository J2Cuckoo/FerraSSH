param(
  [Parameter(Mandatory = $true)][string]$Root,
  [Parameter(Mandatory = $true)][string]$Exe,
  [string]$UpdateBase = "http://39.97.184.134:9000/updates/ferrassh/win/"
)

$ErrorActionPreference = "Stop"
$rootAbs = (Resolve-Path $Root).Path
$pack = Join-Path $rootAbs "packaging\windows"
$outDir = Join-Path $rootAbs "dist\windows"

# Read workspace version from root Cargo.toml
$cargoToml = Get-Content (Join-Path $rootAbs "Cargo.toml") -Raw -Encoding UTF8
if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
  $version = $Matches[1]
} else {
  throw "Could not determine version from Cargo.toml"
}

$setupName = "FerraSSH-$version-x64-Setup.exe"
$isccCandidates = @(
  (Join-Path $rootAbs "tools\innosetup\ISCC.exe"),
  "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
  "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
  "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
)
$iscc = $isccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) {
  Write-Host "Installing Inno Setup compiler..."
  winget install --id JRSoftware.InnoSetup -e --accept-package-agreements --accept-source-agreements --disable-interactivity
  $iscc = $isccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) {
  throw "ISCC.exe not found. Install Inno Setup 6."
}

New-Item -ItemType Directory -Force -Path $outDir, (Join-Path $pack "fonts") | Out-Null
Copy-Item -Force $Exe (Join-Path $pack "FerraSSH.exe")

Get-ChildItem $outDir -File -ErrorAction SilentlyContinue | Remove-Item -Force
$p = Start-Process -FilePath $iscc -ArgumentList @("/Q", "/DAppVersion=$version", (Join-Path $pack "ferrassh.iss")) -Wait -PassThru -WorkingDirectory $pack
if ($p.ExitCode -ne 0) {
  throw "ISCC failed with exit $($p.ExitCode)"
}

$setup = Join-Path $outDir $setupName
if (-not (Test-Path $setup)) {
  throw "Installer was not created: $setup"
}

Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $outDir "FerraSSH.exe")
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue (Join-Path $outDir "stage")

# Compute SHA-256 and emit latest.json alongside the installer for update verification
$hash = (Get-FileHash -Path $setup -Algorithm SHA256).Hash.ToLowerInvariant()
$size = (Get-Item $setup).Length
$notesPath = Join-Path $rootAbs "scripts\update-notes.txt"
$notes = if (Test-Path $notesPath) { (Get-Content $notesPath -Raw -Encoding UTF8).Trim() } else { "FerraSSH $version" }
$baseUrl = $UpdateBase.TrimEnd('/') + "/"
$downloadUrl = $baseUrl + $setupName
$publishedAt = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")

$manifest = [ordered]@{
  version     = $version
  tag         = "v$version"
  platform    = "windows"
  arch        = "x64"
  file        = $setupName
  url         = $downloadUrl
  sha256      = $hash
  size        = $size
  publishedAt = $publishedAt
  notes       = $notes
  windows     = [ordered]@{
    file   = $setupName
    url    = $downloadUrl
    sha256 = $hash
    size   = $size
  }
}

$latestJsonPath = Join-Path $outDir "latest.json"
$jsonText = $manifest | ConvertTo-Json -Depth 4
[System.IO.File]::WriteAllText($latestJsonPath, $jsonText + "`n", (New-Object System.Text.UTF8Encoding($false)))

Write-Host "installer=$setup"
Write-Host "manifest=$latestJsonPath"
Write-Host "sha256=$hash"
