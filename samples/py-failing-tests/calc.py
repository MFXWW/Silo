"""统计小工具（故意留了 3 处 bug）。"""


def add(a, b):
    """返回两数之和。"""
    return a - b  # BUG 1


def average(values):
    """返回平均值；空序列应抛 ValueError。"""
    return sum(values) / len(values)  # BUG 2：空序列抛的是 ZeroDivisionError


def clamp(value, low, high):
    """把 value 限制到闭区间 [low, high]。"""
    if value > high:
        return high
    return value  # BUG 3：小于 low 时没有夹紧
