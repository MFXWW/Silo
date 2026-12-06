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

# 旧版可能还在运行：打包目录里的 Silo.exe 会锁住自己，直接删会 Access denied。
function Stop-ProcessesUnder([string]$dir) {
    $prefix = [IO.Path]::GetFullPath($dir).TrimEnd('\') + '\'
    $hit = @()
    foreach ($p in @(Get-Process -ErrorAction SilentlyContinue)) {
        $path = $null
        try { $path = $p.Path } catch { continue }
        if (-not $path) { continue }
        try { $path = [IO.Path]::GetFullPath($path) } catch { continue }
        if ($path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) { $hit += $p }
    }
    if (-not $hit) { return }
    foreach ($p in $hit) {
        Write-Host "[portable] 关闭正在运行的旧版：$($p.ProcessName) (PID $($p.Id))"
        try { [void]$p.CloseMainWindow() } catch {}
    }
    foreach ($p in $hit) {
        try {
            if (-not $p.WaitForExit(3000)) { $p.Kill() }
            [void]$p.WaitForExit(5000)
        } catch {}
    }
}

# 退出后句柄释放可能稍有延迟，重试几次；仍失败就给出明确提示。
function Remove-Path([string]$path) {
    for ($i = 0; $i -lt 6; $i++) {
        try {
            Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction Stop
            return
        } catch {
            if ($i -eq 5) {
                throw "无法删除 $path —— 它仍被占用。请先退出正在运行的 Silo，再重新打包。`n$($_.Exception.Message)"
            }
            Start-Sleep -Milliseconds 400
        }
    }
}

if (Test-Path -LiteralPath $dest) {
    Stop-ProcessesUnder $dest
}
if (Test-Path -LiteralPath $zip) {
    Remove-Path $zip
}

# 便携版的 data/（任务、配置、图片）属于用户数据，重建包时必须原地保留
$stash = $null
if (Test-Path -LiteralPath (Join-Path $dest "data")) {
    $stash = Join-Path ([IO.Path]::GetTempPath()) ("silo-data-" + [guid]::NewGuid().ToString("N"))
    Copy-Item -LiteralPath (Join-Path $dest "data") -Destination $stash -Recurse -Force
}
if (Test-Path -LiteralPath $dest) {
    Remove-Path $dest
}
New-Item -ItemType Directory -Path $dest -Force | Out-Null
if ($stash) {
    Copy-Item -LiteralPath $stash -Destination (Join-Path $dest "data") -Recurse -Force
    Remove-Item -LiteralPath $stash -Recurse -Force -ErrorAction SilentlyContinue
}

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
