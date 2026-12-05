# Build a portable Silo folder and zip: release\Silo-<version>-win-x64[.zip]
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File tools\package-portable.ps1
param(
    [string]$ExePath = "",
    [string]$Version = ""
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot

if (-not $ExePath) {
    $ExePath = Join-Path $root "src-tauri\target\release\silo.exe"
}
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "Build output not found: $ExePath. Run 'npx tauri build --no-bundle' first."
}

if (-not $Version) {
    $conf = Get-Content -LiteralPath (Join-Path $root "src-tauri\tauri.conf.json") -Raw -Encoding UTF8 | ConvertFrom-Json
    $Version = $conf.version
}

$name = "Silo-$Version-win-x64"
$release = Join-Path $root "release"
$dest = Join-Path $release $name
$zip = "$dest.zip"

if (Test-Path -LiteralPath $dest) {
    Remove-Item -LiteralPath $dest -Recurse -Force
}
if (Test-Path -LiteralPath $zip) {
    Remove-Item -LiteralPath $zip -Force
}
New-Item -ItemType Directory -Path $dest -Force | Out-Null

Copy-Item -LiteralPath $ExePath -Destination (Join-Path $dest "Silo.exe")
foreach ($file in @("configure-silo.bat", "start-silo.vbs", "LICENSE")) {
    Copy-Item -LiteralPath (Join-Path $root $file) -Destination $dest
}

$template = Get-Content -LiteralPath (Join-Path $PSScriptRoot "portable-readme.txt") -Raw -Encoding UTF8
$readme = $template.Replace("{{VERSION}}", $Version)
$utf8Bom = New-Object System.Text.UTF8Encoding($true)
[System.IO.File]::WriteAllText((Join-Path $dest "README.txt"), $readme, $utf8Bom)

Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory(
    $dest,
    $zip,
    [System.IO.Compression.CompressionLevel]::Optimal,
    $true
)

Write-Host ""
Write-Host "[portable] folder: $dest"
Write-Host "[portable] zip:    $zip"
