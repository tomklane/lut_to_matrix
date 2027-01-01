//! Polynomial shaping (not in stock OpenDRT; DECISIONS.md D57): Hue Shaping's last part.
//! Follows hue warping that changes with exposure and saturation, like the TPS3D spline
//! ([`crate::spline`]) at a fraction of its cost, and provably without folds.
//!
//! It moves OpenDRT's RGB ratios and tonescale norm by `(Δu, Δv, Δlog2 tsn)`, in the
//! opponent plane u = r − b, v = g − (r + b)/2 and stops l = log2(tsn/0.18). The shift is
//! `Σ_k B_k(z)·(c₁X + c₂Y + c₃X² + c₄XY + c₅Y²)` with
//! - (X, Y) = (x, y)/√(1 + x² + y²), (x, y) = (u, v)/1.2: the whole plane inside a disc;
//! - z = 3 + 2·tanh(l/7): every exposure inside [1, 5];
//! - B_k the uniform cubic B-splines, so seven exposure levels blend smoothly.
//!
//! Neutrals (X = Y = 0) never move.
//!
//! **No folds, proven** ([`HuePoly::prove`]): the map folds nowhere if the determinant of
//! its Jacobian is positive everywhere. X, Y and z live in a bounded box, and there the
//! determinant is a polynomial expression, so interval arithmetic gives a true lower bound
//! over a whole box at once (from the values, and from the centre's value and the range of
//! the slopes; the better of the two); boxes are split until each bound is positive. That covers
//! every colour, every exposure and every amount from 0 to 1, not samples of them. (The
//! proof is of the real-valued formula; f32 rounding is about 10⁻⁷.)

// Small fixed-size matrix code reads best with indices.
#![allow(clippy::needless_range_loop)]

use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::shape::HUE_SHAPE_MID;

/// Exposure levels (B-spline knots, 3.5 stops apart at mid-gray).
pub const POLY_LEVELS: usize = 7;
/// Monomials X, Y, X², XY, Y².
pub const POLY_TERMS: usize = 5;
/// Opponent-plane chroma of x = 1.
pub const POLY_RADIUS: f32 = 1.2;
/// `z = 5 − 4/(1 + (tsn/0.18)^P)`, P = 2/(7 ln 2), is 3 + 2·tanh(l/7) without tanh.
pub const POLY_P: f32 = 0.412_198_6;
/// z per stop at mid-gray: 2/7.
const Z_PER_STOP: f64 = 2.0 / 7.0;
/// The proof gives up (and the polynomial is refused) past this many boxes.
/// (Real fits take up to about 100,000, under half a second.)
const MAX_BOXES: usize = 1_500_000;
/// The same when a preset is written: it was proved when it was fitted, perhaps by a version
/// that shared the work differently, so it gets all the time it may need (under a minute).
const MAX_BOXES_WRITTEN: usize = 10_000_000;

/// `c[level][term]` = (Δu, Δv, Δlog2 tsn).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HuePoly {
    pub c: [[[f32; 3]; POLY_TERMS]; POLY_LEVELS],
}

impl Default for HuePoly {
    fn default() -> Self {
        HuePoly { c: [[[0.0; 3]; POLY_TERMS]; POLY_LEVELS] }
    }
}

/// Why a polynomial can't be used.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unproven {
    /// A point where it folds (X, Y, z) and the determinant's smallest value over amounts there.
    Fold { at: [f64; 3], volume: f64 },
    /// Too close to folding to decide.
    Undecided,
}

impl std::fmt::Display for Unproven {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unproven::Fold { at, volume } => write!(f, "folds (volume {volume:.3} at X {:.2}, Y {:.2}, level {:.2})", at[0], at[1], at[2]),
            Unproven::Undecided => write!(f, "too close to folding to rule it out"),
        }
    }
}

/// Where `shift` reads its coefficients at a state: the first of four levels, their weights,
/// and the five terms. The shift is `amt · Σ weight[i] · term[t] · c[level + i][t]`.
pub fn basis(r: [f32; 3], tsn: f32) -> (usize, [f32; 4], [f32; POLY_TERMS]) {
    let x = (r[0] - r[2]) / POLY_RADIUS;
    let y = (r[1] - (r[0] + r[2]) / 2.0) / POLY_RADIUS;
    let q = 1.0 / (1.0 + x * x + y * y).sqrt();
    let (x, y) = (x * q, y * q);
    let z = 5.0 - 4.0 / (1.0 + (tsn.max(1e-10) / HUE_SHAPE_MID).powf(POLY_P));
    let k = if z < 2.0 {
        1
    } else if z < 3.0 {
        2
    } else if z < 4.0 {
        3
    } else {
        4
    };
    let t = z - k as f32;
    let s = 1.0 - t;
    let w = [
        s * s * s / 6.0,
        2.0 / 3.0 - t * t + t * t * t / 2.0,
        2.0 / 3.0 - s * s + s * s * s / 2.0,
        t * t * t / 6.0,
    ];
    (k - 1, w, [x, y, x * x, x * y, y * y])
}

impl HuePoly {
    /// The shift (Δu, Δv, Δlog2 tsn) at RGB ratios `r` and norm `tsn`. Mirrored operation
    /// for operation by `hue_poly` in the written DCTL.
    pub fn shift(&self, r: [f32; 3], tsn: f32, amt: f32) -> [f32; 3] {
        let (k, w, m) = basis(r, tsn);
        let mut o = [0f32; 3];
        for (j, o) in o.iter_mut().enumerate() {
            for (i, w) in w.iter().enumerate() {
                let c = &self.c[k + i];
                *o += w * (c[0][j] * m[0] + c[1][j] * m[1] + c[2][j] * m[2] + c[3][j] * m[3] + c[4][j] * m[4]);
            }
            *o *= amt;
        }
        o
    }

    /// The same shift times `k`.
    pub fn scaled(&self, k: f32) -> HuePoly {
        HuePoly { c: self.c.map(|l| l.map(|t| t.map(|v| v * k))) }
    }

    pub fn is_finite(&self) -> bool {
        self.c.iter().flatten().flatten().all(|v| v.is_finite())
    }

    /// The smallest determinant, over amounts 0…1, of the map's Jacobian at one point of
    /// the bounded domain (X² + Y² ≤ 1, z in [1, 5]). 1: no change of volume; ≤ 0: a fold.
    pub fn volume(&self, x: f64, y: f64, z: f64) -> f64 {
        let k = (z.floor() as usize).clamp(1, 4);
        self.bound(I(x, x), I(y, y), k, I(z - k as f64, z - k as f64)).0
    }

    /// Proves that the map folds nowhere, at any amount from 0 to 1.
    pub fn prove(&self) -> Result<(), Unproven> {
        self.prove_within(MAX_BOXES, MAX_BOXES / 8)
    }

    /// [`HuePoly::prove`] with more patience, for a saved preset.
    pub fn prove_saved(&self) -> Result<(), Unproven> {
        self.prove_within(MAX_BOXES_WRITTEN, MAX_BOXES_WRITTEN)
    }

    /// At most `most` boxes, and `each` of them in one tile.
    fn prove_within(&self, most: usize, each: usize) -> Result<(), Unproven> {
        if !self.is_finite() {
            return Err(Unproven::Undecided);
        }
        // Four level ranges × 8 × 8 tiles, each proved on its own; the answer is the first
        // tile's that fails, however the work was shared.
        let tiles: Vec<(I, I, usize)> = (0..256)
            .map(|i| {
                let side = |j: usize| I(-1.0 + 0.25 * j as f64, -0.75 + 0.25 * j as f64);
                (side(i % 8), side(i / 8 % 8), 1 + i / 64)
            })
            .collect();
        let failed = AtomicUsize::new(usize::MAX);
        let parts: Vec<(usize, Result<(), Unproven>)> = tiles
            .par_iter()
            .enumerate()
            .map(|(i, &(x, y, k))| {
                if failed.load(Ordering::Relaxed) < i {
                    return (0, Ok(()));
                }
                let (n, r) = self.prove_box(x, y, k, each);
                if r.is_err() {
                    failed.fetch_min(i, Ordering::Relaxed);
                }
                (n, r)
            })
            .collect();
        let boxes: usize = parts.iter().map(|p| p.0).sum();
        parts.into_iter().find_map(|p| p.1.err()).map_or(Ok(()), Err)?;
        if boxes > most { Err(Unproven::Undecided) } else { Ok(()) }
    }

    /// [`HuePoly::prove`] for one box over the level range from `k`: the boxes looked at,
    /// and the outcome.
    fn prove_box(&self, x: I, y: I, k: usize, most: usize) -> (usize, Result<(), Unproven>) {
        let mut stack: Vec<(I, I, usize, I)> = vec![(x, y, k, I(0.0, 1.0))];
        let mut n = 0;
        while let Some((x, y, k, t)) = stack.pop() {
            if sq(x).0 + sq(y).0 > 1.0 {
                continue;
            }
            n += 1;
            if n > most {
                return (n, Err(Unproven::Undecided));
            }
            let (low, _) = self.bound(x, y, k, t);
            // A little above 0, for the rounding of this calculation itself.
            if low > 1e-9 {
                continue;
            }
            let (xm, ym, tm) = (mid(x), mid(y), mid(t));
            if xm * xm + ym * ym <= 1.0 {
                let v = self.bound(I(xm, xm), I(ym, ym), k, I(tm, tm)).0;
                if v <= 0.0 {
                    return (n, Err(Unproven::Fold { at: [xm, ym, k as f64 + tm], volume: v }));
                }
            }
            let (wx, wy, wt) = (x.1 - x.0, y.1 - y.0, 0.6 * (t.1 - t.0));
            if wx >= wy && wx >= wt {
                stack.push((I(x.0, xm), y, k, t));
                stack.push((I(xm, x.1), y, k, t));
            } else if wy >= wt {
                stack.push((x, I(y.0, ym), k, t));
                stack.push((x, I(ym, y.1), k, t));
            } else {
                stack.push((x, y, k, I(t.0, tm)));
                stack.push((x, y, k, I(tm, t.1)));
            }
        }
        (n, Ok(()))
    }

    /// Bounds of the smallest determinant over amounts, on a box: X, Y, and z = k + t.
    fn bound(&self, x: I, y: I, k: usize, t: I) -> (f64, f64) {
        // Five polynomials in (X, Y, t), each bounded two ways: by interval arithmetic, and
        // by its value at the centre and the range of its slopes (tighter on small boxes).
        let box_ = [x, y, t];
        let m = box_.map(mid);
        let var = |i: usize| Slope { v: box_[i], d: std::array::from_fn(|j| I((i == j) as u8 as f64, (i == j) as u8 as f64)) };
        let at = self.factors::<f64>(m[0], m[1], k, m[2], m[2]);
        let over = self.factors(var(0), var(1), k, var(2), m[2]);
        let [a, b, e, f, g]: [I; 5] = std::array::from_fn(|i| {
            let mut s = c(at[i]);
            for j in 0..3 {
                s = s + over[i].d[j] * (box_[j] - c(m[j]));
            }
            meet(s, over[i].v)
        });
        // q = √(1 − X² − Y²), and dz/dl = (2/7)(1 − (z − 3)²/4).
        let q2 = meet(c(1.0) - sq(x) - sq(y), I(0.0, 1.0));
        let q2 = q2 * c(1.0 / (POLY_RADIUS * POLY_RADIUS) as f64);
        let q = I(q2.0.max(0.0).sqrt(), q2.1.max(0.0).sqrt());
        let h = (c(k as f64 - 3.0) + t) * c(0.5);
        let dz = meet(c(1.0) - sq(h), I(0.0, 1.0)) * c(Z_PER_STOP);
        // det(I + amount·J) = 1 + amount·(trace) + amount²·(principal minors) + amount³·det J.
        let tr = q * a + dz * g;
        let m2 = q2 * b + q * dz * e;
        let m3 = q2 * dz * f;
        // The amount is never negative, so the lowest coefficients give the lowest value.
        (cubic_min(tr.0, m2.0, m3.0), cubic_min(tr.1, m2.1, m3.1))
    }

    /// The Jacobian J of the shift by (u, v, l) has rows q/R·U, q/R·W and dz/dl·Z, where U, W
    /// and Z are polynomials in X, Y and t (dX/dx = q(1 − X²), dX/dy = −qXY, …). Returns
    /// U₀ + W₁, UW's minor, the minors with Z, det [U W Z], and Z₂. `tm`: where the knot
    /// span's cubics are expanded (the box's centre, so bounds are tight).
    fn factors<N: Num>(&self, x: N, y: N, k: usize, t: N, tm: f64) -> [N; 5] {
        let zero = N::of(0.0);
        // The shift's slopes by X, by Y and by z, per output.
        let mut p = [[zero; 3]; 3];
        let d = t - N::of(tm);
        let (x2, y2, xy) = (x.sq(), y.sq(), x * y);
        let mono = [x, y, x2, xy, y2];
        let two = N::of(2.0);
        let by_x = [Some(N::of(1.0)), None, Some(two * x), Some(y), None];
        let by_y = [None, Some(N::of(1.0)), None, Some(x), Some(two * y)];
        for o in 0..3 {
            for i in 0..POLY_TERMS {
                let g = |m: usize| self.c[k - 1 + m][i][o] as f64;
                let (p0, p1, p2, p3) = (g(0), g(1), g(2), g(3));
                // The coefficient along the knot span: a cubic in t.
                let a = [(p0 + 4.0 * p1 + p2) / 6.0, (p2 - p0) / 2.0, (p0 - 2.0 * p1 + p2) / 2.0, (p3 - 3.0 * p2 + 3.0 * p1 - p0) / 6.0];
                let e0 = a[0] + tm * (a[1] + tm * (a[2] + tm * a[3]));
                let e1 = a[1] + tm * (2.0 * a[2] + 3.0 * tm * a[3]);
                let e2 = a[2] + 3.0 * tm * a[3];
                let v = N::of(e0) + d * (N::of(e1) + d * (N::of(e2) + d * N::of(a[3])));
                let s = N::of(e1) + d * (N::of(2.0 * e2) + d * N::of(3.0 * a[3]));
                if let Some(b) = by_x[i] {
                    p[0][o] = p[0][o] + v * b;
                }
                if let Some(b) = by_y[i] {
                    p[1][o] = p[1][o] + v * b;
                }
                p[2][o] = p[2][o] + s * mono[i];
            }
        }
        let one = N::of(1.0);
        let u: [N; 3] = std::array::from_fn(|o| (one - x2) * p[0][o] - xy * p[1][o]);
        let w: [N; 3] = std::array::from_fn(|o| (one - y2) * p[1][o] - xy * p[0][o]);
        let z = p[2];
        let m01 = u[0] * w[1] - u[1] * w[0];
        let m12 = w[1] * z[2] - w[2] * z[1];
        let m02 = u[0] * z[2] - u[2] * z[0];
        let det = u[0] * m12 - u[1] * (w[0] * z[2] - w[2] * z[0]) + u[2] * (w[0] * z[1] - w[1] * z[0]);
        [u[0] + w[1], m01, m02 + m12, det, z[2]]
    }
}

/// min over t ∈ [0, 1] of 1 + b·t + c·t² + d·t³.
pub(crate) fn cubic_min(b: f64, c: f64, d: f64) -> f64 {
    let f = |t: f64| 1.0 + t * (b + t * (c + t * d));
    let mut m = f(0.0).min(f(1.0));
    let mut at = |t: f64| {
        if t > 0.0 && t < 1.0 {
            m = m.min(f(t));
        }
    };
    let disc = c * c - 3.0 * b * d;
    if disc >= 0.0 {
        // Roots of b + 2ct + 3dt², in the form that stays accurate as d → 0.
        let s = -(c + c.signum() * disc.sqrt());
        if s != 0.0 {
            at(b / s);
        }
        if d != 0.0 {
            at(s / (3.0 * d));
        }
    }
    m
}

/// Numbers the Jacobian is computed in: plain, or an interval with the ranges of its slopes.
trait Num: Copy + std::ops::Add<Output = Self> + std::ops::Sub<Output = Self> + std::ops::Mul<Output = Self> {
    fn of(v: f64) -> Self;
    fn sq(self) -> Self;
}

impl Num for f64 {
    fn of(v: f64) -> f64 {
        v
    }
    fn sq(self) -> f64 {
        self * self
    }
}

/// An interval of values over a box, and of slopes by X, Y and t.
#[derive(Clone, Copy)]
struct Slope {
    v: I,
    d: [I; 3],
}

impl Num for Slope {
    fn of(v: f64) -> Slope {
        Slope { v: c(v), d: [c(0.0); 3] }
    }
    fn sq(self) -> Slope {
        Slope { v: sq(self.v), d: self.d.map(|d| c(2.0) * self.v * d) }
    }
}

impl std::ops::Add for Slope {
    type Output = Slope;
    fn add(self, o: Slope) -> Slope {
        Slope { v: self.v + o.v, d: std::array::from_fn(|i| self.d[i] + o.d[i]) }
    }
}

impl std::ops::Sub for Slope {
    type Output = Slope;
    fn sub(self, o: Slope) -> Slope {
        Slope { v: self.v - o.v, d: std::array::from_fn(|i| self.d[i] - o.d[i]) }
    }
}

impl std::ops::Mul for Slope {
    type Output = Slope;
    // The product rule.
    #[allow(clippy::suspicious_arithmetic_impl)]
    fn mul(self, o: Slope) -> Slope {
        Slope { v: self.v * o.v, d: std::array::from_fn(|i| self.d[i] * o.v + self.v * o.d[i]) }
    }
}

/// An interval.
#[derive(Clone, Copy, Debug)]
struct I(f64, f64);

impl std::ops::Add for I {
    type Output = I;
    fn add(self, o: I) -> I {
        I(self.0 + o.0, self.1 + o.1)
    }
}

impl std::ops::Sub for I {
    type Output = I;
    fn sub(self, o: I) -> I {
        I(self.0 - o.1, self.1 - o.0)
    }
}

impl std::ops::Mul for I {
    type Output = I;
    fn mul(self, o: I) -> I {
        let (a, b, c, d) = (self.0 * o.0, self.0 * o.1, self.1 * o.0, self.1 * o.1);
        I(a.min(b).min(c.min(d)), a.max(b).max(c.max(d)))
    }
}

fn c(v: f64) -> I {
    I(v, v)
}

fn mid(a: I) -> f64 {
    0.5 * (a.0 + a.1)
}

fn sq(a: I) -> I {
    let (p, q) = (a.0 * a.0, a.1 * a.1);
    if a.0 <= 0.0 && a.1 >= 0.0 { I(0.0, p.max(q)) } else { I(p.min(q), p.max(q)) }
}

fn meet(a: I, b: I) -> I {
    I(a.0.max(b.0), a.1.min(b.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    fn random(rng: &mut Rng, size: f64) -> HuePoly {
        let mut p = HuePoly::default();
        for v in p.c.iter_mut().flatten().flatten() {
            *v = (size * (2.0 * rng.next() - 1.0)) as f32;
        }
        p
    }

    /// f64 copy of the map, for differences: (u, v, stops) → moved.
    fn moved(p: &HuePoly, a: [f64; 3], amt: f64) -> [f64; 3] {
        let (x, y) = (a[0] / POLY_RADIUS as f64, a[1] / POLY_RADIUS as f64);
        let q = 1.0 / (1.0 + x * x + y * y).sqrt();
        let (x, y) = (x * q, y * q);
        let z = 3.0 + 2.0 * (a[2] / 7.0).tanh();
        let m = [x, y, x * x, x * y, y * y];
        let b = |t: f64| {
            let t = t.abs();
            if t < 1.0 { 2.0 / 3.0 - t * t + t * t * t / 2.0 } else if t < 2.0 { (2.0 - t).powi(3) / 6.0 } else { 0.0 }
        };
        std::array::from_fn(|o| {
            a[o] + amt * p.c.iter().enumerate().map(|(k, l)| b(z - k as f64) * l.iter().zip(&m).map(|(c, m)| c[o] as f64 * m).sum::<f64>()).sum::<f64>()
        })
    }

    fn det(p: &HuePoly, a: [f64; 3], amt: f64) -> f64 {
        let h = 1e-5;
        let j: [[f64; 3]; 3] = std::array::from_fn(|k| {
            let (mut q, mut r) = (a, a);
            q[k] += h;
            r[k] -= h;
            let (q, r) = (moved(p, q, amt), moved(p, r, amt));
            std::array::from_fn(|o| (q[o] - r[o]) / (2.0 * h))
        });
        j[0][0] * (j[1][1] * j[2][2] - j[1][2] * j[2][1]) - j[0][1] * (j[1][0] * j[2][2] - j[1][2] * j[2][0]) + j[0][2] * (j[1][0] * j[2][1] - j[1][1] * j[2][0])
    }

    #[test]
    fn shift_matches_the_formula_and_leaves_neutrals() {
        let mut rng = Rng(7);
        let p = random(&mut rng, 0.4);
        for l in [1e-9f32, 0.01, 0.18, 5.0, 1e6] {
            assert_eq!(p.shift([1.0; 3], l, 1.0), [0.0; 3]);
        }
        for _ in 0..300 {
            let r = [rng.next() as f32 * 1.7, rng.next() as f32 * 1.7, rng.next() as f32 * 1.7];
            let stops = 24.0 * rng.next() - 12.0;
            let s = p.shift(r, (0.18 * stops.exp2()) as f32, 0.7);
            let a = [(r[0] - r[2]) as f64, r[1] as f64 - (r[0] + r[2]) as f64 / 2.0, stops];
            let w = moved(&p, a, 0.7);
            assert!((0..3).all(|k| (s[k] as f64 - (w[k] - a[k])).abs() < 2e-6), "{s:?} {w:?} {a:?}");
        }
    }

    /// The volume at a point is the smallest over amounts of the determinant by differences.
    #[test]
    fn volume_matches_differences() {
        let mut rng = Rng(11);
        for _ in 0..40 {
            let p = random(&mut rng, 1.0);
            let a = [2.0 * rng.next() - 1.0, 2.0 * rng.next() - 1.0, 16.0 * rng.next() - 8.0];
            let (x, y) = (a[0] / POLY_RADIUS as f64, a[1] / POLY_RADIUS as f64);
            let q = 1.0 / (1.0 + x * x + y * y).sqrt();
            let got = p.volume(x * q, y * q, 3.0 + 2.0 * (a[2] / 7.0).tanh());
            let want = (0..=400).map(|k| det(&p, a, k as f64 / 400.0)).fold(f64::INFINITY, f64::min);
            assert!((got - want).abs() < 1e-3 * (1.0 + want.abs()), "{got} vs {want}");
        }
    }

    /// Every box bound holds at points inside the box.
    #[test]
    fn bounds_enclose() {
        let mut rng = Rng(13);
        for _ in 0..20_000 {
            let p = random(&mut rng, 1.0);
            let w = 10f64.powf(-3.0 * rng.next());
            let mut span = |lo: f64, hi: f64| {
                let a = lo + rng.next() * (hi - lo) * (1.0 - w);
                I(a, a + w * (hi - lo))
            };
            let (x, y, t) = (span(-0.7, 0.7), span(-0.7, 0.7), span(0.0, 1.0));
            let k = 1 + (rng.next() * 4.0) as usize;
            let low = p.bound(x, y, k, t).0;
            let mut at = |i: I| i.0 + rng.next() * (i.1 - i.0);
            let v = p.volume(at(x), at(y), k as f64 + at(t).min(1.0 - 1e-12));
            assert!(v >= low - 1e-9, "{v} below {low}");
        }
    }

    /// Whatever is proven has no fold on a dense search; whatever is refused has one where
    /// the proof says.
    #[test]
    fn proof_agrees_with_a_search() {
        let mut rng = Rng(17);
        let (mut proven, mut folded) = (0, 0);
        for i in 0..32 {
            let p = random(&mut rng, 0.1 * 1.17f64.powi(i));
            match p.prove() {
                Ok(()) => {
                    proven += 1;
                    for _ in 0..3000 {
                        let (x, y, z) = (2.0 * rng.next() - 1.0, 2.0 * rng.next() - 1.0, 1.0 + 4.0 * rng.next());
                        assert!(x * x + y * y > 1.0 || p.volume(x, y, z) > 0.0);
                    }
                }
                Err(Unproven::Fold { at, .. }) => {
                    folded += 1;
                    assert!(p.volume(at[0], at[1], at[2]) <= 0.0);
                }
                Err(Unproven::Undecided) => {}
            }
        }
        assert!(proven > 5 && folded > 5, "{proven} {folded}");
        assert!(HuePoly::default().prove().is_ok());
    }

    #[test]
    fn cubic_minimum() {
        let mut rng = Rng(19);
        for i in 0..2000 {
            let mut r = || 6.0 * rng.next() - 3.0;
            let (b, c, d) = (r(), r(), if i % 4 == 0 { 0.0 } else { r() });
            let want = (0..=2000).map(|k| k as f64 / 2000.0).map(|t| 1.0 + t * (b + t * (c + t * d))).fold(f64::INFINITY, f64::min);
            let got = cubic_min(b, c, d);
            assert!((got - want).abs() < 1e-5 && got <= want + 1e-12, "{b} {c} {d}: {got} vs {want}");
        }
    }
}
