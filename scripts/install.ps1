<#
.SYNOPSIS
  Install axp-browser on Windows from GitHub Releases.

.PARAMETER Version
  Release tag to install (for example, v0.1.0). Defaults to the latest release.

.PARAMETER InstallDir
  Installation directory. Defaults to $env:LOCALAPPDATA\Programs\Browsr.

.PARAMETER Headless
  Install the headless binary as axp-browser.exe.
#>
[CmdletBinding()]
param(
  [string]$Version = "",
  [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "Programs\Browsr"),
  [switch]$Headless
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Repo = "ml-rust/axp-browser"
$Target = "x86_64-pc-windows-msvc"

$Arch = $env:PROCESSOR_ARCHITECTURE
if ($Arch -ne "AMD64" -and $Arch -ne "x86_64") {
  throw "Unsupported Windows architecture: $Arch (only x86_64/AMD64 is supported)."
}

try {
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
  # Ignore on runtimes where TLS 1.2+ is enforced unconditionally.
}

if ([string]::IsNullOrWhiteSpace($Version)) {
  $Latest = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "axp-browser-installer" }
  $Version = [string]$Latest.tag_name
  if ([string]::IsNullOrWhiteSpace($Version)) {
    throw "Could not determine latest release version for $Repo."
  }
}

if ($Version.StartsWith("v")) {
  $Tag = $Version
  $Ver = $Version.Substring(1)
} else {
  $Tag = "v$Version"
  $Ver = $Version
}

$Artifact = "browsr-$Ver-$Target.zip"
$ChecksumFile = "$Artifact.sha256"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("axp-browser-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TempDir | Out-Null

try {
  $ArchivePath = Join-Path $TempDir $Artifact
  $ChecksumPath = Join-Path $TempDir $ChecksumFile
  $ExtractDir = Join-Path $TempDir "extract"

  Write-Host "Downloading axp-browser $Tag ($Target)..."
  Invoke-WebRequest -Uri "$BaseUrl/$Artifact" -OutFile $ArchivePath -UseBasicParsing
  Invoke-WebRequest -Uri "$BaseUrl/$ChecksumFile" -OutFile $ChecksumPath -UseBasicParsing

  $FirstLine = Get-Content -Path $ChecksumPath -TotalCount 1
  if ([string]::IsNullOrWhiteSpace($FirstLine)) {
    throw "Checksum file $ChecksumFile is empty or invalid."
  }
  $ExpectedHash = ($FirstLine.Trim() -split '\s+')[0].ToLowerInvariant()
  $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()

  if ($ActualHash -ne $ExpectedHash) {
    throw "SHA-256 verification failed for $Artifact (expected $ExpectedHash, got $ActualHash)."
  }

  Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force

  $PkgDir = Join-Path $ExtractDir "browsr-$Ver-$Target"
  if (-not (Test-Path -Path $PkgDir -PathType Container)) {
    throw "Expected extracted directory not found: $PkgDir"
  }

  if (-not (Test-Path -Path $InstallDir -PathType Container)) {
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
  }

  if ($Headless) {
    Copy-Item -Path (Join-Path $PkgDir "axp-browser-headless.exe") -Destination (Join-Path $InstallDir "axp-browser.exe") -Force
    Copy-Item -Path (Join-Path $PkgDir "axp-browser-headless.exe") -Destination (Join-Path $InstallDir "axp-browser-headless.exe") -Force
  } else {
    Copy-Item -Path (Join-Path $PkgDir "axp-browser.exe") -Destination (Join-Path $InstallDir "axp-browser.exe") -Force
    Copy-Item -Path (Join-Path $PkgDir "axp-browser-headless.exe") -Destination (Join-Path $InstallDir "axp-browser-headless.exe") -Force
  }

  $NormalizedInstallDir = [System.IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
  $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
  $UserEntries = @()
  if (-not [string]::IsNullOrWhiteSpace($UserPath)) {
    $UserEntries = $UserPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
  }

  $InUserPath = $false
  foreach ($Entry in $UserEntries) {
    try {
      if ([System.IO.Path]::GetFullPath($Entry.Trim()).TrimEnd('\') -ieq $NormalizedInstallDir) {
        $InUserPath = $true
        break
      }
    } catch {
      if ($Entry.Trim().TrimEnd('\') -ieq $NormalizedInstallDir) {
        $InUserPath = $true
        break
      }
    }
  }

  if (-not $InUserPath) {
    $NewUserPath = (@($UserEntries) + $InstallDir) -join ';'
    [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
    $env:Path = "$env:Path;$InstallDir"
    Write-Host "Added $InstallDir to user PATH. Restart open terminals to pick up the change."
  }

  $VerifyBinary = if ($Headless) {
    Join-Path $InstallDir "axp-browser.exe"
  } else {
    Join-Path $InstallDir "axp-browser-headless.exe"
  }
  Write-Host "Verifying installed binary ($VerifyBinary):"
  & $VerifyBinary --version
} finally {
  if (Test-Path -Path $TempDir) {
    Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
  }
}
