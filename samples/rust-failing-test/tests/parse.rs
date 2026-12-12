use rust_failing_test::{fib, gcd, parse_duration_ms};

#[test]
fn parses_seconds() {
    assert_eq!(parse_duration_ms("90s"), Some(90_000));
}

#[test]
fn parses_minutes() {
    assert_eq!(parse_duration_ms("2m"), Some(120_000));
}

#[test]
fn parses_combined() {
    assert_eq!(parse_duration_ms("1h30m"), Some(5_400_000));
}

#[test]
fn rejects_unknown_unit() {
    assert_eq!(parse_duration_ms("5x"), None);
}

#[test]
fn rejects_trailing_digits() {
    assert_eq!(parse_duration_ms("90"), None);
}

#[test]
fn fib_starts_at_zero() {
    assert_eq!(fib(0), 0);
    assert_eq!(fib(1), 1);
    assert_eq!(fib(10), 55);
}

#[test]
fn gcd_handles_zero() {
    assert_eq!(gcd(0, 5), 5);
    assert_eq!(gcd(12, 18), 6);
}
