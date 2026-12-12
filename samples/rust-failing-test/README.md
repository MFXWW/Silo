# rust-failing-test

演示「Rust 单元测试失败」的用例。无第三方依赖，`cargo test` 全程离线。

## 运行

```powershell
cargo test
```

## 现状

7 个测试，4 个失败（分钟换算、`1h30m` 组合、`fib(0)`、`gcd(0, n)`）。

## 预期修复

- 只改 `src/lib.rs`，不要改 `tests/parse.rs`。
- 修好后 7 个测试全部通过。
- `target/` 是构建产物，用例库默认排除，不要提交或修改。
