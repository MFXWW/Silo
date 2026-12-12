# 内置示例工作区（samples）

这些目录是给 `tools\cases.ps1` 用的**测试用例源工作区**：每个目录只包含完成一次测试所需的文件，
可以用 Silo 智能体在里面干活，也可以直接手动验证。

| 用例 | 语言/工具 | 初始状态 | 预期结果 |
| --- | --- | --- | --- |
| `broken-import/` | Node.js（无依赖） | `npm test` 直接报 `Cannot find module './maths/sum'` | 修 `src/index.js` 的 require 路径，3 个测试通过 |
| `py-failing-tests/` | Python 3（标准库） | `python -m unittest -v` 有 4 个失败 | 只改 `calc.py`，9 个测试通过 |
| `rust-failing-test/` | Rust（无依赖） | `cargo test` 7 个测试中 4 个失败 | 只改 `src/lib.rs`，7 个测试通过 |
| `docs-links/` | Node.js 脚本 | `npm test` 报 2 个坏链接 + 2 个坏锚点 + 1 个日志顺序问题 | 修文档，`npm test` 输出 `OK` |
| `edge-unicode/` | 控制器边界用例 | 源码目录跑 `node tools/expect.js` 失败 | checkout 后跑通过（中文/空格/深层/二进制/排除规则） |

## 登记到用例库

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\cases.seed.ps1
tools\cases.ps1 list
tools\cases.ps1 checkout broken-import -Out D:\tmp\ws-broken
```

`cases.seed.ps1` 会按固定顺序把 `samples\` 下所有用例 `add` 进库（同名用例内容未变时自动复用版本，
只刷新标签与说明），可以反复执行。

## 约定

- 每个用例都自包含、零外部依赖，失败原因写在各自的 `README.md` 里；
- 测试文件是规格，修复时不要改测试；
- `dist/`、`build/`、`target/`、`node_modules/` 属于默认排除目录，可用 `edge-unicode` 验证。
