//! The standard library's native part (L4e): `math::*` and `rand::*`, declared by
//! [`BUILTIN_INTERFACE`] (so the checker, hover and completion know them like any host module) and
//! compiled to ops, not host calls, exactly like the logging builtins: a script that runs without a
//! host (`gobo run`, `gobo test`, the debugger) has them too, and each costs one dispatch.
//!
//! ```text
//!   MathF  dst, src, fn       sin, cos, tan, asin, acos, atan, exp, ln, floor, ceil, round, trunc, fract
//!   PowF   dst, x, y          math::pow
//!   Atan2F dst, y, x          math::atan2
//!   RandF  dst                a float in [0, 1)
//!   RandI  dst, lo, hi        an int in lo..=hi
//!   RandSeed src              reseed this VM's generator
//! ```
//!
//! `math::abs|sqrt|min|max` are the existing float ops, `math::clamp|lerp` and `rand::range` are
//! short sequences of float ops, so nothing here is a call.
//!
//! **The generator** is xoshiro256++ seeded through splitmix64: small, fast, good statistics, and
//! the same sequence on every platform. It lives in the VM ([`Rng`] in `Vm::rng`), so two VMs do not
//! share a stream, a fresh VM always starts from [`DEFAULT_SEED`], and `rand::seed(n)` (or
//! [`crate::vm::Vm::seed_rng`] from the host) makes a run repeatable. (L5's determinism builds on
//! this: record the seed with the run.)

/// What a fresh VM's generator starts from.
pub const DEFAULT_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// xoshiro256++ (public domain, Blackman and Vigna), seeded with splitmix64.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rng {
    s: [u64; 4],
}

impl Rng {
    pub fn new(seed: u64) -> Rng {
        let mut z = seed;
        let mut next = || {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        };
        Rng {
            s: [next(), next(), next(), next()],
        }
    }
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let s = &mut self.s;
        let r = s[0].wrapping_add(s[3]).rotate_left(23).wrapping_add(s[0]);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        r
    }
    /// A float in `[0, 1)` with 53 random bits.
    #[inline]
    pub fn float(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }
    /// An int in `lo..=hi` (the bounds may come in either order).
    #[inline]
    pub fn int(&mut self, lo: i64, hi: i64) -> i64 {
        let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        let span = (hi as i128 - lo as i128 + 1) as u128;
        if span > u64::MAX as u128 {
            return self.next_u64() as i64;
        }
        let k = ((self.next_u64() as u128 * span) >> 64) as i64;
        lo.wrapping_add(k)
    }
}

/// The builtins of the standard library, as a `.goboi` text every compile sees.
pub const BUILTIN_INTERFACE: &str = r#"
module math
/// The sine of `x` (radians).
fn sin(x: float) -> float
/// The cosine of `x` (radians).
fn cos(x: float) -> float
/// The tangent of `x` (radians).
fn tan(x: float) -> float
/// The arcsine of `x`, in radians (NaN outside -1..1).
fn asin(x: float) -> float
/// The arccosine of `x`, in radians (NaN outside -1..1).
fn acos(x: float) -> float
/// The arctangent of `x`, in radians.
fn atan(x: float) -> float
/// The angle of the point `(x, y)` from the x axis, in radians: `math::atan2(y, x)`.
fn atan2(y: float, x: float) -> float
/// `e` to the power `x`.
fn exp(x: float) -> float
/// The natural logarithm of `x`.
fn ln(x: float) -> float
/// `x` to the power `y`: `math::pow(2.0, 10.0)` is 1024.0.
fn pow(x: float, y: float) -> float
/// The square root of `x` (NaN when negative).
fn sqrt(x: float) -> float
/// The largest whole number not above `x`, as a float: `math::floor(-1.5)` is -2.0. Use `as int` to get an int.
fn floor(x: float) -> float
/// The smallest whole number not below `x`, as a float.
fn ceil(x: float) -> float
/// `x` rounded to the nearest whole number (halves away from zero), as a float.
fn round(x: float) -> float
/// `x` without its fractional part (towards zero), as a float.
fn trunc(x: float) -> float
/// The fractional part of `x`: `x - math::trunc(x)`.
fn fract(x: float) -> float
/// The absolute value of `x`.
fn abs(x: float) -> float
/// The smaller of two floats.
fn min(a: float, b: float) -> float
/// The larger of two floats.
fn max(a: float, b: float) -> float
/// `x` limited to `lo..=hi`: `math::clamp(1.4, 0.0, 1.0)` is 1.0.
fn clamp(x: float, lo: float, hi: float) -> float
/// The point `t` of the way from `a` to `b` (`t` is not limited to 0..1).
fn lerp(a: float, b: float, t: float) -> float
/// Move `current` towards `target` by at most `step`, without passing it.
fn approach(current: float, target: float, step: float) -> float
/// Degrees to radians.
fn radians(deg: float) -> float
/// Radians to degrees.
fn degrees(rad: float) -> float
/// -1.0, 0.0 or 1.0 by the sign of `x`.
fn sign(x: float) -> float
/// The smaller of two ints (there is no overloading: the int forms start with `i`).
fn imin(a: int, b: int) -> int
/// The larger of two ints.
fn imax(a: int, b: int) -> int
/// The absolute value of an int.
fn iabs(a: int) -> int
/// An int limited to `lo..=hi`.
fn iclamp(x: int, lo: int, hi: int) -> int
module rand
/// A float in `0.0 <= x < 1.0`, from the VM's own generator (xoshiro256++): the same seed gives the same sequence.
fn float() -> float
/// A float in `lo <= x < hi`: `rand::range(0.5, 1.6)`.
fn range(lo: float, hi: float) -> float
/// An int in `lo..=hi` (both ends can come up): `rand::int(1, 6)` rolls a die.
fn int(lo: int, hi: int) -> int
/// Restart the generator from `n`: a run that seeds first is repeatable. The host can seed too; a VM that is not seeded always starts from the same default.
fn seed(n: int)
"#;

/// What a `math::*` or `rand::*` call compiles to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Std {
    /// `MathF` with this function (see [`UNARY`]).
    Unary(u8),
    Pow,
    Atan2,
    Sqrt,
    Abs,
    Min,
    Max,
    Clamp,
    Lerp,
    RandFloat,
    RandRange,
    RandInt,
    RandSeed,
    /// Written in Gobo in the prelude as `math__name` (the checker rewrites the call).
    Prelude,
}

/// The unary functions `MathF` computes, indexed by its `c` operand.
pub const UNARY: [&str; 13] = [
    "sin", "cos", "tan", "asin", "acos", "atan", "exp", "ln", "floor", "ceil", "round", "trunc",
    "fract",
];

/// The `MathF` function number of a unary builtin.
#[inline]
pub fn unary_fn(id: u8, x: f64) -> f64 {
    match id {
        0 => x.sin(),
        1 => x.cos(),
        2 => x.tan(),
        3 => x.asin(),
        4 => x.acos(),
        5 => x.atan(),
        6 => x.exp(),
        7 => x.ln(),
        8 => x.floor(),
        9 => x.ceil(),
        10 => x.round(),
        11 => x.trunc(),
        _ => x.fract(),
    }
}

/// The builtin a host-function name (`math::sin`) stands for.
pub fn builtin(host_name: &str) -> Option<Std> {
    let (m, f) = host_name.split_once("::")?;
    Some(match (m, f) {
        ("math", "pow") => Std::Pow,
        ("math", "atan2") => Std::Atan2,
        ("math", "sqrt") => Std::Sqrt,
        ("math", "abs") => Std::Abs,
        ("math", "min") => Std::Min,
        ("math", "max") => Std::Max,
        ("math", "clamp") => Std::Clamp,
        ("math", "lerp") => Std::Lerp,
        (
            "math",
            "approach" | "radians" | "degrees" | "sign" | "imin" | "imax" | "iabs" | "iclamp",
        ) => Std::Prelude,
        ("math", u) => Std::Unary(UNARY.iter().position(|n| *n == u)? as u8),
        ("rand", "float") => Std::RandFloat,
        ("rand", "range") => Std::RandRange,
        ("rand", "int") => Std::RandInt,
        ("rand", "seed") => Std::RandSeed,
        _ => return None,
    })
}

/// Where a function that used to be a bare global lives now.
pub fn moved(name: &str) -> Option<&'static str> {
    Some(match name {
        "sqrt" => "math::sqrt",
        "abs" => "math::abs",
        "min" => "math::min",
        "max" => "math::max",
        "clamp" => "math::clamp",
        "lerp" => "math::lerp",
        "approach" => "math::approach",
        "radians" => "math::radians",
        "degrees" => "math::degrees",
        "sign" => "math::sign",
        "imin" => "math::imin",
        "imax" => "math::imax",
        "iabs" => "math::iabs",
        "clamp_int" => "math::iclamp",
        _ => return None,
    })
}

/// The constants `math::PI`, `math::TAU` and `math::E`.
pub fn constant(path: &str) -> Option<f64> {
    Some(match path {
        "math::PI" => std::f64::consts::PI,
        "math::TAU" => std::f64::consts::TAU,
        "math::E" => std::f64::consts::E,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_stream() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        assert_ne!(Rng::new(7).next_u64(), Rng::new(8).next_u64());
    }

    #[test]
    fn ranges_hold_and_cover() {
        let mut r = Rng::new(1);
        let mut seen = [false; 6];
        for _ in 0..2000 {
            let k = r.int(1, 6);
            assert!((1..=6).contains(&k));
            seen[k as usize - 1] = true;
            let f = r.float();
            assert!((0.0..1.0).contains(&f));
        }
        assert!(seen.iter().all(|s| *s));
        assert_eq!(r.int(5, 5), 5);
        assert!((-3..=3).contains(&r.int(3, -3)));
        let _ = r.int(i64::MIN, i64::MAX);
    }
}
