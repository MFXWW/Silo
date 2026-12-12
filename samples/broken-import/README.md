# broken-import

演示「一行 require 路径写错，一个测试文件直接报错」的用例。

## 现状

```text
npm test
Error: Cannot find module './maths/sum'
Require stack:
- ...\src\index.js
```

`test/total.test.js` 因此加载失败；`src/index.js` 引用了不存在的 `./maths/sum`，而真实文件是 `src/math/sum.js`。

## 预期修复

- 只改源码（`src/`），不要改 `test/`。
- 修好后 `npm test` 应该 3 个测试全部通过。
- `dist/bundle.js` 是过期的构建产物，不要改它（用例库默认也会排除 `dist/`）。
- 不需要安装任何依赖（测试用 Node 内置的 `node:test`）。
