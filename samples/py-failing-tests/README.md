# py-failing-tests

演示「代码有 3 处小 bug，单元测试挂掉」的用例。纯标准库，不需要安装依赖。

## 运行

```powershell
python -m unittest -v
```

或双击 `run-tests.bat`。

## 预期修复

- `test_calc.py` 是规格，不要改测试；只改 `calc.py`。
- 修好后 9 个测试全部通过。
