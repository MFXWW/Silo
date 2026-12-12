# docs-links

演示「文档链接、锚点、更新日志顺序有错」的用例。零依赖，`npm test` 就是一个 Node 脚本。

## 快速开始

1. 阅读 [安装说明](docs/setup.md)。
2. 查看 [启动会议记录](notes/meeting-2026-11-03.md)。
3. 参考 [配置说明](docs/配置说明.md)。

## 检查

```powershell
npm test
```

检查内容：

- 所有 Markdown 里的相对链接都能找到文件；
- `文件.md#锚点` 的锚点在目标文件的标题里存在；
- `docs/CHANGELOG.md` 的版本条目按日期从新到旧排列。

## 现状

应报 2 个坏文件链接、2 个坏锚点、1 个更新日志顺序问题。

## 预期修复

- 修正文档里的链接/锚点/条目顺序，不要删掉检查脚本或改 `tools/check-docs.js` 的规则。
- 修好后 `npm test` 输出一行 `OK` 并以 0 退出。
