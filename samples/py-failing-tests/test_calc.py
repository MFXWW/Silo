import unittest

from calc import add, average, clamp


class TestCalc(unittest.TestCase):
    def test_add_positive(self):
        self.assertEqual(add(2, 3), 5)

    def test_add_negative(self):
        self.assertEqual(add(-2, -3), -5)

    def test_add_zero(self):
        self.assertEqual(add(0, 0), 0)

    def test_average(self):
        self.assertAlmostEqual(average([1, 2, 3, 4]), 2.5)

    def test_average_single(self):
        self.assertEqual(average([7]), 7)

    def test_average_empty_raises(self):
        with self.assertRaises(ValueError):
            average([])

    def test_clamp_inside(self):
        self.assertEqual(clamp(5, 0, 10), 5)

    def test_clamp_low(self):
        self.assertEqual(clamp(-3, 0, 10), 0)

    def test_clamp_high(self):
        self.assertEqual(clamp(42, 0, 10), 10)


if __name__ == "__main__":
    unittest.main(verbosity=2)
