#requires -Version 5.1
<#
.SYNOPSIS
  把 samples\ 下的内置示例工作区批量登记到用例库。

.DESCRIPTION
  依次对每个示例执行 tools\cases.ps1 add，内容没变时控制器会复用已有版本，
  只刷新标签与说明，所以这个脚本可以反复执行（例如拉取更新后重建用例库）。

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\cases.seed.ps1
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\cases.seed.ps1 -Root D:\tmp\lib
#>
[CmdletBinding()]
param(
    [string]$Root,
    [switch]$Quiet
)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$casesScript = Join-Path $PSScriptRoot 'cases.ps1'
if (-not (Test-Path -LiteralPath $casesScript)) { throw ("找不到 cases.ps1：{0}" -f $casesScript) }

$defs = @(
    [pscustomobject]@{ Id = 'broken-import'; Dir = 'samples\broken-import'; Tags = 'smoke,node'; Message = 'require 路径写错，npm test 无法启动' }
    [pscustomobject]@{ Id = 'py-failing-tests'; Dir = 'samples\py-failing-tests'; Tags = 'smoke,python'; Message = 'calc.py 有 3 处 bug，单测 4 项失败' }
    [pscustomobject]@{ Id = 'rust-failing-test'; Dir = 'samples\rust-failing-test'; Tags = 'rust'; Message = 'src/lib.rs 有 3 处 bug，单测 4 项失败' }
    [pscustomobject]@{ Id = 'docs-links'; Dir = 'samples\docs-links'; Tags = 'smoke,docs'; Message = '2 个坏链接 + 2 个坏锚点 + 1 个日志顺序问题' }
    [pscustomobject]@{ Id = 'edge-unicode'; Dir = 'samples\edge-unicode'; Tags = 'controller,edge'; Message = '中文/空格/深层/二进制路径与默认排除规则' }
)

$failed = 0
foreach ($d in $defs) {
    $dir = Join-Path $repo $d.Dir
    if (-not (Test-Path -LiteralPath $dir -PathType Container)) {
        Write-Host ("跳过（源目录不存在）：{0}" -f $d.Dir) -ForegroundColor Yellow
        $failed++
        continue
    }
    $argv = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $casesScript, 'add', $dir,
        '-Id', $d.Id, '-Tag', $d.Tags, '-Message', $d.Message)
    if ($Root) { $argv += @('-Root', $Root) }
    if ($Quiet) { $argv += '-Quiet' }
    & powershell.exe @argv
    if ($LASTEXITCODE -ne 0) {
        Write-Host ("登记失败：{0}" -f $d.Id) -ForegroundColor Red
        $failed++
    }
}

if ($failed -gt 0) {
    Write-Host ("`n{0} 个用例登记失败。" -f $failed) -ForegroundColor Red
    exit 1
}
Write-Host "`n全部示例用例已登记。" -ForegroundColor Green
exit 0
