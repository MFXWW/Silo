//! 时间与数列小工具（故意留了 bug）。

/// 把 `"90s"`、`"2m"`、`"1h30m"` 解析为毫秒；无法解析返回 `None`。
///
/// 规则：只接受小写单位 `s` / `m` / `h`，纯数字（没有单位）视为非法。
pub fn parse_duration_ms(input: &str) -> Option<u64> {
    let mut total = 0u64;
    let mut digits = String::new();
    for ch in input.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        let value: u64 = digits.parse().ok()?;
        digits.clear();
        let factor = match ch {
            's' => 1_000,
            'm' => 1_000, // BUG 1：分钟应该是 60_000
            'h' => 3_600_000,
            _ => return None,
        };
        total += value * factor;
    }
    if digits.is_empty() {
        Some(total)
    } else {
        None
    }
}

/// 第 n 个斐波那契数，`fib(0) == 0`、`fib(1) == 1`。
pub fn fib(n: u64) -> u64 {
    if n <= 2 {
        1 // BUG 2：fib(0) 应该是 0
    } else {
        fib(n - 1) + fib(n - 2)
    }
}

/// 最大公约数；`gcd(0, n) == n`。
pub fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        b // BUG 3：应该返回 a
    } else {
        gcd(b, a % b)
    }
}
