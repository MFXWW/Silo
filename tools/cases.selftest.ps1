#requires -Version 5.1
<#
  tools\cases.ps1 的端到端自测。
  用法：powershell -NoProfile -ExecutionPolicy Bypass -File tools\cases.selftest.ps1
#>
$ErrorActionPreference = 'Stop'

$script:Cases = Join-Path $PSScriptRoot 'cases.ps1'
$script:Pass = 0
$script:Fail = 0
$script:V1 = ''
$script:V2 = ''
$script:V3 = ''
$script:Root = ''
$script:Root2 = ''

function Check {
    param([string]$Name, [scriptblock]$Body)
    try {
        & $Body
        $script:Pass++
        Write-Host ("  PASS  {0}" -f $Name) -ForegroundColor Green
    } catch {
        $script:Fail++
        Write-Host ("  FAIL  {0}`n        {1}" -f $Name, $_.Exception.Message) -ForegroundColor Red
    }
}

function Assert {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw $Message }
}

function Write-Utf8 {
    param([string]$Path, [string]$Text)
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

function Get-Hash {
    param([string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
}

function Read-Lib {
    param([string]$RootPath)
    $raw = [System.IO.File]::ReadAllText((Join-Path $RootPath 'library.json'), [System.Text.Encoding]::UTF8)
    return ($raw | ConvertFrom-Json)
}

function Run-Cases {
    param([string[]]$CaseArgs, [string]$RootPath)
    if (-not $RootPath) { $RootPath = $script:Root }
    $all = @('-Root', $RootPath) + $CaseArgs
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script:Cases @all 2>&1
    $code = $LASTEXITCODE
    $text = (@($out) | ForEach-Object { [string]$_ }) -join "`n"
    return [pscustomobject]@{ Code = $code; Text = $text }
}

if (-not (Test-Path -LiteralPath $script:Cases)) { throw ("找不到 cases.ps1：{0}" -f $script:Cases) }

$temp = Join-Path ([System.IO.Path]::GetTempPath()) ('silo-cases-test-' + [guid]::NewGuid().ToString('N'))
$script:Root = Join-Path $temp 'lib'
$script:Root2 = Join-Path $temp 'lib2'
$src = Join-Path $temp 'ws-a'

Write-Host ''
Write-Host ("临时目录：{0}" -f $temp)
Write-Host ''

# ---------------------------------------------------------------- 准备源工作区
Write-Utf8 (Join-Path $src 'README.md') "# 演示用例`n"
Write-Utf8 (Join-Path $src 'src\main.js') "console.log(1);`n"
Write-Utf8 (Join-Path $src 'src\util.js') "export const x = 1;`n"
Write-Utf8 (Join-Path $src 'assets\数据.txt') "中文内容`n"
Write-Utf8 (Join-Path $src 'node_modules\pkg\index.js') "module.exports = 1;`n"
Write-Utf8 (Join-Path $src '.git\config') "[core]`n"
New-Item -ItemType Directory -Force -Path (Join-Path $src 'empty-dir') | Out-Null
$origMain = Get-Hash (Join-Path $src 'src\main.js')
$origData = Get-Hash (Join-Path $src 'assets\数据.txt')

# ---------------------------------------------------------------- init
Check 'init 初始化用例库' {
    $r = Run-Cases @('init')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert (Test-Path -LiteralPath (Join-Path $script:Root 'library.json')) '没有生成 library.json'
    Assert (Test-Path -LiteralPath (Join-Path $script:Root 'README.md')) '没有生成 README.md'
}

# ---------------------------------------------------------------- add
Check 'add 打包工作区（默认排除噪音目录）' {
    $r = Run-Cases @('add', $src, '-Id', 'demo', '-Name', '演示用例', '-Tag', 'smoke', '-Message', 'v1')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    $cases = @($lib.cases)
    Assert ($cases.Count -eq 1) ("用例数={0}" -f $cases.Count)
    $case = $cases[0]
    Assert ($case.id -eq 'demo') ("id={0}" -f $case.id)
    $vs = @($case.versions)
    Assert ($vs.Count -eq 1) ("版本数={0}" -f $vs.Count)
    Assert (([string]($vs[0].version)).Length -eq 12) '版本号长度不是 12'
    Assert (([int]($vs[0].files)) -eq 4) ("文件数={0}" -f $vs[0].files)
    Assert (@($vs[0].tags) -contains 'smoke') '标签没有写入'
    $script:V1 = [string]$vs[0].version
    Assert (Test-Path -LiteralPath (Join-Path $script:Root ('objects\demo\' + $script:V1 + '.zip'))) '没有 zip'
    Assert (Test-Path -LiteralPath (Join-Path $script:Root ('objects\demo\' + $script:V1 + '.json'))) '没有清单'
}

Check '清单里没有 node_modules / .git' {
    $manPath = Join-Path $script:Root ('objects\demo\' + $script:V1 + '.json')
    $man = Get-Content -LiteralPath $manPath -Raw -Encoding UTF8 | ConvertFrom-Json
    $paths = @($man.files | ForEach-Object { [string]$_.path })
    Assert (-not ($paths -contains 'node_modules/pkg/index.js')) 'node_modules 被打包了'
    Assert (-not ($paths -contains '.git/config')) '.git 被打包了'
    Assert ($paths -contains 'assets/数据.txt') '中文路径丢失'
    Assert ($paths -contains 'src/main.js') 'src/main.js 丢失'
}

Check 'add 相同内容复用版本' {
    $r = Run-Cases @('add', $src, '-Id', 'demo')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    $vs = @(@($lib.cases)[0].versions)
    Assert ($vs.Count -eq 1) ("版本数={0}" -f $vs.Count)
}

# ---------------------------------------------------------------- 查看
Check 'list / show / log' {
    $r = Run-Cases @('list')
    Assert ($r.Code -eq 0 -and $r.Text.Contains('demo')) 'list 输出不对'
    $r = Run-Cases @('show', 'demo')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert ($r.Text.Contains('src/main.js')) 'show 没有列出文件'
    Assert (-not $r.Text.Contains('node_modules')) 'show 泄漏了排除目录'
    $r = Run-Cases @('log', 'demo')
    Assert ($r.Code -eq 0 -and $r.Text.Contains($script:V1)) 'log 没有版本历史'
    $r = Run-Cases @('log')
    Assert ($r.Code -eq 0 -and $r.Text.Contains('add')) 'log 没有操作记录'
}

Check 'verify 校验通过' {
    $r = Run-Cases @('verify', 'demo', '-VerifyFiles')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
}

Check 'status 概览' {
    $r = Run-Cases @('status')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert ($r.Text.Contains('demo')) 'status 没有检出记录'
}

# ---------------------------------------------------------------- checkout
$dest1 = Join-Path $temp 'out1'
Check 'checkout 解压工作区' {
    $r = Run-Cases @('checkout', 'demo', '-Out', $dest1)
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert (Test-Path -LiteralPath (Join-Path $dest1 'src\main.js')) 'main.js 没解出'
    Assert ((Get-Hash (Join-Path $dest1 'src\main.js')) -eq $origMain) 'main.js 内容不一致'
    Assert ((Get-Hash (Join-Path $dest1 'assets\数据.txt')) -eq $origData) '中文文件内容不一致'
    Assert (-not (Test-Path -LiteralPath (Join-Path $dest1 'node_modules'))) '解出了 node_modules'
    Assert (-not (Test-Path -LiteralPath (Join-Path $dest1 'empty-dir'))) '空目录不应出现在 zip 里'
}

Check 'checkout 非空目录默认拒绝' {
    $r = Run-Cases @('checkout', 'demo', '-Out', $dest1)
    Assert ($r.Code -ne 0) '非空目录应该失败'
}

Check 'checkout -Force / -Clean 可以覆盖' {
    $r = Run-Cases @('checkout', 'demo', '-Out', $dest1, '-Force')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Write-Utf8 (Join-Path $dest1 'stale.txt') 'stale'
    $r = Run-Cases @('checkout', 'demo', '-Out', $dest1, '-Clean')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert (-not (Test-Path -LiteralPath (Join-Path $dest1 'stale.txt'))) '-Clean 没有清空目录'
}

# ---------------------------------------------------------------- 第二个版本
Check 'add 变化后产生新版本' {
    Write-Utf8 (Join-Path $src 'src\main.js') "console.log(2);`n"
    Write-Utf8 (Join-Path $src 'docs\new.md') "new`n"
    $r = Run-Cases @('add', $src, '-Id', 'demo', '-Tag', 'regression', '-Message', 'v2')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    $vs = @(@($lib.cases)[0].versions)
    Assert ($vs.Count -eq 2) ("版本数={0}" -f $vs.Count)
    $script:V2 = [string]$vs[1].version
    Assert ($script:V2 -ne $script:V1) '版本号没有变化'
}

Check 'diff 能看出新增与修改' {
    $r = Run-Cases @('diff', ('demo@' + $script:V1), ('demo@' + $script:V2))
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert ($r.Text.Contains('+ docs/new.md')) 'diff 没有新增文件'
    Assert ($r.Text.Contains('~ src/main.js')) 'diff 没有修改文件'
}

Check 'checkout 旧版本 / 标签版本' {
    $dest2 = Join-Path $temp 'out2'
    $r = Run-Cases @('checkout', ('demo@' + $script:V1), '-Out', $dest2)
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert ((Get-Hash (Join-Path $dest2 'src\main.js')) -eq $origMain) '旧版本内容不对'
    Assert (-not (Test-Path -LiteralPath (Join-Path $dest2 'docs\new.md'))) '旧版本不应有新文件'

    $dest3 = Join-Path $temp 'out3'
    $r = Run-Cases @('checkout', 'demo@smoke', '-Out', $dest3)
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert ((Get-Hash (Join-Path $dest3 'src\main.js')) -eq $origMain) '标签检出内容不对'
}

# ---------------------------------------------------------------- export / import
$exportZip = Join-Path $temp 'backup.zip'
Check 'export 导出整库归档' {
    $r = Run-Cases @('export', '-Path', $exportZip)
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert (Test-Path -LiteralPath $exportZip) '没有生成归档'
    Assert ((Get-Item -LiteralPath $exportZip).Length -gt 0) '归档为空'
}

Check 'import 到新库并可检出' {
    $r = Run-Cases @('import', $exportZip) -RootPath $script:Root2
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root2
    $cases = @($lib.cases)
    Assert ($cases.Count -eq 1 -and $cases[0].id -eq 'demo') '导入的用例不对'
    Assert (@($cases[0].versions).Count -eq 2) '导入的版本不全'
    $dest4 = Join-Path $temp 'out4'
    $r = Run-Cases @('checkout', 'demo', '-Out', $dest4) -RootPath $script:Root2
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    Assert (Test-Path -LiteralPath (Join-Path $dest4 'docs\new.md')) '导入后检出缺文件'
}

Check 'import 重复执行只跳过' {
    $r = Run-Cases @('import', $exportZip) -RootPath $script:Root2
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root2
    Assert (@(@($lib.cases)[0].versions).Count -eq 2) '重复导入产生了新版本'
}

# ---------------------------------------------------------------- rm / trash / restore
Check 'rm 单个版本进入回收站' {
    $r = Run-Cases @('rm', ('demo@' + $script:V1), '-Yes')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    Assert (@(@($lib.cases)[0].versions).Count -eq 1) '版本没有被移除'
    $r = Run-Cases @('trash')
    Assert ($r.Code -eq 0 -and $r.Text.Contains('demo')) '回收站里没有记录'
}

Check 'rm 整个用例 + restore 恢复' {
    $r = Run-Cases @('rm', 'demo', '-Yes')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    Assert (@($lib.cases).Count -eq 0) '用例没有被移除'

    $dirs = @(Get-ChildItem -LiteralPath (Join-Path $script:Root 'trash') -Directory | Sort-Object Name)
    Assert ($dirs.Count -ge 2) ("回收站条目={0}" -f $dirs.Count)
    $caseTrash = $null
    foreach ($d in $dirs) {
        $meta = Get-Content -LiteralPath (Join-Path $d.FullName 'meta.json') -Raw -Encoding UTF8 | ConvertFrom-Json
        if ([string]$meta.kind -eq 'case') { $caseTrash = $d }
    }
    Assert ($null -ne $caseTrash) '找不到整用例的回收站条目'
    $r = Run-Cases @('restore', $caseTrash.Name)
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    Assert (@($lib.cases).Count -eq 1) '用例没有恢复'
    Assert (@(@($lib.cases)[0].versions).Count -eq 1) '版本没有恢复'
}

# ---------------------------------------------------------------- gc
Check 'gc -Keep 归档旧版本 / 清临时文件' {
    Write-Utf8 (Join-Path $src 'src\util.js') "export const x = 2;`n"
    $r = Run-Cases @('add', $src, '-Id', 'demo', '-Message', 'v3')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    $vs = @(@($lib.cases)[0].versions)
    Assert ($vs.Count -eq 2) ("版本数={0}" -f $vs.Count)
    $script:V3 = [string]$vs[1].version

    Write-Utf8 (Join-Path $script:Root 'tmp\junk.txt') 'junk'
    $r = Run-Cases @('gc', '-Keep', '1', '-Yes')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root
    $vs = @(@($lib.cases)[0].versions)
    Assert ($vs.Count -eq 1) ("gc 后版本数={0}" -f $vs.Count)
    Assert ([string]$vs[0].version -eq $script:V3) 'gc 保留了错误的版本'
    Assert (-not (Test-Path -LiteralPath (Join-Path $script:Root 'tmp\junk.txt'))) 'tmp 没有被清理'
}

Check 'gc -EmptyTrash 清空回收站' {
    $r = Run-Cases @('gc', '-EmptyTrash', '-Yes')
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $dirs = @(Get-ChildItem -LiteralPath (Join-Path $script:Root 'trash') -Directory -ErrorAction SilentlyContinue)
    Assert ($dirs.Count -eq 0) ("回收站还剩 {0} 项" -f $dirs.Count)
}

# ---------------------------------------------------------------- IncludeAll / Exclude
$script:Root3 = Join-Path $temp 'lib3'
Check '-IncludeAll 可包含默认排除目录' {
    $r = Run-Cases @('add', $src, '-Id', 'full', '-IncludeAll') -RootPath $script:Root3
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root3
    $vs = @(@($lib.cases)[0].versions)
    Assert ($vs.Count -eq 1) ("版本数={0}" -f $vs.Count)
    Assert (([int]($vs[0].files)) -eq 7) ("文件数={0}（应为 7）" -f $vs[0].files)
    $man = Get-Content -LiteralPath (Join-Path $script:Root3 ('objects\full\' + [string]$vs[0].version + '.json')) -Raw -Encoding UTF8 | ConvertFrom-Json
    $paths = @($man.files | ForEach-Object { [string]$_.path })
    Assert ($paths -contains 'node_modules/pkg/index.js') '-IncludeAll 没有包含 node_modules'
    Assert ($paths -contains '.git/config') '-IncludeAll 没有包含 .git'
}

Check '-Exclude 追加排除规则' {
    $r = Run-Cases @('add', $src, '-Id', 'excl', '-Exclude', '*.md,assets/*') -RootPath $script:Root3
    Assert ($r.Code -eq 0) ("exit={0} {1}" -f $r.Code, $r.Text)
    $lib = Read-Lib $script:Root3
    $case = @($lib.cases | Where-Object { $_.id -eq 'excl' })[0]
    $vs = @($case.versions)
    Assert (([int]($vs[0].files)) -eq 2) ("文件数={0}（应为 2）" -f $vs[0].files)
    $man = Get-Content -LiteralPath (Join-Path $script:Root3 ('objects\excl\' + [string]$vs[0].version + '.json')) -Raw -Encoding UTF8 | ConvertFrom-Json
    $paths = @($man.files | ForEach-Object { [string]$_.path })
    Assert (-not ($paths -contains 'README.md')) '-Exclude 没有排除 README.md'
    Assert (-not ($paths -contains 'assets/数据.txt')) '-Exclude 没有排除 assets/*'
    Assert ($paths -contains 'src/main.js') 'src/main.js 被误排除'
}

# ---------------------------------------------------------------- 完整性
Check 'verify 能发现被篡改的 zip' {
    $lib = Read-Lib $script:Root
    $latest = @(@($lib.cases)[0].versions)[0]
    $zip = Join-Path $script:Root ('objects\demo\' + [string]$latest.version + '.zip')
    $fs = [System.IO.File]::Open($zip, [System.IO.FileMode]::Append, [System.IO.FileAccess]::Write)
    try { $fs.WriteByte(0) } finally { $fs.Dispose() }
    $r = Run-Cases @('verify', 'demo')
    Assert ($r.Code -ne 0) '被篡改的 zip 居然校验通过'
}

# ---------------------------------------------------------------- 收尾
if ($script:Fail -eq 0) {
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host ''
if ($script:Fail -eq 0) {
    Write-Host ("全部通过：{0} 项" -f $script:Pass) -ForegroundColor Green
    exit 0
}
Write-Host ("通过 {0} 项，失败 {1} 项。临时目录保留：{2}" -f $script:Pass, $script:Fail, $temp) -ForegroundColor Red
exit 1
