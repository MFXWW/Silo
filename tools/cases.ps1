#requires -Version 5.1
<#
.SYNOPSIS
  Silo 测试用例工作区控制器（独立于 Silo 的案例库，像 git 一样管理用例快照）

.DESCRIPTION
  把一组「测试用例工作区」以 zip 快照存进用例库，按需解压到任意目录，
  用 Silo 智能体测试这些工作区。所有操作只依赖 Windows PowerShell 5.1 自带组件。

  用例库默认位于仓库根 cases\（可用 -Root，或用环境变量 SILO_CASES 覆盖）。

  存储结构：
    cases\
      library.json                 索引（用例、版本、哈希、大小）
      objects\<用例>\<版本>.zip    工作区快照
      objects\<用例>\<版本>.json   版本清单（每个文件的 sha256）
      checkouts.json               检出记录
      logs\events.jsonl            操作日志（add / checkout / rm / restore / export / import / gc）
      trash\                       软删除与 gc 归档
      tmp\                         临时文件（gc 会清空）
      export\                      export 的默认输出目录
      README.md                    本库说明（init 生成）

  版本号 = 工作区内容清单的 sha256 前 12 位：同一内容不会重复打包，
  内容变了就是一个新版本，可随时 checkout 任意版本。

.EXAMPLE
  tools\cases.ps1 init
  tools\cases.ps1 add .\samples\broken-import -Id broken-import -Tag smoke -Message 缺依赖
  tools\cases.ps1 list
  tools\cases.ps1 checkout broken-import -Out D:\tmp\ws1
  tools\cases.ps1 checkout broken-import@a1b2c3d4e5f6 -Out D:\tmp\ws1 -Clean
  tools\cases.ps1 diff broken-import@a1b2c3d4e5f6 broken-import@f6e5d4c3b2a1
  tools\cases.ps1 export -Path D:\backup\cases.zip
  tools\cases.ps1 import D:\backup\cases.zip
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)][string]$Command = 'help',
    [Parameter(Position = 1)][string]$Arg1,
    [Parameter(Position = 2)][string]$Arg2,
    [string]$Root,
    [string]$Id,
    [string]$Name,
    [string[]]$Tag,
    [string]$Message,
    [string]$Out,
    [string]$Path,
    [int]$Keep = 0,
    [int]$Limit = 50,
    [switch]$Force,
    [switch]$Clean,
    [switch]$IncludeAll,
    [string[]]$Exclude,
    [switch]$VerifyFiles,
    [switch]$EmptyTrash,
    [switch]$Yes,
    [switch]$Quiet,
    [switch]$Help
)

$ErrorActionPreference = 'Stop'

$script:QuietMode = $false
$script:LibRoot = ''
$script:DefaultSkip = @(
    '.git', 'node_modules', 'target', 'dist', 'build', 'out', 'bin', 'obj',
    '.venv', 'venv', '__pycache__', '.pytest_cache', '.mypy_cache', '.cache',
    '.next', '.nuxt', 'coverage', '.idea', '.vs'
)

$script:HelpText = @'
用法：tools\cases.ps1 <命令> [参数]

用例库（默认 cases\，可用 -Root 或 SILO_CASES 覆盖）：
  init                              初始化用例库
  add <文件夹> [-Id 名字] [-Name 显示名] [-Tag 标签1,标签2] [-Message 说明]
                                    把工作区打包成新版本（内容不变则复用）
  list | ls                         列出用例
  show <用例[@版本]>                查看版本历史与文件清单
  log [用例]                        查看版本历史 / 最近操作
  checkout | co <用例[@版本]> -Out <目录> [-Force] [-Clean] [-VerifyFiles]
                                    解压到目录，供 Silo 智能体测试
  diff <用例@版本A> <用例@版本B>    比较两个版本
  verify [用例[@版本]] [-VerifyFiles]
                                    校验 zip / 清单 / 内容哈希
  status                            用例库概览与完整性

归档：
  rm <用例[@版本]> -Yes             软删除到 trash（可 restore）
  trash                             查看回收站
  restore <回收站 ID>               从回收站恢复
  export [-Path 文件.zip] [-Force]  导出整库归档（含索引、对象、日志）
  import <归档.zip>                 合并导入归档
  gc [-Keep N] [-EmptyTrash] [-Yes] 清临时文件；归档每用例保留 N 个版本；清空回收站

通用：
  help                              显示本帮助
  version                           显示版本号

说明：
  - 版本 = 内容清单 sha256 前 12 位，例如 demo@a1b2c3d4e5f6；也可用标签检出。
  - 默认排除 .git / node_modules / target / dist / build 等目录；
    -IncludeAll 全部打包，-Exclude '*.log','tmp/*' 追加排除规则。
  - checkout 目标目录非空时必须加 -Force（覆盖同名文件）或 -Clean（先清空）。
  - 所有命令都可以加 -Quiet 只输出错误。
'@

function Get-LibraryRoot {
    $p = $Root
    if (-not $p -and $env:SILO_CASES) { $p = $env:SILO_CASES }
    if (-not $p) { $p = Join-Path (Split-Path -Parent $PSScriptRoot) 'cases' }
    return [System.IO.Path]::GetFullPath($p)
}

function Write-Info {
    param([string]$Text)
    if (-not $script:QuietMode) { Write-Host $Text }
}

function Get-Timestamp {
    return [DateTime]::Now.ToString('yyyy-MM-ddTHH:mm:sszzz')
}

function Format-Size {
    param([long]$Bytes)
    if ($Bytes -ge 1GB) { return ('{0:0.0} GB' -f ($Bytes / 1GB)) }
    if ($Bytes -ge 1MB) { return ('{0:0.0} MB' -f ($Bytes / 1MB)) }
    if ($Bytes -ge 1KB) { return ('{0:0.0} KB' -f ($Bytes / 1KB)) }
    return ('{0} B' -f $Bytes)
}

function ConvertTo-CaseId {
    param([string]$Raw)
    $id = ([string]$Raw).ToLowerInvariant()
    $id = [System.Text.RegularExpressions.Regex]::Replace($id, '[^a-z0-9._-]+', '-')
    $id = $id.Trim('-', '.')
    if ($id.Length -gt 60) { $id = $id.Substring(0, 60).TrimEnd('-', '.') }
    if (-not $id) { $id = 'case' }
    return $id
}

function As-List {
    param($Value)
    if ($null -eq $Value) { return ,@() }
    return ,@($Value)
}

function Get-CleanTags {
    param($Value)
    $list = New-Object System.Collections.ArrayList
    foreach ($item in @($Value)) {
        if ($null -eq $item) { continue }
        foreach ($part in ([string]$item).Split(',')) {
            $t = $part.Trim()
            if ($t -and -not $list.Contains($t)) { [void]$list.Add($t) }
        }
    }
    return ,$list.ToArray()
}

function Get-EventLogPath {
    return (Join-Path (Join-Path $script:LibRoot 'logs') 'events.jsonl')
}

function Get-LibPath {
    param([string]$Rel)
    return (Join-Path $script:LibRoot (([string]$Rel) -replace '/', '\'))
}

function Write-TextFile {
    param([string]$Path, [string]$Text)
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

function ConvertTo-HashtableDeep {
    param($Value)
    if ($null -eq $Value) { return $null }
    if ($Value -is [System.Collections.IDictionary]) {
        $h = [ordered]@{}
        foreach ($k in @($Value.Keys)) { $h[$k] = ConvertTo-HashtableDeep $Value[$k] }
        return $h
    }
    # 注意：PowerShell 5.1 中空数组也满足 -is [pscustomobject]，必须先判断 IEnumerable
    if ($Value -is [System.Collections.IEnumerable] -and -not ($Value -is [string])) {
        $list = New-Object System.Collections.ArrayList
        foreach ($item in $Value) { [void]$list.Add((ConvertTo-HashtableDeep $item)) }
        return ,$list.ToArray()
    }
    if ($Value -is [pscustomobject]) {
        $h = [ordered]@{}
        foreach ($p in $Value.PSObject.Properties) { $h[$p.Name] = ConvertTo-HashtableDeep $p.Value }
        return $h
    }
    return $Value
}

function Read-JsonFile {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    $raw = [System.IO.File]::ReadAllText($Path, [System.Text.Encoding]::UTF8)
    if ([string]::IsNullOrWhiteSpace($raw)) { return $null }
    return (ConvertTo-HashtableDeep ($raw | ConvertFrom-Json))
}

function Write-JsonFile {
    param([string]$Path, $Value)
    $json = ConvertTo-Json -InputObject $Value -Depth 40
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    $tmp = $Path + '.tmp'
    [System.IO.File]::WriteAllText($tmp, $json, (New-Object System.Text.UTF8Encoding($false)))
    Move-Item -LiteralPath $tmp -Destination $Path -Force
}

function Write-Event {
    param([string]$Cmd, $Data)
    $entry = [ordered]@{ at = (Get-Timestamp); cmd = $Cmd }
    if ($Data) {
        foreach ($k in @($Data.Keys)) { $entry[$k] = $Data[$k] }
    }
    $line = ConvertTo-Json -InputObject $entry -Depth 10 -Compress
    $log = Get-EventLogPath
    $dir = Split-Path -Parent $log
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    if ((Test-Path -LiteralPath $log) -and ((Get-Item -LiteralPath $log).Length -gt 2MB)) {
        Move-Item -LiteralPath $log -Destination ($log + '.1') -Force
    }
    [System.IO.File]::AppendAllText($log, ($line + "`n"), (New-Object System.Text.UTF8Encoding($false)))
}

function Read-EventLines {
    param([int]$Max)
    $log = Get-EventLogPath
    if (-not (Test-Path -LiteralPath $log)) { return ,@() }
    $lines = [System.IO.File]::ReadAllLines($log, [System.Text.Encoding]::UTF8)
    if ($Max -gt 0 -and $lines.Length -gt $Max) {
        $start = $lines.Length - $Max
        $lines = @($lines[$start..($lines.Length - 1)])
    }
    return ,@($lines)
}

function Format-EventLine {
    param($Event)
    $parts = New-Object System.Collections.ArrayList
    [void]$parts.Add([string]$Event['at'])
    [void]$parts.Add(('[{0}]' -f [string]$Event['cmd']))
    if ($Event['case']) {
        $ref = [string]$Event['case']
        if ($Event['version']) { $ref = $ref + '@' + [string]$Event['version'] }
        [void]$parts.Add($ref)
    }
    if ($Event['dest']) { [void]$parts.Add(('→ ' + [string]$Event['dest'])) }
    if ($Event['archive']) { [void]$parts.Add(('→ ' + [string]$Event['archive'])) }
    if ($Event['files']) { [void]$parts.Add(('{0} 个文件' -f $Event['files'])) }
    if ($Event['bytes']) { [void]$parts.Add((Format-Size ([long]$Event['bytes']))) }
    if ($Event['reused']) { [void]$parts.Add('(复用)') }
    if ($Event['trash']) { [void]$parts.Add(('trash: ' + [string]$Event['trash'])) }
    if ($Event['message']) { [void]$parts.Add([string]$Event['message']) }
    return ($parts -join '  ')
}

function Assert-Library {
    $libFile = Join-Path $script:LibRoot 'library.json'
    if (-not (Test-Path -LiteralPath $libFile)) {
        throw ("用例库尚未初始化：{0}`n先运行：tools\cases.ps1 init" -f $script:LibRoot)
    }
}

function Read-Library {
    Assert-Library
    $libFile = Join-Path $script:LibRoot 'library.json'
    $lib = Read-JsonFile $libFile
    if ($null -eq $lib) { throw ("library.json 无法解析：{0}" -f $libFile) }
    if ($null -eq $lib['cases']) { $lib['cases'] = @() }
    return $lib
}

function Find-Case {
    param($Library, [string]$CaseId)
    foreach ($c in (As-List $Library['cases'])) {
        if ($null -eq $c) { continue }
        if ([string]$c['id'] -eq $CaseId) { return $c }
    }
    return $null
}

function Get-Versions {
    param($Case)
    $list = New-Object System.Collections.ArrayList
    foreach ($v in (As-List $Case['versions'])) {
        if ($null -ne $v) { [void]$list.Add($v) }
    }
    return ,$list.ToArray()
}

function Read-Manifest {
    param($VersionEntry)
    $p = Get-LibPath ([string]$VersionEntry['manifest'])
    $m = Read-JsonFile $p
    if ($null -eq $m) { throw ("清单缺失或无法解析：{0}" -f $p) }
    return $m
}

function Get-FileSha256 {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-TextSha256 {
    param([string]$Text)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { $hash = $sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Text)) }
    finally { $sha.Dispose() }
    return [System.BitConverter]::ToString($hash).Replace('-', '').ToLowerInvariant()
}

function Get-EntrySha256 {
    param($Entry)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $stream = $Entry.Open()
    try { $hash = $sha.ComputeHash($stream) }
    finally { $stream.Dispose(); $sha.Dispose() }
    return [System.BitConverter]::ToString($hash).Replace('-', '').ToLowerInvariant()
}

function Test-Excluded {
    param([string]$Rel, [string[]]$Extra, [bool]$IncludeAll)
    if (-not $IncludeAll) {
        foreach ($seg in ($Rel -split '/')) {
            if ($script:DefaultSkip -contains $seg.ToLowerInvariant()) { return $true }
        }
    }
    foreach ($item in @($Extra)) {
        if ($null -eq $item) { continue }
        foreach ($rawPat in ([string]$item).Split(',')) {
            $pat = $rawPat.Trim().Replace('\', '/')
            if (-not $pat) { continue }
            if ($pat.Contains('/')) {
                if ($Rel -like $pat) { return $true }
            } else {
                foreach ($seg in ($Rel -split '/')) {
                    if ($seg -like $pat) { return $true }
                }
            }
        }
    }
    return $false
}

function Get-SourceFiles {
    param([string]$SrcRoot, [string[]]$Extra, [bool]$IncludeAll)
    $items = New-Object System.Collections.ArrayList
    $base = $SrcRoot.TrimEnd('\', '/')
    $libPrefix = $script:LibRoot.TrimEnd('\', '/') + '\'
    foreach ($f in @(Get-ChildItem -LiteralPath $base -Recurse -File -Force -ErrorAction Stop)) {
        $full = $f.FullName
        if ($full.Length -le $base.Length) { continue }
        if ($full.StartsWith($libPrefix, [StringComparison]::OrdinalIgnoreCase)) { continue }
        $rel = $full.Substring($base.Length).TrimStart('\', '/') -replace '\\', '/'
        if (-not $rel) { continue }
        if (Test-Excluded -Rel $rel -Extra $Extra -IncludeAll $IncludeAll) { continue }
        [void]$items.Add([pscustomobject]@{ rel = $rel; full = $full; size = [long]$f.Length })
    }
    $arr = $items.ToArray()
    if ($arr.Count -eq 0) { return ,@() }
    $rels = [string[]]@($arr | ForEach-Object { $_.rel })
    [Array]::Sort($rels, [System.StringComparer]::Ordinal)
    $map = @{}
    foreach ($x in $arr) { $map[$x.rel] = $x }
    $sorted = New-Object System.Collections.ArrayList
    foreach ($r in $rels) { [void]$sorted.Add($map[$r]) }
    return ,$sorted.ToArray()
}

function New-Manifest {
    param([object[]]$Files)
    $list = New-Object System.Collections.ArrayList
    $bytes = [long]0
    $sb = New-Object System.Text.StringBuilder
    foreach ($f in $Files) {
        $h = Get-FileSha256 $f.full
        [void]$list.Add([ordered]@{ path = $f.rel; size = [long]$f.size; sha256 = $h })
        $bytes += [long]$f.size
        [void]$sb.Append($f.rel).Append("`t").Append(([string]$f.size)).Append("`t").Append($h).Append("`n")
    }
    $hash = Get-TextSha256 $sb.ToString()
    return [pscustomobject]@{ Files = $list.ToArray(); Bytes = $bytes; Hash = $hash }
}

function New-ZipFromFiles {
    param([object[]]$Files, [string]$ZipPath)
    $dir = Split-Path -Parent $ZipPath
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
    $archive = [System.IO.Compression.ZipFile]::Open($ZipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($f in $Files) {
            [void][System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                $archive, [string]$f.full, [string]$f.rel,
                [System.IO.Compression.CompressionLevel]::Optimal)
        }
    } finally {
        $archive.Dispose()
    }
}

function Expand-ZipTo {
    param([string]$ZipPath, [string]$Dest)
    $destFull = ([System.IO.Path]::GetFullPath($Dest)).TrimEnd('\', '/') + '\'
    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $archive.Entries) {
            if ($entry.FullName.EndsWith('/')) { continue }
            $rel = $entry.FullName.Replace('\', '/')
            $target = [System.IO.Path]::GetFullPath((Join-Path $Dest ($rel -replace '/', '\')))
            if (-not $target.StartsWith($destFull, [StringComparison]::OrdinalIgnoreCase)) {
                throw ("压缩包包含越界路径：{0}" -f $rel)
            }
            $parent = Split-Path -Parent $target
            if ($parent -and -not (Test-Path -LiteralPath $parent)) {
                New-Item -ItemType Directory -Force -Path $parent | Out-Null
            }
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target, $true)
        }
    } finally {
        $archive.Dispose()
    }
}

function Get-ExportItems {
    $items = New-Object System.Collections.ArrayList
    foreach ($n in @('library.json', 'checkouts.json')) {
        $p = Join-Path $script:LibRoot $n
        if (Test-Path -LiteralPath $p) { [void]$items.Add([pscustomobject]@{ rel = $n; full = $p }) }
    }
    $objRoot = Join-Path $script:LibRoot 'objects'
    if (Test-Path -LiteralPath $objRoot) {
        $base = $script:LibRoot.TrimEnd('\', '/')
        foreach ($f in @(Get-ChildItem -LiteralPath $objRoot -Recurse -File -Force)) {
            $rel = $f.FullName.Substring($base.Length).TrimStart('\', '/') -replace '\\', '/'
            [void]$items.Add([pscustomobject]@{ rel = $rel; full = $f.FullName })
        }
    }
    $log = Get-EventLogPath
    if (Test-Path -LiteralPath $log) { [void]$items.Add([pscustomobject]@{ rel = 'logs/events.jsonl'; full = $log }) }
    return ,$items.ToArray()
}

function Resolve-Ref {
    param([string]$Ref)
    if (-not $Ref) { throw '缺少用例名' }
    $caseId = $Ref
    $want = ''
    $at = $Ref.IndexOf('@')
    if ($at -ge 0) {
        $caseId = $Ref.Substring(0, $at)
        $want = $Ref.Substring($at + 1)
    }
    if (-not $caseId) { throw ("无效引用：{0}" -f $Ref) }
    $lib = Read-Library
    $case = Find-Case $lib $caseId
    if (-not $case) { throw ("找不到用例：{0}（用 list 查看）" -f $caseId) }
    $versions = Get-Versions $case
    if ($versions.Count -eq 0) { throw ("用例 {0} 没有任何版本" -f $caseId) }
    if (-not $want) {
        $version = $versions[$versions.Count - 1]
    } else {
        $version = $null
        foreach ($v in $versions) {
            $ver = [string]$v['version']
            $tags = Get-CleanTags $v['tags']
            if ($ver -eq $want -or $ver.StartsWith($want) -or ($tags -contains $want)) {
                $version = $v
                break
            }
        }
        if (-not $version) { throw ("找不到版本或标签：{0}@{1}" -f $caseId, $want) }
    }
    return [pscustomobject]@{ Lib = $lib; Case = $case; Version = $version }
}

# ---------------------------------------------------------------- 命令实现

function Invoke-Init {
    foreach ($d in @('', 'objects', 'trash', 'logs', 'tmp', 'export')) {
        $p = $script:LibRoot
        if ($d) { $p = Join-Path $script:LibRoot $d }
        if (-not (Test-Path -LiteralPath $p)) { New-Item -ItemType Directory -Force -Path $p | Out-Null }
    }
    $libFile = Join-Path $script:LibRoot 'library.json'
    if (Test-Path -LiteralPath $libFile) {
        Write-Info ("用例库已存在：{0}" -f $script:LibRoot)
        return
    }
    $lib = [ordered]@{
        schema = 1
        tool = 'silo-cases'
        created = (Get-Timestamp)
        updated = (Get-Timestamp)
        cases = @()
    }
    Write-JsonFile $libFile $lib
    Write-JsonFile (Join-Path $script:LibRoot 'checkouts.json') @()

    $readme = @'
# 测试用例库

由 `tools\cases.ps1` 管理，保存用于测试 Silo 智能体的工作区快照。
每个用例可以有多个版本（zip），按内容哈希区分，可随时检出。

```text
library.json                 索引
objects\<用例>\<版本>.zip    工作区快照
objects\<用例>\<版本>.json   清单（路径 / 大小 / sha256）
checkouts.json               检出记录
logs\events.jsonl            操作日志
trash\                       软删除与 gc 归档
tmp\                         临时文件（可随时清空）
export\                      export 默认输出
```

常用命令：

```powershell
tools\cases.ps1 add .\某工作区 -Id demo -Tag smoke
tools\cases.ps1 list
tools\cases.ps1 checkout demo -Out D:\tmp\demo-ws
tools\cases.ps1 show demo
tools\cases.ps1 diff demo@<旧版本> demo@<新版本>
tools\cases.ps1 export -Path D:\backup\cases.zip
```

完整的对象目录与日志建议随仓库一起备份；`tmp\` 与 `export\` 可忽略。
'@
    Write-TextFile (Join-Path $script:LibRoot 'README.md') $readme
    Write-Event 'init' @{}
    Write-Info ("已创建用例库：{0}" -f $script:LibRoot)
    Write-Info '下一步：tools\cases.ps1 add <工作区文件夹> -Id <用例名>'
}

function Invoke-Add {
    if (-not $Arg1) {
        throw '用法：cases.ps1 add <工作区文件夹> [-Id 名字] [-Name 显示名] [-Tag 标签1,标签2] [-Message 说明]'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $script:LibRoot 'library.json'))) { Invoke-Init }
    $resolved = Resolve-Path -LiteralPath $Arg1 -ErrorAction Stop
    $srcRoot = $resolved.Path.TrimEnd('\', '/')
    if (-not (Test-Path -LiteralPath $srcRoot -PathType Container)) {
        throw ("不是文件夹：{0}" -f $srcRoot)
    }
    $files = Get-SourceFiles -SrcRoot $srcRoot -Extra $Exclude -IncludeAll ([bool]$IncludeAll)
    if ($files.Count -eq 0) {
        throw ("目录里没有可打包的文件（是否全被排除？）：{0}" -f $srcRoot)
    }
    $manifest = New-Manifest -Files $files
    $hash = $manifest.Hash
    $version = $hash.Substring(0, 12)
    $leaf = Split-Path -Leaf $srcRoot
    if ($Id) { $caseId = ConvertTo-CaseId $Id } else { $caseId = ConvertTo-CaseId $leaf }
    $caseName = $leaf
    if ($Name) { $caseName = $Name }
    $msg = ''
    if ($Message) { $msg = $Message }
    $newTags = Get-CleanTags $Tag

    $lib = Read-Library
    $case = Find-Case $lib $caseId
    if (-not $case) {
        $case = [ordered]@{
            id = $caseId
            name = $caseName
            created = (Get-Timestamp)
            updated = (Get-Timestamp)
            tags = @()
            versions = @()
        }
        $caseList = As-List $lib['cases']
        $lib['cases'] = @($caseList + @($case))
    }

    $versions = Get-Versions $case
    if ($versions.Count -gt 0) {
        $latest = $versions[$versions.Count - 1]
        if ([string]$latest['hash'] -eq $hash) {
            $changed = $false
            $tags = New-Object System.Collections.ArrayList
            foreach ($t in (Get-CleanTags $latest['tags'])) { [void]$tags.Add($t) }
            foreach ($t in $newTags) {
                if (-not $tags.Contains($t)) { [void]$tags.Add($t); $changed = $true }
            }
            if ($changed) { $latest['tags'] = $tags.ToArray() }
            $caseTagList = New-Object System.Collections.ArrayList
            foreach ($t in (Get-CleanTags $case['tags'])) { [void]$caseTagList.Add($t) }
            foreach ($t in $newTags) { if (-not $caseTagList.Contains($t)) { [void]$caseTagList.Add($t) } }
            $case['tags'] = $caseTagList.ToArray()
            if ($msg -and [string]$latest['message'] -ne $msg) { $latest['message'] = $msg; $changed = $true }
            if ($Name -and [string]$case['name'] -ne $Name) { $case['name'] = $Name; $changed = $true }
            if ($changed) {
                $case['updated'] = Get-Timestamp
                $lib['updated'] = Get-Timestamp
                Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
                Write-Event 'add' @{ case = $caseId; version = [string]$latest['version']; reused = $true }
            }
            $note = ''
            if ($changed) { $note = '（标签/说明已更新）' }
            Write-Info ("内容未变化，复用 {0}@{1}{2}" -f $caseId, [string]$latest['version'], $note)
            return
        }
    }

    $stamp = Get-Timestamp
    $objDir = Join-Path (Join-Path $script:LibRoot 'objects') $caseId
    if (-not (Test-Path -LiteralPath $objDir)) { New-Item -ItemType Directory -Force -Path $objDir | Out-Null }
    $tmpDir = Join-Path $script:LibRoot 'tmp'
    if (-not (Test-Path -LiteralPath $tmpDir)) { New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null }
    $tmpZip = Join-Path $tmpDir ('snap-' + [guid]::NewGuid().ToString('N') + '.zip')
    New-ZipFromFiles -Files $files -ZipPath $tmpZip
    $zipPath = Join-Path $objDir ($version + '.zip')
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    Move-Item -LiteralPath $tmpZip -Destination $zipPath -Force
    $zipSha = Get-FileSha256 $zipPath

    $manifestObj = [ordered]@{
        schema = 1
        tool = 'silo-cases'
        case = $caseId
        version = $version
        hash = $hash
        at = $stamp
        source = $srcRoot
        message = $msg
        tags = $newTags
        bytes = $manifest.Bytes
        files = $manifest.Files
        zipSha256 = $zipSha
        exclude = [ordered]@{ default = (-not [bool]$IncludeAll); patterns = @($Exclude | Where-Object { $_ }) }
    }
    Write-JsonFile (Join-Path $objDir ($version + '.json')) $manifestObj

    $entry = [ordered]@{
        version = $version
        at = $stamp
        message = $msg
        tags = $newTags
        files = $manifest.Files.Count
        bytes = $manifest.Bytes
        hash = $hash
        zip = ('objects/{0}/{1}.zip' -f $caseId, $version)
        manifest = ('objects/{0}/{1}.json' -f $caseId, $version)
        zipSha256 = $zipSha
    }
    $case['versions'] = @($versions + @($entry))
    $case['updated'] = $stamp
    $lib['updated'] = $stamp
    $caseTags = New-Object System.Collections.ArrayList
    foreach ($t in (Get-CleanTags $case['tags'])) { [void]$caseTags.Add($t) }
    foreach ($t in $newTags) { if (-not $caseTags.Contains($t)) { [void]$caseTags.Add($t) } }
    $case['tags'] = $caseTags.ToArray()

    Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
    Write-Event 'add' @{
        case = $caseId; version = $version; files = $manifest.Files.Count
        bytes = $manifest.Bytes; source = $srcRoot; zipSha256 = $zipSha
    }

    Write-Info ("已保存 {0}@{1}" -f $caseId, $version)
    Write-Info ("  {0} 个文件，{1}，源：{2}" -f $manifest.Files.Count, (Format-Size ([long]$manifest.Bytes)), $srcRoot)
    if ($newTags.Count -gt 0) { Write-Info ("  标签：{0}" -f ($newTags -join ', ')) }
    if ($msg) { Write-Info ("  说明：{0}" -f $msg) }
}

function Invoke-List {
    Assert-Library
    $lib = Read-Library
    $cases = As-List $lib['cases']
    if ($cases.Count -eq 0) {
        Write-Info '用例库为空。用 add <文件夹> 添加工作区快照。'
        return
    }
    $rows = @()
    foreach ($c in ($cases | Sort-Object { [string]$_['id'] })) {
        if ($null -eq $c) { continue }
        $vs = Get-Versions $c
        $latest = $null
        if ($vs.Count -gt 0) { $latest = $vs[$vs.Count - 1] }
        $row = [ordered]@{
            ID = [string]$c['id']
            '版本' = $vs.Count
            '最新' = '-'
            '文件' = 0
            '大小' = '-'
            '更新' = [string]$c['updated']
            '名称' = [string]$c['name']
            '标签' = ((Get-CleanTags $c['tags']) -join ',')
        }
        if ($latest) {
            $row['最新'] = [string]$latest['version']
            $row['文件'] = [int]$latest['files']
            $row['大小'] = Format-Size ([long]$latest['bytes'])
        }
        $rows += [pscustomobject]$row
    }
    Write-Info (($rows | Format-Table -AutoSize | Out-String -Width 240).TrimEnd())
}

function Invoke-Show {
    if (-not $Arg1) { throw '用法：cases.ps1 show <用例[@版本]>' }
    $r = Resolve-Ref $Arg1
    $case = $r.Case
    $version = $r.Version
    $versions = Get-Versions $case

    Write-Info ("用例   {0}  {1}" -f $case['id'], $case['name'])
    Write-Info ("创建   {0}" -f $case['created'])
    Write-Info ("更新   {0}" -f $case['updated'])
    Write-Info ("标签   {0}" -f ((Get-CleanTags $case['tags']) -join ', '))
    Write-Info ("版本   {0} 个" -f $versions.Count)
    Write-Info ''

    $rows = @()
    foreach ($v in $versions) {
        $mark = ''
        if ([string]$v['version'] -eq [string]$version['version']) { $mark = '*' }
        $rows += [pscustomobject]@{
            '标记' = $mark
            '版本' = [string]$v['version']
            '时间' = [string]$v['at']
            '文件' = [int]$v['files']
            '大小' = (Format-Size ([long]$v['bytes']))
            '标签' = ((Get-CleanTags $v['tags']) -join ',')
            '说明' = [string]$v['message']
        }
    }
    Write-Info (($rows | Format-Table -AutoSize | Out-String -Width 240).TrimEnd())

    $m = Read-Manifest $version
    $files = As-List $m['files']
    Write-Info ''
    Write-Info ("文件   {0} 个，{1}（{2}@{3}）" -f $files.Count, (Format-Size ([long]$m['bytes'])), $case['id'], $version['version'])
    $n = 0
    foreach ($f in $files) {
        $n++
        if ($Limit -gt 0 -and $n -gt $Limit) {
            Write-Info ("  ... 其余 {0} 个（用 -Limit 调整）" -f ($files.Count - $Limit))
            break
        }
        Write-Info ("  {0,10}  {1}" -f (Format-Size ([long]$f['size'])), $f['path'])
    }
}

function Invoke-Log {
    Assert-Library
    if ($Arg1) {
        $lib = Read-Library
        $case = Find-Case $lib $Arg1
        if (-not $case) { throw ("找不到用例：{0}" -f $Arg1) }
        $vs = Get-Versions $case
        Write-Info ("{0}  {1}  共 {2} 个版本" -f $case['id'], $case['name'], $vs.Count)
        $rows = @()
        foreach ($v in $vs) {
            $rows += [pscustomobject]@{
                '版本' = [string]$v['version']
                '时间' = [string]$v['at']
                '文件' = [int]$v['files']
                '大小' = (Format-Size ([long]$v['bytes']))
                '标签' = ((Get-CleanTags $v['tags']) -join ',')
                '说明' = [string]$v['message']
            }
        }
        Write-Info (($rows | Format-Table -AutoSize | Out-String -Width 240).TrimEnd())
        return
    }
    $lines = Read-EventLines $Limit
    if ($lines.Count -eq 0) { Write-Info '还没有操作记录。'; return }
    foreach ($line in $lines) {
        $ev = $null
        try { $ev = ConvertTo-HashtableDeep ($line | ConvertFrom-Json) } catch { }
        if ($ev) { Write-Info (Format-EventLine $ev) } else { Write-Info $line }
    }
}

function Invoke-Checkout {
    if (-not $Arg1) { throw '用法：cases.ps1 checkout <用例[@版本]> -Out <目录> [-Force] [-Clean] [-VerifyFiles]' }
    if (-not $Out) { throw '缺少 -Out <目标目录>' }
    $r = Resolve-Ref $Arg1
    $dest = $Out
    if (-not [System.IO.Path]::IsPathRooted($dest)) { $dest = Join-Path (Get-Location).Path $dest }
    $dest = [System.IO.Path]::GetFullPath($dest)

    if (Test-Path -LiteralPath $dest) {
        if (-not (Test-Path -LiteralPath $dest -PathType Container)) {
            throw ("目标已存在且不是目录：{0}" -f $dest)
        }
        $children = @(Get-ChildItem -LiteralPath $dest -Force -ErrorAction SilentlyContinue)
        if ($children.Count -gt 0 -and -not $Clean -and -not $Force) {
            throw ("目标目录非空：{0}`n用 -Force 覆盖同名文件，或 -Clean 先清空目录。" -f $dest)
        }
    }
    if ($Clean -and (Test-Path -LiteralPath $dest)) { Remove-Item -LiteralPath $dest -Recurse -Force }
    if (-not (Test-Path -LiteralPath $dest)) { New-Item -ItemType Directory -Force -Path $dest | Out-Null }

    $caseId = [string]$r.Case['id']
    $ver = [string]$r.Version['version']
    $zipPath = Get-LibPath ([string]$r.Version['zip'])
    if (-not (Test-Path -LiteralPath $zipPath)) {
        throw ("压缩包缺失：{0}（运行 verify 检查）" -f $zipPath)
    }

    Expand-ZipTo -ZipPath $zipPath -Dest $dest

    $m = Read-Manifest $r.Version
    $manifestFiles = As-List $m['files']
    $missing = New-Object System.Collections.ArrayList
    $broken = New-Object System.Collections.ArrayList
    foreach ($f in $manifestFiles) {
        $p = Join-Path $dest (([string]$f['path']) -replace '/', '\')
        if (-not (Test-Path -LiteralPath $p)) { [void]$missing.Add([string]$f['path']); continue }
        $len = (Get-Item -LiteralPath $p).Length
        if ($len -ne [long]$f['size']) { [void]$broken.Add([string]$f['path']); continue }
        if ($VerifyFiles -and ((Get-FileSha256 $p) -ne [string]$f['sha256'])) { [void]$broken.Add([string]$f['path']) }
    }
    if ($missing.Count -gt 0 -or $broken.Count -gt 0) {
        $detail = (($missing.ToArray() + $broken.ToArray()) -join "`n")
        throw ("解压后校验失败：缺失 {0} 个，异常 {1} 个`n{2}" -f $missing.Count, $broken.Count, $detail)
    }

    $ckFile = Join-Path $script:LibRoot 'checkouts.json'
    $raw = Read-JsonFile $ckFile
    $list = @()
    if ($raw) { $list = As-List $raw }
    $record = [ordered]@{
        at = (Get-Timestamp)
        case = $caseId
        version = $ver
        dest = $dest
        files = $manifestFiles.Count
        bytes = [long]$m['bytes']
    }
    Write-JsonFile $ckFile @($list + @($record))
    Write-Event 'checkout' @{
        case = $caseId; version = $ver; dest = $dest
        files = $manifestFiles.Count; bytes = [long]$m['bytes']
    }

    Write-Info ("已检出 {0}@{1} → {2}" -f $caseId, $ver, $dest)
    Write-Info ("  {0} 个文件，{1}" -f $manifestFiles.Count, (Format-Size ([long]$m['bytes'])))
}

function Invoke-Diff {
    if (-not $Arg1 -or -not $Arg2) { throw '用法：cases.ps1 diff <用例@版本A> <用例@版本B>' }
    $ra = Resolve-Ref $Arg1
    $rb = Resolve-Ref $Arg2
    $ma = Read-Manifest $ra.Version
    $mb = Read-Manifest $rb.Version
    $fa = @{}
    foreach ($f in (As-List $ma['files'])) { $fa[[string]$f['path']] = $f }
    $fb = @{}
    foreach ($f in (As-List $mb['files'])) { $fb[[string]$f['path']] = $f }

    $added = New-Object System.Collections.ArrayList
    $removed = New-Object System.Collections.ArrayList
    $changed = New-Object System.Collections.ArrayList
    $same = 0
    $paths = New-Object System.Collections.ArrayList
    foreach ($k in $fa.Keys) { [void]$paths.Add($k) }
    foreach ($k in $fb.Keys) { if (-not $paths.Contains($k)) { [void]$paths.Add($k) } }
    $sorted = [string[]]$paths.ToArray()
    [Array]::Sort($sorted, [System.StringComparer]::Ordinal)

    foreach ($p in $sorted) {
        if (-not $fa.ContainsKey($p)) { [void]$added.Add($p) }
        elseif (-not $fb.ContainsKey($p)) { [void]$removed.Add($p) }
        elseif ([string]$fa[$p]['sha256'] -ne [string]$fb[$p]['sha256']) { [void]$changed.Add($p) }
        else { $same++ }
    }

    Write-Info ("比较 {0}@{1}  →  {2}@{3}" -f $ra.Case['id'], $ra.Version['version'], $rb.Case['id'], $rb.Version['version'])
    foreach ($p in $added) { Write-Info ("  + {0}" -f $p) }
    foreach ($p in $removed) { Write-Info ("  - {0}" -f $p) }
    foreach ($p in $changed) { Write-Info ("  ~ {0}" -f $p) }
    Write-Info ("合计：新增 {0}，删除 {1}，修改 {2}，未变 {3}" -f $added.Count, $removed.Count, $changed.Count, $same)
}

function Invoke-Verify {
    Assert-Library
    $lib = Read-Library
    $targets = New-Object System.Collections.ArrayList
    if ($Arg1) {
        $r = Resolve-Ref $Arg1
        [void]$targets.Add([pscustomobject]@{ Case = $r.Case; Version = $r.Version })
    } else {
        foreach ($c in (As-List $lib['cases'])) {
            if ($null -eq $c) { continue }
            foreach ($v in (Get-Versions $c)) {
                [void]$targets.Add([pscustomobject]@{ Case = $c; Version = $v })
            }
        }
    }
    if ($targets.Count -eq 0) { Write-Info '没有可校验的版本。'; return }

    $bad = 0
    foreach ($t in $targets) {
        $label = ('{0}@{1}' -f $t.Case['id'], $t.Version['version'])
        try {
            $zip = Get-LibPath ([string]$t.Version['zip'])
            $man = Get-LibPath ([string]$t.Version['manifest'])
            if (-not (Test-Path -LiteralPath $zip)) { throw '缺少 zip' }
            if (-not (Test-Path -LiteralPath $man)) { throw '缺少清单' }
            $sha = Get-FileSha256 $zip
            $want = [string]$t.Version['zipSha256']
            if ($want -and $sha -ne $want) { throw 'zip 校验和不匹配' }
            $m = Read-Manifest $t.Version
            $expected = @{}
            foreach ($f in (As-List $m['files'])) { $expected[[string]$f['path']] = $f }
            $archive = [System.IO.Compression.ZipFile]::OpenRead($zip)
            try {
                $entries = @($archive.Entries | Where-Object { -not $_.FullName.EndsWith('/') })
                if ($entries.Count -ne $expected.Count) {
                    throw ('条目数不符（zip {0} / 清单 {1}）' -f $entries.Count, $expected.Count)
                }
                if ($VerifyFiles) {
                    foreach ($e in $entries) {
                        $rel = $e.FullName.Replace('\', '/')
                        if (-not $expected.ContainsKey($rel)) { throw ("清单里没有条目：{0}" -f $rel) }
                        if ((Get-EntrySha256 $e) -ne [string]$expected[$rel]['sha256']) {
                            throw ("内容校验失败：{0}" -f $rel)
                        }
                    }
                }
            } finally { $archive.Dispose() }
            Write-Info ("OK    {0}" -f $label)
        } catch {
            $bad++
            Write-Info ("FAIL  {0}  {1}" -f $label, $_.Exception.Message)
        }
    }
    if ($bad -gt 0) { throw ("{0} 个版本校验失败" -f $bad) }
    Write-Info ("全部通过：{0} 个版本" -f $targets.Count)
}

function Invoke-Remove {
    Assert-Library
    if (-not $Arg1) { throw '用法：cases.ps1 rm <用例[@版本]> -Yes' }
    if (-not $Yes) { throw '删除会移到 trash（可 restore），需要加 -Yes 确认。' }
    $r = Resolve-Ref $Arg1
    $lib = $r.Lib
    $case = $r.Case
    $caseId = [string]$case['id']
    $hasVersion = $Arg1.Contains('@')
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $trashRoot = Join-Path $script:LibRoot 'trash'
    if (-not (Test-Path -LiteralPath $trashRoot)) { New-Item -ItemType Directory -Force -Path $trashRoot | Out-Null }
    $objDir = Join-Path (Join-Path $script:LibRoot 'objects') $caseId

    if (-not $hasVersion) {
        $trashId = ('{0}-{1}' -f $stamp, $caseId)
        $tdir = Join-Path $trashRoot $trashId
        New-Item -ItemType Directory -Force -Path $tdir | Out-Null
        if (Test-Path -LiteralPath $objDir) {
            Move-Item -LiteralPath $objDir -Destination (Join-Path $tdir 'objects') -Force
        }
        Write-JsonFile (Join-Path $tdir 'meta.json') ([ordered]@{
            schema = 1; id = $trashId; kind = 'case'; at = (Get-Timestamp); case = $case
        })
        $caseList = As-List $lib['cases']
        $lib['cases'] = @($caseList | Where-Object { $_ -and [string]$_['id'] -ne $caseId })
        $lib['updated'] = Get-Timestamp
        Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
        Write-Event 'rm' @{ case = $caseId; trash = $trashId }
        Write-Info ("已移入回收站：{0}（restore {1} 可恢复）" -f $caseId, $trashId)
        return
    }

    $version = $r.Version
    $ver = [string]$version['version']
    $vs = Get-Versions $case
    if ($vs.Count -le 1) {
        throw ('{0} 只有一个版本，请用 rm {0} -Yes 删除整个用例' -f $caseId)
    }
    $trashId = ('{0}-{1}-{2}' -f $stamp, $caseId, $ver)
    $tdir = Join-Path $trashRoot $trashId
    $objT = Join-Path $tdir 'objects'
    New-Item -ItemType Directory -Force -Path $objT | Out-Null
    foreach ($ext in @('zip', 'json')) {
        $p = Join-Path $objDir ($ver + '.' + $ext)
        if (Test-Path -LiteralPath $p) { Move-Item -LiteralPath $p -Destination (Join-Path $objT ($ver + '.' + $ext)) -Force }
    }
    Write-JsonFile (Join-Path $tdir 'meta.json') ([ordered]@{
        schema = 1; id = $trashId; kind = 'version'; at = (Get-Timestamp)
        case = $caseId; name = [string]$case['name']; version = $version
    })
    $case['versions'] = @($vs | Where-Object { [string]$_['version'] -ne $ver })
    $case['updated'] = Get-Timestamp
    $lib['updated'] = Get-Timestamp
    Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
    Write-Event 'rm' @{ case = $caseId; version = $ver; trash = $trashId }
    Write-Info ("已移入回收站：{0}@{1}（restore {2} 可恢复）" -f $caseId, $ver, $trashId)
}

function Invoke-Trash {
    Assert-Library
    $trashDir = Join-Path $script:LibRoot 'trash'
    $dirs = @()
    if (Test-Path -LiteralPath $trashDir) {
        $dirs = @(Get-ChildItem -LiteralPath $trashDir -Directory -Force -ErrorAction SilentlyContinue | Sort-Object Name)
    }
    if ($dirs.Count -eq 0) { Write-Info '回收站为空。'; return }
    $rows = @()
    foreach ($d in $dirs) {
        $meta = Read-JsonFile (Join-Path $d.FullName 'meta.json')
        if (-not $meta) {
            $rows += [pscustomobject]@{ 'ID' = $d.Name; '类型' = '?'; '用例' = ''; '版本' = ''; '时间' = ''; '说明' = '缺少 meta.json' }
            continue
        }
        $kind = [string]$meta['kind']
        $caseId = ''
        $caseName = ''
        if ($kind -eq 'case') {
            $caseId = [string]$meta['case']['id']
            $caseName = [string]$meta['case']['name']
        } else {
            $caseId = [string]$meta['case']
            $caseName = [string]$meta['name']
        }
        $ver = ''
        if ($meta['version']) { $ver = [string]$meta['version']['version'] }
        $rows += [pscustomobject]@{
            'ID' = $d.Name
            '类型' = $kind
            '用例' = $caseId
            '版本' = $ver
            '时间' = [string]$meta['at']
            '说明' = $caseName
        }
    }
    Write-Info (($rows | Format-Table -AutoSize | Out-String -Width 240).TrimEnd())
}

function Invoke-Restore {
    Assert-Library
    if (-not $Arg1) { throw '用法：cases.ps1 restore <回收站 ID>' }
    $dir = Join-Path (Join-Path $script:LibRoot 'trash') $Arg1
    if (-not (Test-Path -LiteralPath $dir)) { throw ("回收站里没有：{0}" -f $Arg1) }
    $meta = Read-JsonFile (Join-Path $dir 'meta.json')
    if (-not $meta) { throw '回收站条目的 meta.json 缺失或损坏' }
    $lib = Read-Library
    $kind = [string]$meta['kind']

    if ($kind -eq 'case') {
        $caseId = ConvertTo-CaseId ([string]$meta['case']['id'])
        if (Find-Case $lib $caseId) { throw ("用例 {0} 已存在，无法恢复" -f $caseId) }
        $src = Join-Path $dir 'objects'
        $dst = Join-Path (Join-Path $script:LibRoot 'objects') $caseId
        if (Test-Path -LiteralPath $src) {
            if (Test-Path -LiteralPath $dst) { Remove-Item -LiteralPath $dst -Recurse -Force }
            Move-Item -LiteralPath $src -Destination $dst -Force
        }
        $caseList = As-List $lib['cases']
        $lib['cases'] = @($caseList + @($meta['case']))
        $lib['updated'] = Get-Timestamp
        Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
        Remove-Item -LiteralPath $dir -Recurse -Force
        Write-Event 'restore' @{ case = $caseId; kind = 'case' }
        Write-Info ("已恢复用例 {0}" -f $caseId)
        return
    }

    if ($kind -eq 'version' -or $kind -eq 'gc-version') {
        $caseId = ConvertTo-CaseId ([string]$meta['case'])
        $case = Find-Case $lib $caseId
        if (-not $case) { throw ("用例 {0} 不存在；请先恢复整个用例" -f $caseId) }
        $entry = $meta['version']
        $ver = [string]$entry['version']
        foreach ($v in (Get-Versions $case)) {
            if ([string]$v['version'] -eq $ver) { throw ("版本 {0}@{1} 已存在" -f $caseId, $ver) }
        }
        $srcDir = Join-Path $dir 'objects'
        $objDir = Join-Path (Join-Path $script:LibRoot 'objects') $caseId
        if (-not (Test-Path -LiteralPath $objDir)) { New-Item -ItemType Directory -Force -Path $objDir | Out-Null }
        foreach ($ext in @('zip', 'json')) {
            $p = Join-Path $srcDir ($ver + '.' + $ext)
            if (-not (Test-Path -LiteralPath $p)) { throw ("回收站里缺少 {0}" -f $p) }
            Move-Item -LiteralPath $p -Destination (Join-Path $objDir ($ver + '.' + $ext)) -Force
        }
        $caseVersions = Get-Versions $case
        $case['versions'] = @($caseVersions + @($entry))
        $case['updated'] = Get-Timestamp
        $lib['updated'] = Get-Timestamp
        Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
        Remove-Item -LiteralPath $dir -Recurse -Force
        Write-Event 'restore' @{ case = $caseId; version = $ver; kind = $kind }
        Write-Info ("已恢复版本 {0}@{1}" -f $caseId, $ver)
        return
    }

    throw ("未知的回收站类型：{0}" -f $kind)
}

function Invoke-Export {
    Assert-Library
    $dest = $Path
    if (-not $dest) {
        $dest = Join-Path (Join-Path $script:LibRoot 'export') ('silo-cases-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.zip')
    } elseif (-not [System.IO.Path]::IsPathRooted($dest)) {
        $dest = Join-Path (Get-Location).Path $dest
    }
    $dest = [System.IO.Path]::GetFullPath($dest)
    if (Test-Path -LiteralPath $dest) {
        if (-not $Force) { throw ("归档已存在：{0}（加 -Force 覆盖）" -f $dest) }
        Remove-Item -LiteralPath $dest -Force
    }
    $parent = Split-Path -Parent $dest
    if ($parent -and -not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }

    $lib = Read-Library
    $cases = As-List $lib['cases']
    $versionCount = 0
    foreach ($c in $cases) { $versionCount += (Get-Versions $c).Count }

    $tmpDir = Join-Path $script:LibRoot 'tmp'
    if (-not (Test-Path -LiteralPath $tmpDir)) { New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null }
    $metaPath = Join-Path $tmpDir ('export-' + [guid]::NewGuid().ToString('N') + '.json')
    Write-JsonFile $metaPath ([ordered]@{
        schema = 1
        tool = 'silo-cases'
        at = (Get-Timestamp)
        source = $script:LibRoot
        cases = $cases.Count
        versions = $versionCount
    })

    $items = Get-ExportItems
    $items += [pscustomobject]@{ rel = 'EXPORT.json'; full = $metaPath }
    New-ZipFromFiles -Files $items -ZipPath $dest
    Remove-Item -LiteralPath $metaPath -Force -ErrorAction SilentlyContinue

    $size = (Get-Item -LiteralPath $dest).Length
    $sha = Get-FileSha256 $dest
    Write-Event 'export' @{ archive = $dest; cases = $cases.Count; versions = $versionCount; bytes = $size }
    Write-Info ("已导出 {0}" -f $dest)
    Write-Info ("  用例 {0}，版本 {1}，大小 {2}" -f $cases.Count, $versionCount, (Format-Size ([long]$size)))
    Write-Info ("  sha256 {0}" -f $sha)
}

function Invoke-Import {
    if (-not $Arg1) { throw '用法：cases.ps1 import <归档.zip>' }
    if (-not (Test-Path -LiteralPath (Join-Path $script:LibRoot 'library.json'))) { Invoke-Init }
    $zip = $Arg1
    if (-not [System.IO.Path]::IsPathRooted($zip)) { $zip = Join-Path (Get-Location).Path $zip }
    $zip = [System.IO.Path]::GetFullPath($zip)
    if (-not (Test-Path -LiteralPath $zip)) { throw ("找不到归档：{0}" -f $zip) }

    $tmpDir = Join-Path $script:LibRoot 'tmp'
    if (-not (Test-Path -LiteralPath $tmpDir)) { New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null }
    $stage = Join-Path $tmpDir ('import-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        Expand-ZipTo -ZipPath $zip -Dest $stage
        $inLib = Read-JsonFile (Join-Path $stage 'library.json')
        if ($null -eq $inLib) { throw '归档里没有 library.json，不是本工具导出的归档' }

        $lib = Read-Library
        $addedCases = 0
        $addedVersions = 0
        $skipped = 0
        $problems = New-Object System.Collections.ArrayList

        foreach ($inCase in (As-List $inLib['cases'])) {
            if ($null -eq $inCase) { continue }
            $caseId = ConvertTo-CaseId ([string]$inCase['id'])
            $existing = Find-Case $lib $caseId
            if (-not $existing) {
                $existing = [ordered]@{
                    id = $caseId
                    name = [string]$inCase['name']
                    created = [string]$inCase['created']
                    updated = [string]$inCase['updated']
                    tags = (Get-CleanTags $inCase['tags'])
                    versions = @()
                }
                $caseList = As-List $lib['cases']
                $lib['cases'] = @($caseList + @($existing))
                $addedCases++
            }

            foreach ($v in (As-List $inCase['versions'])) {
                if ($null -eq $v) { continue }
                $ver = [string]$v['version']
                if (-not $ver) { continue }
                $dup = $false
                foreach ($ev in (Get-Versions $existing)) {
                    if ([string]$ev['hash'] -eq [string]$v['hash'] -or [string]$ev['version'] -eq $ver) { $dup = $true; break }
                }
                if ($dup) { $skipped++; continue }

                $srcZipRel = [string]$v['zip']
                if (-not $srcZipRel) { $srcZipRel = ('objects/{0}/{1}.zip' -f $caseId, $ver) }
                $srcManRel = [string]$v['manifest']
                if (-not $srcManRel) { $srcManRel = ('objects/{0}/{1}.json' -f $caseId, $ver) }
                $srcZip = Join-Path $stage ($srcZipRel -replace '/', '\')
                $srcMan = Join-Path $stage ($srcManRel -replace '/', '\')
                if (-not (Test-Path -LiteralPath $srcZip)) { [void]$problems.Add(('{0}@{1} 缺少 zip' -f $caseId, $ver)); continue }
                if (-not (Test-Path -LiteralPath $srcMan)) { [void]$problems.Add(('{0}@{1} 缺少清单' -f $caseId, $ver)); continue }
                $sha = Get-FileSha256 $srcZip
                $want = [string]$v['zipSha256']
                if ($want -and $sha -ne $want) {
                    throw ("归档损坏：{0}@{1} 的 zip 校验和不匹配" -f $caseId, $ver)
                }

                $objDir = Join-Path (Join-Path $script:LibRoot 'objects') $caseId
                if (-not (Test-Path -LiteralPath $objDir)) { New-Item -ItemType Directory -Force -Path $objDir | Out-Null }
                Copy-Item -LiteralPath $srcZip -Destination (Join-Path $objDir ($ver + '.zip')) -Force
                Copy-Item -LiteralPath $srcMan -Destination (Join-Path $objDir ($ver + '.json')) -Force

                $entry = [ordered]@{
                    version = $ver
                    at = [string]$v['at']
                    message = [string]$v['message']
                    tags = (Get-CleanTags $v['tags'])
                    files = [int]$v['files']
                    bytes = [long]$v['bytes']
                    hash = [string]$v['hash']
                    zip = ('objects/{0}/{1}.zip' -f $caseId, $ver)
                    manifest = ('objects/{0}/{1}.json' -f $caseId, $ver)
                    zipSha256 = $sha
                }
                $existingVersions = Get-Versions $existing
                $existing['versions'] = @($existingVersions + @($entry))
                $addedVersions++
            }

            if (-not $existing['name'] -and $inCase['name']) { $existing['name'] = [string]$inCase['name'] }
            $tags = New-Object System.Collections.ArrayList
            foreach ($t in (Get-CleanTags $existing['tags'])) { [void]$tags.Add($t) }
            foreach ($t in (Get-CleanTags $inCase['tags'])) { if (-not $tags.Contains($t)) { [void]$tags.Add($t) } }
            $existing['tags'] = $tags.ToArray()
            $existing['updated'] = Get-Timestamp
        }

        $lib['updated'] = Get-Timestamp
        Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
        Write-Event 'import' @{
            archive = $zip; cases = $addedCases; versions = $addedVersions; skipped = $skipped
        }

        Write-Info ("已导入 {0}" -f $zip)
        Write-Info ("  新增用例 {0}，新增版本 {1}，跳过已存在 {2}" -f $addedCases, $addedVersions, $skipped)
        if ($problems.Count -gt 0) {
            Write-Info ("  警告 {0} 条：" -f $problems.Count)
            foreach ($p in $problems) { Write-Info ("    - {0}" -f $p) }
        }
    } finally {
        if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue }
    }
}

function Invoke-Status {
    Assert-Library
    $lib = Read-Library
    $cases = As-List $lib['cases']
    $versions = 0
    $logical = [long]0
    $missing = 0
    foreach ($c in $cases) {
        foreach ($v in (Get-Versions $c)) {
            $versions++
            $logical += [long]$v['bytes']
            $zip = Get-LibPath ([string]$v['zip'])
            $man = Get-LibPath ([string]$v['manifest'])
            if (-not (Test-Path -LiteralPath $zip) -or -not (Test-Path -LiteralPath $man)) { $missing++ }
        }
    }
    $objRoot = Join-Path $script:LibRoot 'objects'
    $disk = [long]0
    if (Test-Path -LiteralPath $objRoot) {
        $sum = (Get-ChildItem -LiteralPath $objRoot -Recurse -File -Force | Measure-Object -Property Length -Sum).Sum
        if ($sum) { $disk = [long]$sum }
    }
    $tmpSize = [long]0
    $tmpDir = Join-Path $script:LibRoot 'tmp'
    if (Test-Path -LiteralPath $tmpDir) {
        $sum = (Get-ChildItem -LiteralPath $tmpDir -Recurse -File -Force -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
        if ($sum) { $tmpSize = [long]$sum }
    }
    $trashCount = 0
    $trashDir = Join-Path $script:LibRoot 'trash'
    if (Test-Path -LiteralPath $trashDir) {
        $trashCount = @(Get-ChildItem -LiteralPath $trashDir -Directory -ErrorAction SilentlyContinue).Count
    }

    Write-Info ("用例库  {0}" -f $script:LibRoot)
    Write-Info ("用例    {0} 个；版本 {1} 个" -f $cases.Count, $versions)
    Write-Info ("内容    {0}；磁盘 {1}；临时 {2}" -f (Format-Size $logical), (Format-Size $disk), (Format-Size $tmpSize))
    Write-Info ("回收站  {0} 项" -f $trashCount)
    if ($missing -gt 0) {
        Write-Info ("缺失    {0} 个版本文件不全（运行 verify 检查）" -f $missing)
    } else {
        Write-Info '完整性  文件齐全（哈希校验请运行 verify -VerifyFiles）'
    }

    $raw = Read-JsonFile (Join-Path $script:LibRoot 'checkouts.json')
    $cks = @()
    if ($raw) { $cks = As-List $raw }
    Write-Info ''
    if ($cks.Count -eq 0) {
        Write-Info '检出记录：无'
    } else {
        Write-Info ("检出记录（最近 {0} 条）：" -f [Math]::Min(5, $cks.Count))
        foreach ($ck in @($cks | Select-Object -Last 5)) {
            Write-Info ("  {0}  {1}@{2} → {3}" -f $ck['at'], $ck['case'], $ck['version'], $ck['dest'])
        }
    }

    $lines = Read-EventLines 5
    if ($lines.Count -gt 0) {
        Write-Info ''
        Write-Info '最近操作：'
        foreach ($line in $lines) {
            $ev = $null
            try { $ev = ConvertTo-HashtableDeep ($line | ConvertFrom-Json) } catch { }
            if ($ev) { Write-Info (Format-EventLine $ev) } else { Write-Info ('  ' + $line) }
        }
    }
}

function Invoke-GC {
    Assert-Library
    $tmpDir = Join-Path $script:LibRoot 'tmp'
    if (Test-Path -LiteralPath $tmpDir) {
        Get-ChildItem -LiteralPath $tmpDir -Force -ErrorAction SilentlyContinue |
            Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
    }

    $removed = 0
    if ($Keep -gt 0) {
        if (-not $Yes) { throw 'gc -Keep 会把旧版本移入 trash，需要 -Yes 确认。' }
        $lib = Read-Library
        $trashRoot = Join-Path $script:LibRoot 'trash'
        if (-not (Test-Path -LiteralPath $trashRoot)) { New-Item -ItemType Directory -Force -Path $trashRoot | Out-Null }
        $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
        foreach ($case in (As-List $lib['cases'])) {
            if ($null -eq $case) { continue }
            $vs = Get-Versions $case
            if ($vs.Count -le $Keep) { continue }
            $caseId = [string]$case['id']
            $objDir = Join-Path (Join-Path $script:LibRoot 'objects') $caseId
            $drop = $vs.Count - $Keep
            for ($i = 0; $i -lt $drop; $i++) {
                $v = $vs[$i]
                $ver = [string]$v['version']
                $trashId = ('{0}-{1}-{2}-gc' -f $stamp, $caseId, $ver)
                $tdir = Join-Path $trashRoot $trashId
                $objT = Join-Path $tdir 'objects'
                New-Item -ItemType Directory -Force -Path $objT | Out-Null
                foreach ($ext in @('zip', 'json')) {
                    $p = Join-Path $objDir ($ver + '.' + $ext)
                    if (Test-Path -LiteralPath $p) { Move-Item -LiteralPath $p -Destination (Join-Path $objT ($ver + '.' + $ext)) -Force }
                }
                Write-JsonFile (Join-Path $tdir 'meta.json') ([ordered]@{
                    schema = 1; id = $trashId; kind = 'gc-version'; at = (Get-Timestamp)
                    case = $caseId; name = [string]$case['name']; version = $v
                })
                $removed++
            }
            $case['versions'] = @($vs | Select-Object -Skip $drop)
            $case['updated'] = Get-Timestamp
        }
        if ($removed -gt 0) {
            $lib['updated'] = Get-Timestamp
            Write-JsonFile (Join-Path $script:LibRoot 'library.json') $lib
            Write-Event 'gc' @{ removed = $removed; keep = $Keep }
        }
        Write-Info ("已归档 {0} 个旧版本到 trash（每个用例保留 {1} 个）" -f $removed, $Keep)
    }

    if ($EmptyTrash) {
        if (-not $Yes) { throw '清空回收站需要 -Yes 确认。' }
        $trashDir = Join-Path $script:LibRoot 'trash'
        $count = 0
        if (Test-Path -LiteralPath $trashDir) {
            $items = @(Get-ChildItem -LiteralPath $trashDir -Force -ErrorAction SilentlyContinue)
            $count = $items.Count
            foreach ($it in $items) { Remove-Item -LiteralPath $it.FullName -Recurse -Force -ErrorAction SilentlyContinue }
        }
        Write-Event 'gc' @{ emptiedTrash = $count }
        Write-Info ("已清空回收站：{0} 项" -f $count)
    }

    if ($Keep -le 0 -and -not $EmptyTrash) { Write-Info '已清理临时文件。' }
}

function Show-Help {
    Write-Host $script:HelpText
}

function Invoke-Cases {
    $script:QuietMode = [bool]$Quiet
    $script:LibRoot = Get-LibraryRoot
    Add-Type -AssemblyName System.IO.Compression -ErrorAction SilentlyContinue
    Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction SilentlyContinue

    if ($Help) { Show-Help; return }
    $cmd = ([string]$Command).Trim().ToLowerInvariant()

    switch ($cmd) {
        'init' { Invoke-Init }
        'add' { Invoke-Add }
        'ls' { Invoke-List }
        'list' { Invoke-List }
        'show' { Invoke-Show }
        'cat' { Invoke-Show }
        'log' { Invoke-Log }
        'checkout' { Invoke-Checkout }
        'co' { Invoke-Checkout }
        'diff' { Invoke-Diff }
        'verify' { Invoke-Verify }
        'rm' { Invoke-Remove }
        'remove' { Invoke-Remove }
        'trash' { Invoke-Trash }
        'restore' { Invoke-Restore }
        'export' { Invoke-Export }
        'import' { Invoke-Import }
        'status' { Invoke-Status }
        'gc' { Invoke-GC }
        'help' { Show-Help }
        '-h' { Show-Help }
        '--help' { Show-Help }
        'version' { Write-Host 'silo-cases 1.0.0' }
        default {
            throw ("未知命令：{0}`n运行 tools\cases.ps1 help 查看用法。" -f $Command)
        }
    }
}

try {
    Invoke-Cases
} catch {
    if (-not $Quiet) { Write-Host ('[cases] 错误：' + $_.Exception.Message) -ForegroundColor Red }
    exit 1
}
