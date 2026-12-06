#requires -Version 2.0
param(
  [string]$AppDir
)
$Rest = @($args)
if (-not $AppDir) { $AppDir = Split-Path -Parent $MyInvocation.MyCommand.Path }

# 打包版配置工具前端：PowerShell 负责交互（读隐藏输入），
# 实际读写/加密交给 Silo.exe --config（Rust 内置 CLI，无需 Node）。

$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = [Text.Encoding]::UTF8 } catch {}

$AppDir = (Resolve-Path -LiteralPath $AppDir).Path.TrimEnd('\')
$Exe = Join-Path $AppDir 'Silo.exe'
$DataDir = Join-Path $AppDir 'data'

# 与程序一致：本目录可写就用本目录，否则用 %APPDATA%\Silo\data
$writable = $false
try {
  if (-not (Test-Path -LiteralPath $DataDir)) { New-Item -ItemType Directory -Path $DataDir -Force | Out-Null }
  $probe = Join-Path $DataDir '.wtest'
  [IO.File]::WriteAllText($probe, '')
  Remove-Item -LiteralPath $probe -Force
  $writable = $true
} catch { $writable = $false }
if (-not $writable) { $DataDir = Join-Path $env:APPDATA 'Silo\data' }

$ConfigPath = Join-Path $DataDir 'config.json'
$script:LastExit = 0

function Convert-SecureToPlain {
  param([Security.SecureString]$Secure)
  $b = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($Secure)
  try { return [Runtime.InteropServices.Marshal]::PtrToStringUni($b) }
  finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($b) }
}

function Invoke-ConfigTool {
  param([string[]]$ToolArgs)
  $quoted = @()
  $quoted += '--config'
  $quoted += '--data'
  $quoted += '"' + $DataDir + '"'
  foreach ($a in $ToolArgs) { $quoted += '"' + ([string]$a).Replace('"', '\"') + '"' }

  $outFile = Join-Path $env:TEMP ('silo-cfg-' + [guid]::NewGuid().ToString('N') + '.out')
  $errFile = $outFile + '.err'
  try {
    $p = Start-Process -FilePath $Exe -ArgumentList $quoted -Wait -NoNewWindow -PassThru `
      -RedirectStandardOutput $outFile -RedirectStandardError $errFile
    $script:LastExit = $p.ExitCode
    if (Test-Path -LiteralPath $outFile) { Get-Content -LiteralPath $outFile -Encoding UTF8 }
    if (Test-Path -LiteralPath $errFile) { Get-Content -LiteralPath $errFile -Encoding UTF8 }
  } finally {
    Remove-Item -LiteralPath $outFile -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $errFile -Force -ErrorAction SilentlyContinue
  }
}

$script:Summary = @()

function Refresh-Summary {
  $script:Summary = @(Invoke-ConfigTool @('show'))
}

function Show-Summary {
  if ($script:Summary.Count -gt 0) { $script:Summary | Out-Host }
}

function Edit-Field {
  param([string]$Id, [string]$Title)
  $v = Read-Host ($Title + '（直接回车保持）')
  if (-not $v) { return }
  Invoke-ConfigTool @('set', $Id, $v) | Out-Null
  if ($script:LastExit -ne 0) { Write-Host '保存失败，请检查输入' } else { Write-Host '已保存' }
  Refresh-Summary
}

# ---- 命令行模式：直接把参数转发给 Silo.exe --config ----
if ($Rest.Count -gt 0) {
  if (($Rest[0] -eq 'key' -or $Rest[0] -eq 'set-key') -and $Rest.Count -eq 1) {
    $sec = Read-Host -AsSecureString '粘贴 API Key（输入不回显，回车确认）'
    $plain = Convert-SecureToPlain $sec
    if (-not $plain) { Write-Host '已取消'; exit 1 }
    $env:SILO_CONFIG_KEY = $plain
    Invoke-ConfigTool @('key') | Out-Host
    Remove-Item Env:SILO_CONFIG_KEY -ErrorAction SilentlyContinue
    exit $script:LastExit
  }
  Invoke-ConfigTool $Rest | Out-Host
  exit $script:LastExit
}

# ---- 交互菜单 ----
Refresh-Summary
while ($true) {
  Show-Summary
  Write-Host '  1 API 地址   2 模型         3 图片理解模型'
  Write-Host '  4 图片 API   5 温度         6 最大 tokens'
  Write-Host '  7 系统提示词 8 搜索结果数   9 抓取页数'
  Write-Host ' 10 工作区目录 11 终端工具   12 终端超时'
  Write-Host ' 13 上下文窗口 14 压缩阈值'
  Write-Host '  k 设置 API Key   d 删除 API Key   r 恢复默认   q 退出'
  Write-Host ''
  $choice = (Read-Host '请选择').Trim().ToLower()
  if (-not $choice -or $choice -eq 'q') { break }

  switch ($choice) {
    '1' { Edit-Field 'baseUrl' 'API 地址（留空用默认）' }
    '2' { Edit-Field 'model' '模型名' }
    '3' { Edit-Field 'visionModel' '图片理解模型名（留空跟随主模型）' }
    '4' { Edit-Field 'visionBaseUrl' '图片理解 API 地址（留空跟随主地址）' }
    '5' { Edit-Field 'temperature' '温度 0~2' }
    '6' { Edit-Field 'maxTokens' '最大输出 tokens' }
    '7' {
      $v = Read-Host '输入新的系统提示词（直接回车保持，输入 - 恢复默认）'
      if ($v -eq '-') {
        Invoke-ConfigTool @('set', 'systemPrompt', '') | Out-Null
        Write-Host '已恢复默认'
        Refresh-Summary
      } elseif ($v) {
        Invoke-ConfigTool @('set', 'systemPrompt', $v) | Out-Null
        Write-Host '已保存'
        Refresh-Summary
      }
    }
    '8' { Edit-Field 'searchResults' '搜索结果数 3~10' }
    '9' { Edit-Field 'searchPages' '抓取正文页数 0~5' }
    '10' { Edit-Field 'workspaceDir' '工作区目录（留空用启动目录）' }
    '11' {
      $v = (Read-Host '终端工具 on/off（直接回车保持）').Trim().ToLower()
      if ($v -eq 'on' -or $v -eq 'off') {
        Invoke-ConfigTool @('set', 'terminalEnabled', $v) | Out-Null
        if ($script:LastExit -ne 0) { Write-Host '保存失败' } else { Write-Host '已保存' }
        Refresh-Summary
      } elseif ($v) { Write-Host '请输入 on 或 off' }
    }
    '12' { Edit-Field 'terminalTimeout' '终端超时（秒，5~600）' }
    '13' { Edit-Field 'contextWindow' '上下文窗口 tokens（16000~2000000）' }
    '14' { Edit-Field 'compactPercent' '压缩阈值 %（5~95）' }
    'k' {
      $sec = Read-Host -AsSecureString '粘贴 API Key（输入不回显，回车确认）'
      $plain = Convert-SecureToPlain $sec
      if ($plain) {
        $env:SILO_CONFIG_KEY = $plain
        Invoke-ConfigTool @('key') | Out-Null
        Remove-Item Env:SILO_CONFIG_KEY -ErrorAction SilentlyContinue
        if ($script:LastExit -eq 0) { Write-Host 'API Key 已加密保存' } else { Write-Host '保存失败' }
        Refresh-Summary
      }
    }
    'd' {
      Invoke-ConfigTool @('clear-key') | Out-Null
      Write-Host 'API Key 已删除'
      Refresh-Summary
    }
    'r' {
      $ok = (Read-Host '确认恢复默认设置？(y/N)').ToLower()
      if ($ok -eq 'y' -or $ok -eq 'yes') {
        Invoke-ConfigTool @('reset') | Out-Null
        Write-Host '已恢复默认设置（API Key 保留）'
        Refresh-Summary
      }
    }
    default { Write-Host '无此选项' }
  }
}

