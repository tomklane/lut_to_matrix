//! OpenDRT on [`LANES`] colours at once (DECISIONS.md D66): the same steps as
//! [`crate::transform`] in the same order and rounded to `f32` at the same places, with
//! branches turned into selections and settings' powers worked out once. The scalar port
//! stays the reference (it is what `tests/parity.rs` checks against the DCTL); the tests
//! here hold this one to it.
//!
//! The powers, logarithms and angles are computed in `f64` (error below 1e-10) and then
//! rounded, so they agree with a good C library's `powf` to its last bit almost always, and
//! are the same on every machine. Everything is a small inlined function: a closure or helper
//! left out of line would be compiled without AVX2. Plain arrays and loops: the compiler turns them into
//! vector instructions (AVX2 where the CPU has it, else SSE2; NEON on Apple Silicon).
//!
//! Input as DaVinci Intermediate or linear and every display but HLG are covered, which is
//! all the matching uses; anything else goes through the scalar port.

#![allow(clippy::needless_range_loop, clippy::manual_clamp, clippy::excessive_precision)]

use std::f32::consts::PI;
use std::ops::{Add, Div, Mul, Sub};

use crate::film::{FilmLayers, ASINH_SERIES, DWG_TO_P3D65, FILM_HOLD, P3D65_TO_DWG, SINH_SERIES};
use crate::params::{DisplayGamut, Eotf, InputOetf, ToneTint, TONE_TINT_LO, TONE_TINT_POINTS};
use crate::poly::{HuePoly, POLY_P, POLY_RADIUS};
use crate::shape::{HueShape, HUE_SHAPE_BLEND_P, HUE_SHAPE_C0, HUE_SHAPE_MID};
use crate::spline::{HueSpline, HUE_SPLINE_CENTRES, HUE_SPLINE_E2, HUE_SPLINE_PER_STOP, HUE_SPLINE_STOPS};
use crate::tables::*;
use crate::transform::*;
use crate::{OpenDrt, M3};

/// Colours per step.
pub const LANES: usize = 8;

#[derive(Clone, Copy)]
#[repr(align(32))]
struct V([f32; LANES]);

type V3 = [V; 3];

#[inline(always)]
fn splat(v: f32) -> V {
    V([v; LANES])
}

#[inline(always)]
fn map2(a: V, b: V, f: impl Fn(f32, f32) -> f32) -> V {
    let mut o = [0f32; LANES];
    for i in 0..LANES {
        o[i] = f(a.0[i], b.0[i]);
    }
    V(o)
}

macro_rules! op {
    ($t:ident, $f:ident, $o:tt) => {
        impl $t for V {
            type Output = V;
            #[inline(always)]
            fn $f(self, b: V) -> V {
                map2(self, b, |x, y| x $o y)
            }
        }
        impl $t<f32> for V {
            type Output = V;
            #[inline(always)]
            fn $f(self, b: f32) -> V {
                map2(self, splat(b), |x, y| x $o y)
            }
        }
        impl $t<V> for f32 {
            type Output = V;
            #[inline(always)]
            fn $f(self, b: V) -> V {
                map2(splat(self), b, |x, y| x $o y)
            }
        }
    };
}
op!(Add, add, +);
op!(Sub, sub, -);
op!(Mul, mul, *);
op!(Div, div, /);

impl V {
    #[inline(always)]
    fn map(self, f: impl Fn(f32) -> f32) -> V {
        let mut o = [0f32; LANES];
        for i in 0..LANES {
            o[i] = f(self.0[i]);
        }
        V(o)
    }
    /// `f` in f64, rounded.
    #[inline(always)]
    fn wide(self, f: impl Fn(f64) -> f64) -> V {
        let mut o = [0f32; LANES];
        for i in 0..LANES {
            o[i] = f(self.0[i] as f64) as f32;
        }
        V(o)
    }
    #[inline(always)]
    fn max(self, b: f32) -> V {
        self.map(|v| v.max(b))
    }
    #[inline(always)]
    fn min(self, b: f32) -> V {
        self.map(|v| v.min(b))
    }
    #[inline(always)]
    fn sqrt(self) -> V {
        self.map(f32::sqrt)
    }
    #[inline(always)]
    fn exp2(self) -> V {
        self.wide(exp2_k)
    }
    #[inline(always)]
    fn exp(self) -> V {
        self.wide(|x| exp2_k(x * std::f64::consts::LOG2_E))
    }
    /// log2 of a positive number.
    #[inline(always)]
    fn log2(self) -> V {
        self.wide(log2_k)
    }
    /// ln of a number ≥ 0.
    #[inline(always)]
    fn ln(self) -> V {
        self.wide(|x| if x > 0.0 { log2_k(x) * std::f64::consts::LN_2 } else { f64::NEG_INFINITY })
    }
    #[inline(always)]
    fn powf(self, p: V) -> V {
        let mut o = [0f32; LANES];
        for i in 0..LANES {
            o[i] = pow_k(self.0[i] as f64, p.0[i] as f64) as f32;
        }
        V(o)
    }
    #[inline(always)]
    fn pow(self, p: f32) -> V {
        self.powf(splat(p))
    }
    /// `spowf` of the DCTL.
    #[inline(always)]
    fn spow(self, p: f32) -> V {
        le(self, splat(0.0), self, self.pow(p))
    }
}

/// A level that is raised to several powers, with its logarithm worked out once.
struct Level {
    x: V,
    log2: [f64; LANES],
}

impl Level {
    #[inline(always)]
    fn new(x: V) -> Level {
        let mut log2 = [0f64; LANES];
        for i in 0..LANES {
            log2[i] = log2_k(x.0[i] as f64);
        }
        Level { x, log2 }
    }
    #[inline(always)]
    fn powf(&self, p: V) -> V {
        let mut o = [0f32; LANES];
        for i in 0..LANES {
            o[i] = pow_log(self.x.0[i] as f64, self.log2[i], p.0[i] as f64) as f32;
        }
        V(o)
    }
}

/// Per lane: `if a < b { t } else { f }`.
#[inline(always)]
fn lt(a: V, b: V, t: V, f: V) -> V {
    let mut o = [0f32; LANES];
    for i in 0..LANES {
        o[i] = if a.0[i] < b.0[i] { t.0[i] } else { f.0[i] };
    }
    V(o)
}

/// Per lane: `if a <= b { t } else { f }`.
#[inline(always)]
fn le(a: V, b: V, t: V, f: V) -> V {
    let mut o = [0f32; LANES];
    for i in 0..LANES {
        o[i] = if a.0[i] <= b.0[i] { t.0[i] } else { f.0[i] };
    }
    V(o)
}

/// log2 of a positive finite f64: exponent + atanh series on the mantissa in [√½, √2).
#[inline(always)]
fn log2_k(x: f64) -> f64 {
    let bits = x.to_bits();
    let m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FF0_0000_0000_0000);
    // The exponent field as a number (52 bits down, read as the mantissa of 2^52).
    let e = f64::from_bits((bits >> 52) | 0x4330_0000_0000_0000) - (4_503_599_627_370_496.0 + 1023.0);
    let big = m > std::f64::consts::SQRT_2;
    let m = if big { m * 0.5 } else { m };
    let e = if big { e + 1.0 } else { e };
    let s = (m - 1.0) / (m + 1.0);
    let z = s * s;
    let p = 1.0 / 13.0;
    let p = p * z + 1.0 / 11.0;
    let p = p * z + 1.0 / 9.0;
    let p = p * z + 1.0 / 7.0;
    let p = p * z + 1.0 / 5.0;
    let p = p * z + 1.0 / 3.0;
    let p = p * z + 1.0;
    e + 2.0 * std::f64::consts::LOG2_E * s * p
}

/// 2^x, for results within f32's range (held to 2^±160 before rounding).
#[inline(always)]
fn exp2_k(x: f64) -> f64 {
    let x = if x > 160.0 { 160.0 } else { x };
    let x = if x < -160.0 { -160.0 } else { x };
    const MAGIC: f64 = 6_755_399_441_055_744.0; // 1.5·2^52: the sum's low bits are round(x)
    let t = x + MAGIC;
    let y = (x - (t - MAGIC)) * std::f64::consts::LN_2;
    let p = 1.0 / 362_880.0;
    let p = p * y + 1.0 / 40_320.0;
    let p = p * y + 1.0 / 5_040.0;
    let p = p * y + 1.0 / 720.0;
    let p = p * y + 1.0 / 120.0;
    let p = p * y + 1.0 / 24.0;
    let p = p * y + 1.0 / 6.0;
    let p = p * y + 0.5;
    let p = p * y + 1.0;
    let p = p * y + 1.0;
    p * f64::from_bits(t.to_bits().wrapping_add(1023) << 52)
}

/// C's `pow` for the exponents used here (a negative base gives NaN).
#[inline(always)]
fn pow_k(x: f64, p: f64) -> f64 {
    pow_log(x, log2_k(x), p)
}

/// [`pow_k`] with `log2_k(x)` at hand.
#[inline(always)]
fn pow_log(x: f64, l: f64, p: f64) -> f64 {
    let r = exp2_k(p * l);
    let zero = if p > 0.0 { 0.0 } else { f64::INFINITY };
    let r = if x == 0.0 { zero } else { r };
    let r = if x >= 0.0 { r } else { f64::NAN };
    if p == 0.0 { 1.0 } else { r }
}

/// atan2 to better than 1e-10.
#[inline(always)]
fn atan2_k(y: f64, x: f64) -> f64 {
    const T8: f64 = 0.414_213_562_373_095_05; // tan(π/8)
    let (ax, ay) = (x.abs(), y.abs());
    let swap = ay > ax;
    let (n, d) = if swap { (ax, ay) } else { (ay, ax) };
    let r = if d > 0.0 { n / d } else { 0.0 };
    let far = r > T8;
    let t = if far { (r - 1.0) / (r + 1.0) } else { r };
    let z = t * t;
    let p = -1.0 / 23.0;
    let p = p * z + 1.0 / 21.0;
    let p = p * z - 1.0 / 19.0;
    let p = p * z + 1.0 / 17.0;
    let p = p * z - 1.0 / 15.0;
    let p = p * z + 1.0 / 13.0;
    let p = p * z - 1.0 / 11.0;
    let p = p * z + 1.0 / 9.0;
    let p = p * z - 1.0 / 7.0;
    let p = p * z + 1.0 / 5.0;
    let p = p * z - 1.0 / 3.0;
    let p = p * z + 1.0;
    let a = t * p;
    let a = if far { a + std::f64::consts::FRAC_PI_4 } else { a };
    let a = if swap { std::f64::consts::FRAC_PI_2 - a } else { a };
    let a = if x.is_sign_negative() { std::f64::consts::PI - a } else { a };
    a.copysign(y)
}

/// Cosine and sine for |x| up to a few turns.
#[inline(always)]
fn cos_sin_k(x: f64) -> (f64, f64) {
    const MAGIC: f64 = 6_755_399_441_055_744.0;
    let t = x * std::f64::consts::FRAC_2_PI + MAGIC;
    let r = x - (t - MAGIC) * std::f64::consts::FRAC_PI_2;
    let z = r * r;
    let s = -1.0 / 1_307_674_368_000.0;
    let s = s * z + 1.0 / 6_227_020_800.0;
    let s = s * z - 1.0 / 39_916_800.0;
    let s = s * z + 1.0 / 362_880.0;
    let s = s * z - 1.0 / 5_040.0;
    let s = s * z + 1.0 / 120.0;
    let s = s * z - 1.0 / 6.0;
    let s = (s * z + 1.0) * r;
    let c = 1.0 / 20_922_789_888_000.0;
    let c = c * z - 1.0 / 87_178_291_200.0;
    let c = c * z + 1.0 / 479_001_600.0;
    let c = c * z - 1.0 / 3_628_800.0;
    let c = c * z + 1.0 / 40_320.0;
    let c = c * z - 1.0 / 720.0;
    let c = c * z + 1.0 / 24.0;
    let c = c * z - 0.5;
    let c = c * z + 1.0;
    let q = t.to_bits();
    let odd = q & 1 != 0;
    let (a, b) = if odd { (s, c) } else { (c, s) };
    let a = if q.wrapping_add(1) & 2 != 0 { -a } else { a };
    let b = if q & 2 != 0 { -b } else { b };
    (a, b)
}

#[inline(always)]
fn dot(m: &M3, v: V3) -> V3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

#[inline(always)]
fn each(v: V3, f: impl Fn(V) -> V) -> V3 {
    [f(v[0]), f(v[1]), f(v[2])]
}

#[inline(always)]
fn hypot2(x: V, y: V) -> V {
    (x * x + y * y).max(0.0).sqrt()
}

/// `compress_toe_quadratic`, forward.
#[inline(always)]
fn toe_quadratic(x: V, toe: f32) -> V {
    if toe == 0.0 {
        return x;
    }
    le(x, splat(0.0), x, x * x) / (x + toe)
}

#[inline(always)]
fn hyperbolic(x: V, s: f32, p: f32) -> V {
    (x / (x + s)).spow(p)
}

#[inline(always)]
fn softplus(x: V, s: f32) -> V {
    if s < 1e-4 {
        return x;
    }
    lt(splat(10.0 * s), x, x, s * (1.0 + (x / s).exp()).max(0.0).ln())
}

#[inline(always)]
fn gauss(x: V, w: f32) -> V {
    (x.map(|v| -v) * x / w).exp()
}

/// DaVinci Intermediate → linear.
#[inline(always)]
fn di_decode(x: V) -> V {
    le(x, splat(0.02740668), x / 10.44426855, (x / 0.07329248 - 7.0).exp2() - 0.0075)
}

/// One channel of `eotf_pq_inverse`.
#[inline(always)]
fn pq(v: V) -> V {
    let (m1, m2) = (2610.0f32 / 16384.0, 2523.0f32 / 32.0);
    let (c1, c2, c3) = (107.0f32 / 128.0, 2413.0f32 / 128.0, 2392.0f32 / 128.0);
    let v = v.spow(m1);
    ((c1 + c2 * v) / (1.0 + c3 * v)).spow(m2)
}

/// The last step of `hs_rgb` and `hs_cmy`: a hue shift from three amounts.
#[inline(always)]
fn turn(rgb: V3, h: V3) -> V3 {
    [rgb[0] + (h[2] - h[1]), rgb[1] + (h[0] - h[2]), rgb[2] + (h[1] - h[0])]
}

/// One of those amounts: window · chroma · level^(1/range) · strength.
#[inline(always)]
fn hue_step(window: V, ach_d: V, level: &Level, rng: f32, k: f32) -> V {
    window * ach_d * level.powf(splat(1.0 / rng)) * k
}

/// `hue_offset`: a hue less `o`, wrapped to ±π. The sum stays below 4π, where taking 2π off
/// once is the DCTL's `fmod` exactly.
#[inline(always)]
fn hue_offset(h: V, o: f32) -> V {
    let x = h - o + PI;
    lt(x, splat(2.0 * PI), x, x - 2.0 * PI) - PI
}

/// `asinh` of the film layers.
#[inline(always)]
fn asinh(x: V) -> V {
    let u = x.map(|v| v.max(-v));
    let s = x * x;
    let near = x * (1.0 + s * (-0.166_666_67 + s * (0.075 + s * (-0.044_642_86 + s * 0.030_381_944))));
    let r = (u + (u * u + 1.0).sqrt()).ln();
    lt(u, splat(ASINH_SERIES), near, lt(x, splat(0.0), r.map(|v| -v), r))
}

/// `sinh` of the film layers.
#[inline(always)]
fn sinh(y: V) -> V {
    let u = y.map(|v| v.max(-v));
    let s = y * y;
    let near = y * (1.0 + s * (0.166_666_67 + s * (0.008_333_334 + s * 0.000_198_412_7)));
    let e = y.exp();
    lt(u, splat(SINH_SERIES), near, 0.5 * (e - 1.0 / e))
}

#[inline(always)]
fn film(l: &FilmLayers, rgb: V3, amt: f32) -> V3 {
    let mut d = dot(&P3D65_TO_DWG, rgb);
    for (&a, m) in l.a.iter().zip(&l.m) {
        let (x, y, z) = (asinh(d[0] / a), asinh(d[1] / a), asinh(d[2] / a));
        d = [
            a * sinh((x + amt * (m[0] * (y - x) + m[1] * (z - x))).max(-FILM_HOLD).min(FILM_HOLD)),
            a * sinh((y + amt * (m[2] * (x - y) + m[3] * (z - y))).max(-FILM_HOLD).min(FILM_HOLD)),
            a * sinh((z + amt * (m[4] * (x - z) + m[5] * (y - z))).max(-FILM_HOLD).min(FILM_HOLD)),
        ];
    }
    dot(&DWG_TO_P3D65, d)
}

/// `HueShape::curves`.
#[inline(always)]
fn curves(h: &HueShape, r: V3, tsn: V, amt: f32) -> (V3, V) {
    let u = r[0] - r[2];
    let v = r[1] - (r[0] + r[2]) / 2.0;
    let c2 = u * u + v * v;
    let c = c2.sqrt();
    let (c1, s1) = (u / c, v / c);
    let (c2h, s2h) = (c1 * c1 - s1 * s1, 2.0 * s1 * c1);
    let (c3h, s3h) = (c2h * c1 - s2h * s1, s2h * c1 + c2h * s1);
    let q = (tsn.max(1e-10) / HUE_SHAPE_MID).pow(HUE_SHAPE_BLEND_P);
    let t = 1.0 - 1.0 / (1.0 + q);
    let basis = [splat(1.0), c1, s1, c2h, s2h, c3h, s3h];
    let mut fs = [splat(0.0); 3];
    let mut a0 = splat(0.0);
    for (i, b) in basis.iter().enumerate() {
        for (f, acc) in fs.iter_mut().enumerate() {
            let k = (h.c[0][i][f] * (1.0 - t) + h.c[1][i][f] * t) * amt;
            if i == 0 && f == 0 {
                a0 = k;
            }
            *acc = *acc + k * *b;
        }
    }
    let w = c2 / (c2 + HUE_SHAPE_C0 * HUE_SHAPE_C0);
    let gain = (a0 + w * (fs[0] - a0)).exp2();
    let d = w * fs[1];
    let (mut cd, mut sd) = ([0f32; LANES], [0f32; LANES]);
    for i in 0..LANES {
        let (a, b) = cos_sin_k(d.0[i] as f64);
        cd[i] = a as f32;
        sd[i] = b as f32;
    }
    let (cd, sd) = (V(cd), V(sd));
    let u2 = c * gain * (c1 * cd - s1 * sd);
    let v2 = c * gain * (s1 * cd + c1 * sd);
    let lum = (w * w * fs[2]).exp2();
    let m = (r[0] + r[1] + r[2]) / 3.0;
    let g = m + 2.0 * v2 / 3.0;
    let rb = 3.0 * m - g;
    // Neutrals pass through.
    let (one, tiny) = (splat(1.0), splat(1e-20));
    (
        [le(c2, tiny, r[0], (rb + u2) / 2.0), le(c2, tiny, r[1], g), le(c2, tiny, r[2], (rb - u2) / 2.0)],
        le(c2, tiny, one, lum),
    )
}

/// `HuePoly::shift`.
#[inline(always)]
fn poly(p: &HuePoly, r: V3, tsn: V, amt: f32) -> V3 {
    let x = (r[0] - r[2]) / POLY_RADIUS;
    let y = (r[1] - (r[0] + r[2]) / 2.0) / POLY_RADIUS;
    let q = 1.0 / (1.0 + x * x + y * y).sqrt();
    let (x, y) = (x * q, y * q);
    let z = 5.0 - 4.0 / (1.0 + (tsn.max(1e-10) / HUE_SHAPE_MID).pow(POLY_P));
    let mut k = [1usize; LANES];
    let mut t = [0f32; LANES];
    for i in 0..LANES {
        let z = z.0[i];
        let f = if z < 2.0 {
            1.0
        } else if z < 3.0 {
            2.0
        } else if z < 4.0 {
            3.0
        } else {
            4.0
        };
        k[i] = f as usize;
        t[i] = z - f;
    }
    let t = V(t);
    let s = 1.0 - t;
    let w = [
        s * s * s / 6.0,
        2.0 / 3.0 - t * t + t * t * t / 2.0,
        2.0 / 3.0 - s * s + s * s * s / 2.0,
        t * t * t / 6.0,
    ];
    let m = [x, y, x * x, x * y, y * y];
    let mut o = [splat(0.0); 3];
    for (j, o) in o.iter_mut().enumerate() {
        for (i, w) in w.iter().enumerate() {
            let mut c = [[0f32; LANES]; 5];
            for l in 0..LANES {
                let q = &p.c[k[l] - 1 + i];
                for n in 0..5 {
                    c[n][l] = q[n][j];
                }
            }
            let c = c.map(V);
            *o = *o + *w * (c[0] * m[0] + c[1] * m[1] + c[2] * m[2] + c[3] * m[3] + c[4] * m[4]);
        }
        *o = *o * amt;
    }
    o
}

/// `HueSpline::shift`.
#[inline(always)]
fn spline(h: &HueSpline, r: V3, tsn: V, amt: f32) -> V3 {
    let x = (r[0] - r[2]) / h.radius;
    let y = (r[1] - (r[0] + r[2]) / 2.0) / h.radius;
    let s = HUE_SPLINE_PER_STOP * (tsn.max(1e-10) / HUE_SHAPE_MID).log2().max(-HUE_SPLINE_STOPS).min(HUE_SPLINE_STOPS);
    let mut f = [splat(0.0); 3];
    for (c, w) in HUE_SPLINE_CENTRES.iter().zip(&h.w) {
        let (dx, dy, ds) = (x - c[0], y - c[1], s - c[2]);
        let z = ds * ds + HUE_SPLINE_E2;
        let p = (dx * dx + dy * dy + z).sqrt() - (c[0] * c[0] + c[1] * c[1] + z).sqrt();
        for (f, w) in f.iter_mut().zip(w) {
            *f = *f + *w as f32 * p;
        }
    }
    let out = |k: usize| (h.affine[0][k] * x + h.affine[1][k] * y + h.step[k] * f[k]) * amt;
    [out(0), out(1), out(2)]
}

/// `move_ratios`.
#[inline(always)]
fn shifted(r: V3, du: V, dv: V) -> V3 {
    let u = r[0] - r[2] + du;
    let v = r[1] - (r[0] + r[2]) / 2.0 + dv;
    let m = (r[0] + r[1] + r[2]) / 3.0;
    let g = m + 2.0 * v / 3.0;
    let rb = 3.0 * m - g;
    [(rb + u) / 2.0, g, (rb - u) / 2.0]
}

/// `tone_tint`.
#[inline(always)]
fn tone_tint(xyz: V3, tsn: V, t: &ToneTint, amt: f32) -> V3 {
    let last = (TONE_TINT_POINTS - 1) as f32;
    let x = (tsn.max(1e-10).log2() - TONE_TINT_LO).max(0.0).min(last);
    let i = x.map(|v| v.min(last - 1.0).floor());
    let f = x - i;
    let (f2, f3) = (f * f, f * f * f);
    let mut lms = dot(&MATRIX_BRADFORD, xyz);
    for c in 0..3 {
        let mut p = [[0f32; LANES]; 4];
        for (k, p) in p.iter_mut().enumerate() {
            for l in 0..LANES {
                p[l] = t.lg[(i.0[l] as usize + k).clamp(1, TONE_TINT_POINTS) - 1][c];
            }
        }
        let [p0, p1, p2, p3] = p.map(V);
        let v = 0.5
            * (2.0 * p1 + (p2 - p0) * f + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * f2 + (3.0 * p1 - p0 - 3.0 * p2 + p3) * f3);
        lms[c] = lms[c] * (v * amt).exp2();
    }
    dot(&MATRIX_BRADFORD_INV, lms)
}

/// What a [`OpenDrt`]'s settings make of the powers and constants of each step, worked out
/// once per run.
struct Run<'a> {
    d: &'a OpenDrt,
    lcon: (f32, f32, f32),
    hcon: Option<[f32; 6]>,
    hcon_p: f32,
    tint_peak: f32,
    cwp: Option<&'static M3>,
    cwp_norm: f32,
}

impl<'a> Run<'a> {
    fn new(d: &'a OpenDrt) -> Run<'a> {
        let p = &d.p;
        let m = 2.0f32.powf(-p.tn_lcon);
        let mut w = p.tn_lcon_w / 4.0;
        w *= w;
        let lcon = (m, w, compress_toe_cubic(d.ts_x0, m, w, true) / d.ts_x0);
        // `contrast_high`'s constants.
        let hcon_p = 2.0f32.powf(p.tn_hcon);
        let hcon = (hcon_p != 1.0).then(|| {
            let (pw, pv, pv_lx) = (hcon_p, p.tn_hcon_pv, p.tn_hcon_st);
            let x0 = 0.18 * 2.0f32.powf(pv);
            let o = x0 - x0 / pw;
            let s0 = x0.powf(1.0 - pw) / pw;
            let x1 = x0 * 2.0f32.powf(pv_lx);
            let k1 = pw * s0 * x1.powf(pw) / x1;
            let y1 = s0 * x1.powf(pw) + o;
            [x0, o, s0, x1, k1, y1]
        });
        let tint_peak = d.cfg.tone_tint.as_ref().map_or(1.0, |t| tone_tint_peak(t, d.cfg.tone_tint_amount, d.cfg.display_gamut));
        let g = d.cfg.display_gamut;
        Run { d, lcon, hcon, hcon_p, tint_peak, cwp: creative_white_matrix(g, d.cwp), cwp_norm: creative_white_norm(g, d.cwp) }
    }

    #[inline(always)]
    fn to_ratios(&self, input: V3) -> (V3, V, V) {
        let (p, cfg) = (&self.d.p, &self.d.cfg);
        let mut rgb = match cfg.in_oetf {
            InputOetf::DaVinciIntermediate => [di_decode(input[0]), di_decode(input[1]), di_decode(input[2])],
            _ => input,
        };
        rgb = dot(&self.d.in_to_xyz, rgb);
        rgb = dot(&MATRIX_XYZ_TO_P3D65, rgb);
        let mut m = splat(1.0);
        if let Some(s) = &self.d.swap {
            for i in 0..LANES {
                let (c, k) = s.apply([rgb[0].0[i], rgb[1].0[i], rgb[2].0[i]]);
                for (v, c) in rgb.iter_mut().zip(c) {
                    v.0[i] = c;
                }
                m.0[i] = k;
            }
        }
        if let Some(l) = cfg.hue_shape.as_ref().and_then(|h| h.layers.as_ref()) {
            rgb = film(&l.film, rgb, cfg.hue_shape_amount);
        }
        let w = [p.rs_rw, 1.0 - p.rs_rw - p.rs_bw, p.rs_bw];
        let l = rgb[0] * w[0] + rgb[1] * w[1] + rgb[2] * w[2];
        rgb = each(rgb, |v| l * p.rs_sa + v * (1.0 - p.rs_sa) + p.tn_off);
        let tsn = (rgb[0] * rgb[0] + rgb[1] * rgb[1] + rgb[2] * rgb[2]).max(0.0).sqrt() / 1.732_050_8;
        // `sdivf`: 0 at a norm of 0.
        (each(rgb, |v| map2(v, tsn, |a, b| if b == 0.0 { 0.0 } else { a / b })), tsn, m)
    }

    /// Hue Shaping up to its spline.
    #[inline(always)]
    fn before_spline(&self, r: V3, tsn: V) -> (V3, V) {
        let cfg = &self.d.cfg;
        let Some(hs) = cfg.hue_shape.as_ref() else { return (r, tsn) };
        let (mut r, mut l) = curves(hs, r, tsn, cfg.hue_shape_amount);
        if let Some(p) = &hs.layers {
            let d = poly(&p.poly, r, tsn * l, cfg.hue_shape_amount);
            r = shifted(r, d[0], d[1]);
            l = l * d[2].exp2();
        }
        (r, tsn * l)
    }

    #[inline(always)]
    fn apply(&self, input: V3) -> V3 {
        let cfg = &self.d.cfg;
        let (r, tsn0, m) = self.to_ratios(input);
        let (mut r, mut tsn) = self.before_spline(r, tsn0);
        if let Some(s) = cfg.hue_shape.as_ref().and_then(|h| h.spline.as_ref()) {
            let d = spline(s, r, tsn, cfg.hue_shape_amount);
            r = shifted(r, d[0], d[1]);
            tsn = tsn * d[2].exp2();
        }
        self.render(r, tsn, m)
    }

    #[inline(always)]
    fn render(&self, mut rgb: V3, mut tsn: V, m: V) -> V3 {
        let (d, p, cfg) = (self.d, &self.d.p, &self.d.cfg);
        let opp = |c: V3| (c[0] - c[2], c[1] - (c[0] + c[2]) / 2.0);
        let (ox, oy) = opp(rgb);
        let ach_d = 1.25 * toe_quadratic(hypot2(ox, oy) / 2.0, 0.25);
        let mut hue = [0f32; LANES];
        for i in 0..LANES {
            hue[i] = atan2_k(ox.0[i] as f64, oy.0[i] as f64) as f32;
        }
        let hue = V(hue) + PI + 1.10714931;
        let hue = lt(hue, splat(2.0 * PI), hue, hue - 2.0 * PI);
        let ha_rgb = [gauss(hue_offset(hue, 0.1), 0.66), gauss(hue_offset(hue, 4.3), 0.66), gauss(hue_offset(hue, 2.3), 0.66)];
        let ha_rgb_hs = [gauss(hue_offset(hue, -0.4), 0.66), ha_rgb[1], gauss(hue_offset(hue, 2.5), 0.66)];
        let ha_cmy = [gauss(hue_offset(hue, 3.3), 0.5), gauss(hue_offset(hue, 1.3), 0.5), gauss(hue_offset(hue, -1.15), 0.5)];

        if on(p.brl_enable) {
            let tsf = (tsn / (tsn + 1.0)).pow(1.0 - p.brl_rng);
            let exf = (p.brl + p.brl_r * ha_rgb[0] + p.brl_g * ha_rgb[1] + p.brl_b * ha_rgb[2]) * ach_d.pow(1.0 / p.brl_st);
            tsn = tsn * (exf * lt(exf, splat(0.0), tsf, 1.0 - tsf)).exp2();
        }
        if on(p.tn_lcon_enable) {
            let (m, w, sc) = self.lcon;
            tsn = tsn * sc;
            if m != 1.0 {
                let x2 = tsn * tsn;
                tsn = tsn * (x2 + m * w) / (x2 + w);
            }
        }
        if let Some([x0, o, s0, x1, k1, y1]) = self.hcon.filter(|_| on(p.tn_hcon_enable)) {
            let bent = lt(splat(x1), tsn, k1 * (tsn - x1) + y1, s0 * tsn.pow(self.hcon_p) + o);
            tsn = lt(tsn, splat(x0), tsn, bent);
        }
        let tsn_pt = hyperbolic(tsn, d.ts_s1, d.ts_p);
        let tsn_const = hyperbolic(tsn, d.s_lp100, d.ts_p);
        tsn = hyperbolic(tsn, d.ts_s, d.ts_p);
        let lv_pt = Level::new(tsn_pt);

        if on(p.hc_enable) {
            let ts = 1.0 - tsn_const;
            let c = (ts * (1.0 - ach_d) + ach_d * (1.0 - ts)) * (ach_d * ha_rgb[0]);
            let ts = ts.pow(1.0 / p.hc_r_rng);
            let f = p.hc_r * (c - 2.0 * c * ts) + 1.0;
            rgb = [rgb[0], rgb[1] * f, rgb[2] * f];
        }
        if on(p.hs_rgb_enable) {
            let h = [
                hue_step(ha_rgb_hs[0], ach_d, &lv_pt, p.hs_r_rng, p.hs_r),
                hue_step(ha_rgb_hs[1], ach_d, &lv_pt, p.hs_g_rng, -p.hs_g),
                hue_step(ha_rgb_hs[2], ach_d, &lv_pt, p.hs_b_rng, -p.hs_b),
            ];
            rgb = turn(rgb, h);
        }
        if on(p.hs_cmy_enable) {
            let compl = Level::new(1.0 - tsn_pt);
            let h = [
                hue_step(ha_cmy[0], ach_d, &compl, p.hs_c_rng, -p.hs_c),
                hue_step(ha_cmy[1], ach_d, &compl, p.hs_m_rng, p.hs_m),
                hue_step(ha_cmy[2], ach_d, &compl, p.hs_y_rng, p.hs_y),
            ];
            rgb = turn(rgb, h);
        }

        let lml = 1.0
            + 4.0 * (1.0 - tsn_pt) * (p.pt_lml + p.pt_lml_r * ha_rgb_hs[0] + p.pt_lml_g * ha_rgb_hs[1] + p.pt_lml_b * ha_rgb_hs[2]);
        let mut ptf = 1.0 - lv_pt.powf(lml);
        let lmh = (1.0 - ach_d * (p.pt_lmh_r * ha_rgb_hs[0] + p.pt_lmh_b * ha_rgb_hs[2])) * (1.0 - p.pt_lmh * ach_d);
        ptf = ptf.powf(lmh);
        if on(p.ptm_enable) {
            let low = if p.ptm_low_st == 0.0 || p.ptm_low_rng == 0.0 {
                splat(1.0)
            } else {
                1.0 + p.ptm_low * (-2.0 * ach_d * ach_d / p.ptm_low_st).exp() * (1.0 - tsn_const).pow(1.0 / p.ptm_low_rng)
            };
            let high = if p.ptm_high_st == 0.0 || p.ptm_high_rng == 0.0 {
                splat(1.0)
            } else {
                1.0 + p.ptm_high * (-2.0 * ach_d * ach_d / p.ptm_high_st).exp() * lv_pt.powf(splat(1.0 / (4.0 * p.ptm_high_rng)))
            };
            ptf = ptf * (low * high);
        }
        rgb = each(rgb, |v| v * ptf + 1.0 - ptf);

        let w = [p.rs_rw, 1.0 - p.rs_rw - p.rs_bw, p.rs_bw];
        let l = rgb[0] * w[0] + rgb[1] * w[1] + rgb[2] * w[2];
        rgb = each(rgb, |v| (l * p.rs_sa - v) / (p.rs_sa - 1.0));
        let tint_level = match &d.tint_curve {
            Some(c) => toe_quadratic(tsn * d.ts_m2, p.tn_toe).map(|y| c.tint_level(y)),
            None => tsn_const,
        };
        rgb = self.white(rgb, tsn_const, tint_level);

        if on(p.brlp_enable) {
            let (ox, oy) = opp(rgb);
            let a = hypot2(ox, oy) / 4.0;
            let a = 1.1 * (a * a / (a + 0.1));
            let m = p.brlp + p.brlp_r * (ha_rgb[0] * ach_d) + p.brlp_g * (ha_rgb[1] * ach_d) + p.brlp_b * (ha_rgb[2] * ach_d);
            let ex = (m * a * tsn).exp2();
            rgb = each(rgb, |v| v * ex);
        }
        if on(p.ptl_enable) {
            rgb = [softplus(rgb[0], p.ptl_c), softplus(rgb[1], p.ptl_m), softplus(rgb[2], p.ptl_y)];
        }
        tsn = toe_quadratic(tsn * d.ts_m2, p.tn_toe) * d.ts_dsc * m;
        rgb = each(rgb, |v| v * tsn);
        if cfg.display_gamut == DisplayGamut::Rec2020P3Limited {
            rgb = dot(&MATRIX_P3_TO_REC2020, each(rgb, |v| v.max(0.0)));
        }
        if cfg.clamp {
            rgb = each(rgb, |v| v.max(0.0).min(1.0));
        }
        match cfg.eotf {
            Eotf::Power22 | Eotf::Power24 | Eotf::Power26 => {
                let e = 2.0 + cfg.eotf.index() as i32 as f32 * 0.2;
                [rgb[0].spow(1.0 / e), rgb[1].spow(1.0 / e), rgb[2].spow(1.0 / e)]
            }
            Eotf::Pq => [pq(rgb[0]), pq(rgb[1]), pq(rgb[2])],
            _ => rgb,
        }
    }

    /// `display_gamut_whitepoint`.
    #[inline(always)]
    fn white(&self, rgb: V3, tsn: V, tint_level: V) -> V3 {
        let cfg = &self.d.cfg;
        let xyz = dot(&MATRIX_P3D65_TO_XYZ, rgb);
        let neutral = match cfg.display_gamut {
            DisplayGamut::P3Dci | DisplayGamut::Xyz => dot(&MATRIX_CAT_DCI_TO_D65, xyz),
            _ => xyz,
        };
        let white = match self.cwp {
            Some(m) => dot(m, xyz),
            None => xyz,
        };
        let f = tsn.pow(2.0 * self.d.p.cwp_lm);
        let g = 1.0 - f;
        let mut rgb: V3 = [white[0] * f + neutral[0] * g, white[1] * f + neutral[1] * g, white[2] * f + neutral[2] * g];
        let tint = cfg.tone_tint.as_ref();
        if let Some(t) = tint {
            rgb = tone_tint(rgb, tint_level, t, cfg.tone_tint_amount);
        }
        rgb = dot(display_matrix(cfg.display_gamut), rgb);
        let n = self.cwp_norm * f + 1.0 - f;
        rgb = each(rgb, |v| v * n);
        if tint.is_some() {
            let k = tint_level.max(0.0).min(1.0);
            let n = self.tint_peak * k + 1.0 - k;
            rgb = each(rgb, |v| v * n);
        }
        rgb
    }
}

#[inline(always)]
fn load(p: &[[f32; 3]]) -> V3 {
    let mut o = [[0f32; LANES]; 3];
    for i in 0..LANES {
        // A short last block repeats its last colour.
        let q = p[i.min(p.len() - 1)];
        for c in 0..3 {
            o[c][i] = q[c];
        }
    }
    o.map(V)
}

#[inline(always)]
fn store(v: V3, out: &mut [[f32; 3]]) {
    for (i, o) in out.iter_mut().enumerate() {
        *o = [v[0].0[i], v[1].0[i], v[2].0[i]];
    }
}

#[inline(always)]
fn apply_body(r: &Run, input: &[[f32; 3]], out: &mut [[f32; 3]]) {
    for (p, o) in input.chunks(LANES).zip(out.chunks_mut(LANES)) {
        store(r.apply(load(p)), o);
    }
}

#[inline(always)]
fn ratios_body(r: &Run, input: &[[f32; 3]], out: &mut [([f32; 3], f32)]) {
    for (p, o) in input.chunks(LANES).zip(out.chunks_mut(LANES)) {
        let (v, t, _) = r.to_ratios(load(p));
        let (v, t) = r.before_spline(v, t);
        for (i, o) in o.iter_mut().enumerate() {
            *o = ([v[0].0[i], v[1].0[i], v[2].0[i]], t.0[i]);
        }
    }
}

#[inline(always)]
fn render_body(r: &Run, input: &[([f32; 3], f32)], out: &mut [[f32; 3]]) {
    for (p, o) in input.chunks(LANES).zip(out.chunks_mut(LANES)) {
        let (mut v, mut t) = ([[0f32; LANES]; 3], [0f32; LANES]);
        for i in 0..LANES {
            let q = p[i.min(p.len() - 1)];
            for c in 0..3 {
                v[c][i] = q.0[c];
            }
            t[i] = q.1;
        }
        store(r.render(v.map(V), V(t), splat(1.0)), o);
    }
}

/// The same body compiled twice on x86: for AVX2, and for any CPU.
macro_rules! dispatch {
    ($name:ident, $body:ident, $i:ty, $o:ty) => {
        fn $name(r: &Run, input: &[$i], out: &mut [$o]) {
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx2")]
                unsafe fn avx2(r: &Run, input: &[$i], out: &mut [$o]) {
                    $body(r, input, out)
                }
                if std::arch::is_x86_feature_detected!("avx2") {
                    // SAFETY: the CPU has AVX2.
                    return unsafe { avx2(r, input, out) };
                }
            }
            $body(r, input, out)
        }
    };
}
dispatch!(apply_run, apply_body, [f32; 3], [f32; 3]);
dispatch!(ratios_run, ratios_body, [f32; 3], ([f32; 3], f32));
dispatch!(render_run, render_body, ([f32; 3], f32), [f32; 3]);

impl OpenDrt {
    fn is_wide(&self) -> bool {
        matches!(self.cfg.in_oetf, InputOetf::DaVinciIntermediate | InputOetf::Linear) && self.cfg.eotf != Eotf::Hlg
    }

    /// [`OpenDrt::apply`] on many colours, several at a time.
    pub fn apply_all(&self, input: &[[f32; 3]]) -> Vec<[f32; 3]> {
        if !self.is_wide() {
            return input.iter().map(|p| self.apply(*p)).collect();
        }
        let mut out = vec![[0f32; 3]; input.len()];
        apply_run(&Run::new(self), input, &mut out);
        out
    }

    /// [`OpenDrt::ratios`] on many colours.
    pub fn ratios_all(&self, input: &[[f32; 3]]) -> Vec<([f32; 3], f32)> {
        if !self.is_wide() {
            return input.iter().map(|p| self.ratios(*p)).collect();
        }
        let mut out = vec![([0f32; 3], 0f32); input.len()];
        ratios_run(&Run::new(self), input, &mut out);
        out
    }

    /// [`OpenDrt::from_ratios`] on many colours.
    pub fn from_ratios_all(&self, input: &[([f32; 3], f32)]) -> Vec<[f32; 3]> {
        if !self.is_wide() {
            return input.iter().map(|(r, t)| self.from_ratios(*r, *t)).collect();
        }
        let mut out = vec![[0f32; 3]; input.len()];
        render_run(&Run::new(self), input, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::HueLayers;
    use crate::spline::HUE_SPLINE_N;
    use crate::{Config, LookParams, Presets, ToneParams, Tonescale};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
        fn within(&mut self, a: f32) -> f32 {
            a * (2.0 * self.next() - 1.0)
        }
    }

    #[test]
    fn kernels_are_accurate() {
        let mut r = Rng(0x1234_5678_9ABC_DEF1);
        for _ in 0..200_000 {
            let x = 10f64.powf(80.0 * r.next() as f64 - 40.0);
            assert!((log2_k(x) - x.log2()).abs() <= 2e-11 * x.log2().abs().max(1.0), "log2 {x}");
            let e = 280.0 * r.next() as f64 - 140.0;
            assert!((exp2_k(e) / e.exp2() - 1.0).abs() < 3e-11, "exp2 {e}");
            let (a, b) = (r.within(3.0) as f64, r.within(3.0) as f64);
            assert!((atan2_k(a, b) - a.atan2(b)).abs() < 1e-10, "atan2 {a} {b}");
            let x = r.within(20.0) as f64;
            let (c, s) = cos_sin_k(x);
            assert!((c - x.cos()).abs() < 1e-11 && (s - x.sin()).abs() < 1e-11, "cos/sin {x}");
        }
        for (y, x) in [(0.0, 0.0), (0.0, -1.0), (-0.0, -1.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0)] {
            assert!((atan2_k(y, x) - f64::atan2(y, x)).abs() < 1e-15, "atan2 {y} {x}");
        }
        for (x, p) in [(0.0, 0.4), (0.0, -1.0), (0.0, 0.0), (1.0, 7.0), (f64::INFINITY, 0.5), (f64::INFINITY, -0.5), (3.0, 0.0)] {
            assert_eq!(pow_k(x, p) as f32, (x as f32).powf(p as f32), "{x}^{p}");
        }
        assert!(pow_k(-1.0, 0.5).is_nan() && pow_k(f64::NAN, 0.5).is_nan() && pow_k(2.0, f64::NAN).is_nan());
    }

    /// Every look × tonescale × creative white × display, plain and with random Tone Tint,
    /// Hue Shaping, film layers, polynomials and TPS3D.
    fn configs() -> Vec<Config> {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15);
        let mut out = Vec::new();
        let mut n = 0usize;
        while let Some(look) = LookParams::preset(n % 9) {
            if n == 700 {
                break;
            }
            let mut p = Presets { look: n % 9, tonescale: n % 14, creative_white: n % 7, display_encoding: n % 10, ..Presets::default() };
            if Config::from_look(look, &p).is_none() {
                p.tonescale = 0;
            }
            let mut c = Config::from_look(look, &p).unwrap();
            if c.eotf == Eotf::Pq {
                c.peak_nits = 1000.0;
            }
            c.grey_nits = 4.0 + 12.0 * r.next();
            if n % 2 == 1 {
                c.tone_tint = Some(ToneTint { lg: std::array::from_fn(|_| std::array::from_fn(|_| r.within(0.2))) });
            }
            if !n.is_multiple_of(3) {
                let v: Vec<f32> = HueShape::bounds().iter().map(|(lo, hi)| lo + r.next() * (hi - lo)).collect();
                let mut h = HueShape::from_vec(&v);
                if n % 3 == 2 {
                    let mut l = HueLayers::default();
                    l.film.m.iter_mut().flatten().for_each(|v| *v = r.within(0.12));
                    l.poly.c.iter_mut().flatten().flatten().for_each(|v| *v = r.within(0.2));
                    h.layers = Some(l);
                }
                if n.is_multiple_of(5) {
                    let w: Vec<[f64; 3]> = (0..HUE_SPLINE_N).map(|_| std::array::from_fn(|_| r.within(0.02) as f64)).collect();
                    h.spline = Some(HueSpline::new(1.1, [[0.02, 0.01, 0.0], [0.0, -0.02, 0.01]], &w.try_into().unwrap()));
                }
                c.hue_shape = Some(h);
                c.hue_shape_amount = if n.is_multiple_of(4) { 0.5 } else { 1.0 };
            }
            // Another tonescale, and a tint from another look.
            if n % 4 > 1 {
                let tone = ToneParams::preset(1 + n % 13).unwrap();
                c.tonescale = Some(Tonescale { tone, grey_nits: 6.0 + 8.0 * r.next() });
            }
            if n % 8 == 3 {
                c.tint_tone = Some(Tonescale { tone: ToneParams::preset(1 + n % 11).unwrap(), grey_nits: 9.0 });
            }
            out.push(c);
            n += 1;
        }
        out
    }

    fn colours() -> Vec<[f32; 3]> {
        let mut r = Rng(77);
        let mut v: Vec<[f32; 3]> = (0..200).map(|_| std::array::from_fn(|_| -0.05 + 1.1 * r.next())).collect();
        v.extend((0..40).map(|k| [k as f32 / 39.0; 3]));
        // Near neutral, where hue is least certain.
        v.extend((0..40).map(|k| std::array::from_fn(|_| k as f32 / 39.0 + r.within(2e-3))));
        v.push([0.0; 3]);
        v
    }

    #[test]
    fn many_at_once_match_one_at_a_time() {
        let pts = colours();
        let (mut worst, mut same, mut n) = (0.0f32, 0usize, 0usize);
        for (k, c) in configs().iter().enumerate() {
            let d = OpenDrt::new(c);
            let all = d.apply_all(&pts);
            assert_eq!(all.len(), pts.len());
            for (p, a) in pts.iter().zip(&all) {
                let b = d.apply(*p);
                for i in 0..3 {
                    let ok = (a[i] - b[i]).abs() <= 2e-5 || (a[i].is_nan() && b[i].is_nan());
                    assert!(ok, "config {k} at {p:?}: {a:?} vs {b:?}\n{c:?}");
                    worst = worst.max((a[i] - b[i]).abs());
                    same += (a[i] == b[i]) as usize;
                    n += 1;
                }
            }
            let rs = d.ratios_all(&pts);
            for (p, (r, t)) in pts.iter().zip(&rs) {
                let (r1, t1) = d.ratios(*p);
                assert!((0..3).all(|i| (r[i] - r1[i]).abs() < 2e-5 * (1.0 + r1[i].abs())) && (t - t1).abs() < 1e-5 * t1.abs().max(1e-3), "{k} {p:?}");
            }
            for (a, (r, t)) in d.from_ratios_all(&rs).iter().zip(&rs) {
                let b = d.from_ratios(*r, *t);
                assert!((0..3).all(|i| (a[i] - b[i]).abs() < 2e-5), "{k} from ratios {r:?} {t}");
            }
        }
        eprintln!("largest difference {worst:.2e}; {:.1}% identical to the last bit", 100.0 * same as f64 / n as f64);
        assert!(same as f64 / n as f64 > 0.9);
    }

    #[test]
    #[ignore = "timing"]
    fn timing() {
        let pts: Vec<[f32; 3]> = colours().into_iter().cycle().take(20_000).collect();
        for k in [0usize, 1, 2, 5] {
            let d = OpenDrt::new(&configs()[k]);
            let t = std::time::Instant::now();
            let a: f32 = pts.iter().map(|p| d.apply(*p)[1]).sum();
            let one = t.elapsed().as_secs_f64();
            let t = std::time::Instant::now();
            let b: f32 = d.apply_all(&pts).iter().map(|p| p[1]).sum();
            let many = t.elapsed().as_secs_f64();
            eprintln!("config {k}: {:.0} ns one at a time, {:.0} ns together, {:.2}x ({a} {b})", one / 2e4 * 1e9, many / 2e4 * 1e9, one / many);
        }
    }
}
