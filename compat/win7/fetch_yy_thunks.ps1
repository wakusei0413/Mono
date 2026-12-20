<#
.SYNOPSIS
Downloads and verifies Chuyu-Team YY-Thunks (MIT) x64 Windows 7 SP1 thunk object.
.DESCRIPTION
Extracts `objs/x64/YY_Thunks_for_Win7.obj` into `compat/win7/cache/YY_Thunks_for_Win7.obj`
so `apps/mono-desktop/build.rs` automatically links it into `mono.exe`.
#>
[CmdletBinding()]
param(
    [string]$Version = "v1.2.3",
    [string]$ExpectedSha256 = "964684F398E84777E0430A0EC6806FFBEDE7760024380311F483AF527406CEAE"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$cacheDir = Join-Path $PSScriptRoot "cache"
$outFile = Join-Path $cacheDir "YY_Thunks_for_Win7.obj"

if (Test-Path $outFile) {
    $hash = (Get-FileHash $outFile -Algorithm SHA256).Hash
    if ($hash -eq $ExpectedSha256) {
        Write-Host "YY-Thunks $Version x64 Win7 obj already cached and verified: $outFile"
        exit 0
    }
    Write-Warning "Cached YY_Thunks_for_Win7.obj checksum mismatch ($hash); re-downloading."
}

New-Item -ItemType Directory -Force -Path $cacheDir | Out-Null
$tmpZip = Join-Path $cacheDir "YY-Thunks-Objs-$Version.zip"
$url = "https://github.com/Chuyu-Team/YY-Thunks/releases/download/$Version/YY-Thunks-Objs.zip"

$maxAttempts = 3
for ($attempt = 1; $attempt -le $maxAttempts; $attempt++) {
    try {
        Write-Host "Downloading $url (attempt $attempt/$maxAttempts) ..."
        Invoke-WebRequest -Uri $url -OutFile $tmpZip -UseBasicParsing -TimeoutSec 60
        break
    } catch {
        Remove-Item -Force -ErrorAction SilentlyContinue $tmpZip
        if ($attempt -eq $maxAttempts) {
            throw "Failed to download YY-Thunks after $maxAttempts attempts: $($_.Exception.Message)"
        }
        $delaySec = [int][math]::Pow(2, $attempt) * 2
        Write-Warning "Download attempt $attempt failed ($($_.Exception.Message)); retrying in ${delaySec}s..."
        Start-Sleep -Seconds $delaySec
    }
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($tmpZip)
try {
    $entry = $archive.GetEntry("objs/x64/YY_Thunks_for_Win7.obj")
    if (-not $entry) {
        throw "Entry 'objs/x64/YY_Thunks_for_Win7.obj' not found inside $tmpZip"
    }
    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $outFile, $true)
} finally {
    $archive.Dispose()
    Remove-Item -Force -ErrorAction SilentlyContinue $tmpZip
}

$actualHash = (Get-FileHash $outFile -Algorithm SHA256).Hash
if ($actualHash -ne $ExpectedSha256) {
    Remove-Item -Force -ErrorAction SilentlyContinue $outFile
    throw "SHA256 mismatch for YY_Thunks_for_Win7.obj! Expected $ExpectedSha256, got $actualHash"
}

Write-Host "Verified YY_Thunks_for_Win7.obj ($Version, SHA256=$actualHash) -> $outFile"
