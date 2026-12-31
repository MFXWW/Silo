# 仅重建前端：语法检查渲染层脚本、重新生成 ui-kit 产物，再把 src\renderer 同步到
# 便携版的 renderer\ 目录（不编译 Rust）。exe 启动时会校验 renderer\.silo-frontend
# 指纹，匹配就优先读磁盘上的前端，重启 Silo 即生效。
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File tools\build-frontend.ps1
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
$src = Join-Path $root "src\renderer"

# 把 exe 指纹（字节数:最后修改时间 Unix 毫秒）写进外置前端目录，供 exe 启动时比对
function Write-FrontendStamp([string]$dir, [string]$exe) {
    $fi = Get-Item -LiteralPath $exe
    $mtime = [DateTimeOffset]::new($fi.LastWriteTimeUtc).ToUnixTimeMilliseconds()
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText((Join-Path $dir ".silo-frontend"), "$($fi.Length):$mtime", $utf8)
}

# 镜像同步 src\renderer -> 目标目录（robocopy 退出码 0-7 均为成功）
function Sync-Renderer([string]$dest) {
    New-Item -ItemType Directory -Path $dest -Force | Out-Null
    & robocopy.exe $src $dest /MIR /NFL /NDL /NJH /NJS /NP /R:2 /W:1 | Out-Null
    if ($LASTEXITCODE -ge 8) {
        throw "同步前端到 $dest 失败（robocopy 退出码 $LASTEXITCODE）。请先关闭正在运行的 Silo 再重试。"
    }
}

Push-Location $root
try {
    $node = Get-Command node -ErrorAction SilentlyContinue
    if (-not $node) {
        throw "未检测到 Node.js，无法检查脚本语法与构建 ui-kit。"
    }

    Write-Host "[frontend] 检查渲染层脚本语法..."
    $scripts = Get-ChildItem -LiteralPath $src -Recurse -File -Filter "*.js"
    foreach ($f in $scripts) {
        # Windows PowerShell 5.1 里 Stop 优先级会把原生命令的 stderr 重定向当成终止错误，这里先临时放宽
        $ErrorActionPreference = "Continue"
        $out = & node --check $f.FullName 2>&1
        $code = $LASTEXITCODE
        $ErrorActionPreference = "Stop"
        if ($code -ne 0) {
            throw "语法错误：$($f.FullName)`n$(($out | Out-String).Trim())"
        }
    }

    Write-Host "[frontend] 构建 ui-kit..."
    & node (Join-Path $src "ui-kit\build.mjs")
    if ($LASTEXITCODE -ne 0) { throw "ui-kit 构建失败。" }

    $conf = Get-Content -LiteralPath (Join-Path $root "src-tauri\tauri.conf.json") -Raw -Encoding UTF8 | ConvertFrom-Json
    $dest = Join-Path $root "release\Silo-$($conf.version)-win-x64"
    $exe = Join-Path $dest "Silo.exe"
    if (-not (Test-Path -LiteralPath $exe)) {
        throw "未找到便携版 $dest。请先运行一次 build.bat 完整打包，之后才能只重建前端。"
    }

    Write-Host "[frontend] 同步到便携版..."
    $renderer = Join-Path $dest "renderer"
    Sync-Renderer $renderer
    Write-FrontendStamp $renderer $exe

    # 开发构建（target\debug / target\release）存在时也同步一份，
    # 这样 start-silo.vbs 或 cargo 构建出来的 exe 直接运行也能看到新界面
    foreach ($profile in @("release", "debug")) {
        $devExe = Join-Path $root "src-tauri\target\$profile\silo.exe"
        if (Test-Path -LiteralPath $devExe) {
            $devRenderer = Join-Path $root "src-tauri\target\$profile\renderer"
            Write-Host "[frontend] 同步到开发构建 target\$profile ..."
            Sync-Renderer $devRenderer
            Write-FrontendStamp $devRenderer $devExe
        }
    }

    # 同名 zip 已存在就按新目录重建，保持压缩包与文件夹一致
    $zip = "$dest.zip"
    if (Test-Path -LiteralPath $zip) {
        Remove-Item -LiteralPath $zip -Force
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::CreateFromDirectory(
            $dest,
            $zip,
            [System.IO.Compression.CompressionLevel]::Optimal,
            $true
        )
        Write-Host "[frontend] zip:    $zip"
    }

    Write-Host ""
    Write-Host "[frontend] 前端目录：$renderer"
    Write-Host "[frontend] 重启 Silo 后生效"
} finally {
    Pop-Location
}
