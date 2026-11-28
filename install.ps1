<#
.SYNOPSIS
    Downloads a posixbox release and installs it for the current user (no admin).

.DESCRIPTION
    One-line install from PowerShell 5.1 or 7+:

        irm https://raw.githubusercontent.com/1155dosilicon/posixbox/main/install.ps1 | iex

    Steps: download posixbox.exe and its .sha256 from GitHub Releases, verify the
    checksum, then run `posixbox install`. The installer copies the binary to
    %LOCALAPPDATA%\Programs\posixbox\bin, creates the command shims and appends
    that folder to the user PATH. The downloaded temporary copy is deleted.

    To pin a version or pass install options, download the script first:

        & ([scriptblock]::Create((irm https://raw.githubusercontent.com/1155dosilicon/posixbox/main/install.ps1))) -Version v0.1.0 -InstallArgs '--skip','ps,kill'

    Uninstall later with: posixbox uninstall
#>
param(
    [string]$Version = 'latest',
    [string[]]$InstallArgs = @()
)

$ErrorActionPreference = 'Stop'
$repo = '1155dosilicon/posixbox'

if (-not [Environment]::Is64BitOperatingSystem) {
    throw 'posixbox requires 64-bit Windows (x86_64).'
}

# PowerShell 5.1 may default to TLS 1.0, which GitHub rejects.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$base = if ($Version -eq 'latest') {
    "https://github.com/$repo/releases/latest/download"
} else {
    "https://github.com/$repo/releases/download/$Version"
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("posixbox-setup-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    $exe = Join-Path $tmp 'posixbox.exe'
    Write-Host "Downloading posixbox ($Version)..."
    $ProgressPreference = 'SilentlyContinue'   # makes Invoke-WebRequest much faster on 5.1
    Invoke-WebRequest -UseBasicParsing -Uri "$base/posixbox.exe" -OutFile $exe
    $sumText = (Invoke-WebRequest -UseBasicParsing -Uri "$base/posixbox.exe.sha256").Content
    if ($sumText -is [byte[]]) { $sumText = [Text.Encoding]::ASCII.GetString($sumText) }
    $expected = ($sumText.Trim() -split '\s+')[0].ToLowerInvariant()
    $actual = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLowerInvariant()
    if ($expected -ne $actual) {
        throw "Checksum mismatch: expected $expected, got $actual. Aborting."
    }
    Write-Host "Checksum OK ($actual)."

    & $exe install @InstallArgs
    if ($LASTEXITCODE -ne 0) { throw "posixbox install failed with exit code $LASTEXITCODE" }

    # Make the commands usable in this session too (new shells pick up the PATH change).
    $bin = Join-Path $env:LOCALAPPDATA 'Programs\posixbox\bin'
    if ((Test-Path $bin) -and -not (($env:Path -split ';') -contains $bin)) {
        $env:Path = "$env:Path;$bin"
    }
    Write-Host ''
    Write-Host 'Done. Try:  uname -a   |   free -h   |   posixbox list'
    Write-Host 'Open a new terminal in other windows for the PATH change to apply.'
}
finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
