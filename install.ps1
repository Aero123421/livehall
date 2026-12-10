# Install the `livehall` CLI from GitHub Releases (Windows).
#
# Usage:
#   irm https://raw.githubusercontent.com/Aero123421/livehall/main/install.ps1 | iex
#
# Optional environment variables:
#   LIVEHALL_VERSION      Release tag to install (e.g. v0.5.0). Defaults to latest.
#   LIVEHALL_INSTALL_DIR  Destination directory. Defaults to "$env:LOCALAPPDATA\livehall\bin".

$ErrorActionPreference = "Stop"

$Repo = "Aero123421/livehall"
$BinName = "livehall.exe"
$Target = "x86_64-pc-windows-msvc"

# Ensure TLS 1.2 on Windows PowerShell 5.1.
if ([Net.ServicePointManager]::SecurityProtocol -notmatch "Tls12") {
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
}

function Resolve-Version {
  if ($env:LIVEHALL_VERSION) {
    $ver = $env:LIVEHALL_VERSION.Trim()
    if (-not $ver.StartsWith("v")) {
      $ver = "v$ver"
    }
  } else {
    $release = Invoke-RestMethod `
      -Uri "https://api.github.com/repos/$Repo/releases/latest" `
      -Headers @{ "User-Agent" = "livehall-installer" }
    if (-not $release.tag_name) {
      throw "Could not determine latest release tag from GitHub API."
    }
    $ver = [string]$release.tag_name
  }

  if ($ver -notmatch '^v[0-9A-Za-z._-]+$' -or $ver.Contains("..")) {
    throw "Invalid version tag: $ver"
  }
  return $ver
}

function Assert-Checksum {
  param(
    [Parameter(Mandatory = $true)][string]$FilePath,
    [Parameter(Mandatory = $true)][string]$SumsPath,
    [Parameter(Mandatory = $true)][string]$ArchiveName
  )

  $expected = $null
  foreach ($line in Get-Content -Path $SumsPath) {
    $trimmed = $line.Trim()
    if (-not $trimmed) { continue }
    $parts = $trimmed -split '\s+', 2
    if ($parts.Length -eq 2) {
      $name = $parts[1].TrimStart('*')
      if ($name -eq $ArchiveName) {
        $expected = $parts[0].ToLowerInvariant()
        break
      }
    }
  }

  if (-not $expected -or $expected -notmatch '^[0-9a-f]{64}$') {
    throw "Valid SHA-256 checksum for $ArchiveName not found in SHA256SUMS.txt."
  }

  $actual = (Get-FileHash -Path $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($actual -ne $expected) {
    throw "Checksum mismatch for $ArchiveName (expected $expected, got $actual)."
  }
}

# Handle 32-bit PowerShell (WOW64) running on 64-bit Windows.
$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
if ($arch -and $arch -notin @("AMD64", "ARM64")) {
  throw "Unsupported Windows architecture: $arch (requires 64-bit Windows)."
}

$version = Resolve-Version
if ($env:LIVEHALL_INSTALL_DIR) {
  $installDir = $env:LIVEHALL_INSTALL_DIR.Trim()
} elseif ($env:LOCALAPPDATA) {
  $installDir = Join-Path $env:LOCALAPPDATA "livehall\bin"
} else {
  throw "LOCALAPPDATA is not set; specify LIVEHALL_INSTALL_DIR explicitly."
}

if ($installDir -notmatch '^[A-Za-z]:\\$') {
  $installDir = $installDir.TrimEnd('\', '/')
}

$archiveBase = "livehall-$version-$Target"
$archiveName = "$archiveBase.zip"
$baseUrl = "https://github.com/$Repo/releases/download/$version"

$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("livehall-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

try {
  Write-Host "Installing livehall $version ($Target)..."

  $archivePath = Join-Path $tmpDir $archiveName
  $sumsPath = Join-Path $tmpDir "SHA256SUMS.txt"

  Invoke-WebRequest -Uri "$baseUrl/$archiveName" -OutFile $archivePath -UseBasicParsing
  Invoke-WebRequest -Uri "$baseUrl/SHA256SUMS.txt" -OutFile $sumsPath -UseBasicParsing

  Assert-Checksum -FilePath $archivePath -SumsPath $sumsPath -ArchiveName $archiveName

  $extractDir = Join-Path $tmpDir "extract"
  Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force

  $srcBin = Join-Path (Join-Path $extractDir $archiveBase) $BinName
  if (-not (Test-Path $srcBin)) {
    throw "Extracted archive did not contain expected binary: $archiveBase\$BinName"
  }

  New-Item -ItemType Directory -Force -Path $installDir | Out-Null
  $destBin = Join-Path $installDir $BinName
  Copy-Item -Path $srcBin -Destination $destBin -Force

  Write-Host "Installed livehall to $destBin"

  # Add to user PATH if not already present.
  $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
  $entries = if ($userPath) { $userPath.Split(';') | Where-Object { $_ } } else { @() }
  $normalizedInstall = $installDir.TrimEnd('\', '/')
  $inUserPath = $false
  foreach ($entry in $entries) {
    if ($entry.TrimEnd('\', '/').Equals($normalizedInstall, [System.StringComparison]::OrdinalIgnoreCase)) {
      $inUserPath = $true
      break
    }
  }

  if (-not $inUserPath) {
    $trimmedUserPath = if ($userPath) { $userPath.TrimEnd(';') } else { "" }
    $newUserPath = if ($trimmedUserPath) { "$trimmedUserPath;$installDir" } else { $installDir }
    [Environment]::SetEnvironmentVariable("Path", $newUserPath, "User")
    Write-Host "Added $installDir to your user PATH (restart your terminal for new sessions)."
  }

  $sessionEntries = ($env:Path -split ';') | Where-Object { $_ }
  $inSessionPath = $false
  foreach ($entry in $sessionEntries) {
    if ($entry.TrimEnd('\', '/').Equals($normalizedInstall, [System.StringComparison]::OrdinalIgnoreCase)) {
      $inSessionPath = $true
      break
    }
  }
  if (-not $inSessionPath) {
    $env:Path = "$installDir;$env:Path"
  }

  Write-Host "Run 'livehall help' to get started."
} finally {
  if (Test-Path $tmpDir) {
    Remove-Item -Recurse -Force $tmpDir -ErrorAction SilentlyContinue
  }
}
