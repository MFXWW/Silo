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

## 内置示例用例（samples\）

仓库根 `samples\` 下是 5 个自包含的测试工作区，可一条命令登记/刷新（内容未变时复用版本）：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\cases.seed.ps1
```

| 用例 | 标签 | 初始状态 |
| --- | --- | --- |
| `broken-import` | smoke, node | `npm test` 中 1 个测试文件因 require 路径写错而加载失败 |
| `py-failing-tests` | smoke, python | 9 个单测 4 项失败 |
| `rust-failing-test` | rust | 7 个单测 4 项失败 |
| `docs-links` | smoke, docs | 2 个坏链接 + 2 个坏锚点 + 1 个日志顺序问题 |
| `edge-unicode` | controller, edge | 中文/空格/深层/二进制路径与默认排除规则的边界用例 |

每个用例的验证命令与预期修复见 `samples\README.md`。