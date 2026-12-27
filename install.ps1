<#
.SYNOPSIS
  1-line Windows installer for agy-fast-mem (downloads latest GitHub Release binary, verifies SHA-256, runs `agy-fast-mem.exe install`).
.EXAMPLE
  irm https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.ps1 | iex
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/VRVirtuosos/agy-fast-mem/main/install.ps1))) -ReplaceLegacy
#>
param(
  [string]$Version = 'latest',
  [switch]$ReplaceLegacy,
  [switch]$Lazy
)

$ErrorActionPreference = 'Stop'
$repo = 'VRVirtuosos/agy-fast-mem'
$asset = 'agy-fast-mem-windows-x64.exe'
$baseUrl = if ($Version -eq 'latest') {
  "https://github.com/$repo/releases/latest/download"
} else {
  "https://github.com/$repo/releases/download/$Version"
}

$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("agy-fast-mem-install-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null

try {
  $exePath = Join-Path $tmpDir 'agy-fast-mem.exe'
  $sumsPath = Join-Path $tmpDir 'SHA256SUMS.txt'

  Write-Host "Downloading $asset from $baseUrl ..."
  Invoke-WebRequest -Uri "$baseUrl/$asset" -OutFile $exePath -UseBasicParsing
  Invoke-WebRequest -Uri "$baseUrl/SHA256SUMS.txt" -OutFile $sumsPath -UseBasicParsing

  $expectedHash = $null
  foreach ($line in (Get-Content $sumsPath)) {
    $parts = ($line.Trim() -split '\s+')
    if ($parts.Count -ge 2 -and $parts[1].TrimStart('*') -eq $asset -and $parts[0] -match '^[0-9a-fA-F]{64}$') {
      $expectedHash = $parts[0].ToLowerInvariant()
      break
    }
  }
  if (-not $expectedHash) {
    throw "Could not find valid SHA-256 checksum for $asset in SHA256SUMS.txt"
  }
  $actualHash = (Get-FileHash -Path $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($actualHash -ne $expectedHash) {
    throw "SHA-256 mismatch for $asset! Expected $expectedHash, got $actualHash"
  }
  Write-Host "SHA-256 verified: $actualHash"

  $installArgs = @('install')
  if ($ReplaceLegacy) { $installArgs += '--replace-legacy' }
  if ($Lazy) { $installArgs += '--lazy' }
  & $exePath @installArgs
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
  Remove-Item -Path $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
}
