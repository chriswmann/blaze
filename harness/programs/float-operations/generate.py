"""Writes src/main.rs and expected.txt: float operations in Rust, and the same rows from Python's
IEEE 754 doubles (an f32's result is the double's, rounded once: exact for + - * / and sqrt).
Run as `uv run --frozen python harness/programs/float-operations/generate.py`."""
import math
import struct
from fractions import Fraction
from pathlib import Path

INF, NAN = math.inf, math.nan
P = (1 << 61) - 1


def f32(x):
    try:
        return struct.unpack("f", struct.pack("f", x))[0]
    except OverflowError:
        return math.copysign(INF, x)


def bits(x, w):
    if x != x:
        return 1  # a NaN's bits are not specified
    return struct.unpack("<Q" if w == 64 else "<I", struct.pack("<d" if w == 64 else "<f", x))[0]


def div(a, b):
    if a != a or b != b or (a == 0 and b == 0) or (abs(a) == INF and abs(b) == INF):
        return NAN
    if b == 0:
        return math.copysign(INF, a) * math.copysign(1.0, b)
    return a / b


def rem(a, b):
    if a != a or b != b or abs(a) == INF or b == 0:
        return NAN
    return math.fmod(a, b)


def pick(less):
    def f(a, b):
        if a != a:
            return b
        if b != b:
            return a
        if a == b:
            return a if a != 0 else 0.0
        return a if (a < b) == less else b
    return f


def mul_add(a, b, c, narrow):
    if any(x != x for x in (a, b, c)):
        return NAN
    if INF in (abs(a), abs(b), abs(c)):
        return a * b + c if not (abs(c) == INF and INF not in (abs(a), abs(b))) else c
    exact = Fraction(a) * Fraction(b) + Fraction(c)
    if exact == 0:
        return a * b + c if (a * b == 0) else 0.0
    if narrow:
        return round32(exact)
    try:
        return exact.numerator / exact.denominator
    except OverflowError:
        return INF if exact > 0 else -INF


def round32(q):
    s, q = (-1.0, -q) if q < 0 else (1.0, q)
    e = q.numerator.bit_length() - q.denominator.bit_length()
    if Fraction(2) ** e > q:
        e -= 1
    unit = Fraction(2) ** (max(e, -126) - 23)
    n = round(q / unit)  # half to even
    v = n * unit
    return s * INF if v >= Fraction(2) ** 128 else s * float(v)


def rounding(f):
    def g(x):
        if x != x or abs(x) == INF or x == 0 or abs(x) >= 2**52:
            return x
        return math.copysign(float(f(x)), x)
    return g


def away(x):
    a = Fraction(abs(x))
    n = math.floor(a + Fraction(1, 2))
    return n if x > 0 else -n


VALUES = [0.0, -0.0, 0.5, -0.5, 0.49999999999999994, 1.0, -1.0, 1.5, -1.5, 2.5, -2.5, 3.0, 0.1, -0.1, 1e-3, 7.25, 1e10, -1e10,
          8388607.5, 8388608.0, -8388609.0, 4503599627370495.5, 4503599627370496.0, 9007199254740993.0, 1.17549435e-38, 1e-45, -1e-45,
          2.2250738585072014e-308, 5e-324, 3.4028234663852886e38, -3.4028234663852886e38, 1e300, -1e300, 1.7976931348623157e308,
          123456.789, -98765.4321, INF, -INF, NAN]
rust, want, calls = [], [], []
rust.append("""//! Float operations over edge values, each row a hash of its results' bits (a NaN's counted as one).
//! This file and `expected.txt` are written by `generate.py`.
use std::cmp::Ordering;
use std::hint::black_box as bb;
const P: u128 = (1 << 61) - 1;
fn h(h: &mut u128, x: u128) { *h = (*h * 1000003 + x % P) % P; }
trait O { fn o(self) -> u128; }
impl O for bool { fn o(self) -> u128 { self as u128 } }
impl O for f32 { fn o(self) -> u128 { if self.is_nan() { 1 } else { self.to_bits() as u128 } } }
impl O for f64 { fn o(self) -> u128 { if self.is_nan() { 1 } else { self.to_bits() as u128 } } }
impl O for Option<Ordering> { fn o(self) -> u128 { match self { None => 9, Some(x) => (x as i8 + 5) as u128 } } }""")
for w, name in ((32, "f32"), (64, "f64")):
    narrow = w == 32
    to = f32 if narrow else (lambda x: x)
    values, seen = [], set()
    for v in map(to, VALUES):
        if bits(v, w) not in seen:
            seen.add(bits(v, w))
            values.append(v)
    text = [f"{name}::from_bits({struct.unpack('<Q' if w == 64 else '<I', struct.pack('<d' if w == 64 else '<f', v))[0]:#x})" for v in values]
    rust.append(f"static {name.upper()}V: &[{name}] = &[{', '.join(text)}];")

    def row(label, expr, arity, f, plain=False):
        s = 7
        args = [()]
        for _ in range(arity):
            args = [a + (v,) for a in args for v in values]
        for a in args:
            r = f(*a)
            s = (s * 1000003 + (int(r) if plain else bits(to(r), w)) % P) % P
        want.append(f"{name} {label} {s}")
        names = "abc"[:arity]
        loops = "".join(f"for &{n} in {name.upper()}V {{ " for n in names)
        binds = " ".join(f"let {n} = bb({n});" for n in names)
        calls.append(f'{{ let mut s = 7; {loops}{binds} h(&mut s, ({expr}).o()); {"} " * arity}println!("{name} {label} {{s}}"); }}')

    row("add", "a + b", 2, lambda a, b: a + b)
    row("sub", "a - b", 2, lambda a, b: a - b)
    row("mul", "a * b", 2, lambda a, b: a * b)
    row("div", "a / b", 2, div)
    row("rem", "a % b", 2, rem)
    row("mul_add", "a.mul_add(b, c)", 3, lambda a, b, c: mul_add(a, b, c, narrow))
    row("copysign", "a.copysign(b)", 2, lambda a, b: NAN if a != a else math.copysign(a, b) if b == b else abs(a))
    low, high = pick(True), pick(False)
    # Which zero `min` and `max` give for zeros of two signs is not specified: 0 is added.
    row("min", "a.min(b) + 0.0", 2, lambda a, b: low(a, b) + 0.0)
    row("max", "a.max(b) + 0.0", 2, lambda a, b: high(a, b) + 0.0)
    for label, f in (("<", lambda a, b: a < b), ("<=", lambda a, b: a <= b), (">", lambda a, b: a > b), (">=", lambda a, b: a >= b),
                     ("==", lambda a, b: a == b), ("!=", lambda a, b: a != b)):
        row(label, f"a {label} b", 2, f, plain=True)
        row("not " + label, f"!(a {label} b)", 2, lambda a, b, f=f: not f(a, b), plain=True)
        row("select " + label, f"if a {label} b {{ a }} else {{ b }}", 2, lambda a, b, f=f: a if f(a, b) else b)
    row("partial_cmp", "a.partial_cmp(&b)", 2, lambda a, b: 9 if a != a or b != b else 5 + (a > b) - (a < b), plain=True)
    row("neg", "-a", 1, lambda a: -a)
    row("abs", "a.abs()", 1, abs)
    row("sqrt", "a.sqrt()", 1, lambda a: NAN if a < 0 else math.sqrt(a) if a != INF else INF)
    row("floor", "a.floor()", 1, rounding(math.floor))
    row("ceil", "a.ceil()", 1, rounding(math.ceil))
    row("trunc", "a.trunc()", 1, rounding(math.trunc))
    row("round", "a.round()", 1, rounding(away))
    row("round_ties_even", "a.round_ties_even()", 1, rounding(round))
    row("fract", "a.fract()", 1, lambda a: NAN if abs(a) == INF else a - rounding(math.trunc)(a))
    row("recip", "a.recip()", 1, lambda a: div(1.0, a))
    row("is_sign_negative", "!a.is_nan() && a.is_sign_negative()", 1, lambda a: a == a and math.copysign(1, a) < 0, plain=True)
    row("is_normal", "a.is_normal()", 1, lambda a: a == a and abs(a) != INF and abs(a) >= (2.0**-126 if narrow else 2.0**-1022), plain=True)
    if narrow:
        row("through f64", "(a as f64) as f32", 1, lambda a: a)
    else:
        row("through f32", "(a as f32) as f64", 1, lambda a: f32(a))
parts = [calls[i : i + 40] for i in range(0, len(calls), 40)]
rust += [f"fn part{i}() {{\n" + "\n".join(p) + "\n}" for i, p in enumerate(parts)]
rust.append("fn main() { " + " ".join(f"part{i}();" for i in range(len(parts))) + " }")
here = Path(__file__).parent
(here / "src" / "main.rs").write_text("\n".join(rust) + "\n")
(here / "expected.txt").write_text("\n".join(want) + "\n")
