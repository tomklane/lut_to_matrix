//! Hue Shaping (not in stock OpenDRT; added by this crate's writer, DECISIONS.md D52): a
//! per-hue adjustment of chroma, hue and brightness, so a LUT Match preset can follow a
//! LUT's saturation and hue more closely than OpenDRT's own controls allow.
//!
//! It works on OpenDRT's RGB ratios, right after the tonescale norm `tsn` is taken and
//! before hue, purity and brilliance are measured, so every later stage acts on its result
//! as usual. In the opponent plane `u = r − b`, `v = g − (r + b)/2` (chroma `c`, hue `θ`):
//!
//! - chroma is scaled by `2^(a0 + w(c)·(S(θ) − a0))`,
//! - hue is rotated by `w(c)·H(θ)`,
//! - the tonescale norm is scaled by `2^(w(c)²·L(θ))`,
//!
//! and the mean of the ratios is kept. `S`, `H`, `L` are Fourier series of order 3 in `θ`;
//! `a0` is the constant term of `S`. `w(c) = c²/(c² + c0²)` fades every hue-dependent
//! part out towards neutral, so grays are untouched and the map is smooth through neutral.
//! There are two coefficient sets (shadows, highlights), blended by
//! `t = q/(1 + q)` with `q = (tsn/0.18)^(2/(3 ln 2))`, which is `½ + ½·tanh(log2(tsn/0.18)/3)`
//! written without `tanh`. The amount (0…1) scales every coefficient.
//!
//! `cos kθ`, `sin kθ` come from `u/c`, `v/c` by the multiple-angle formulas, so no
//! `atan2`: the DCTL mirrors this operation for operation.
//!
//! The coefficient bounds ([`HueShape::bounds`]) guarantee, whatever the fit chooses and
//! at any amount up to 1, that at every exposure the map of the opponent plane is
//! one-to-one and keeps orientation (no folds; hue order and chroma order kept), and that
//! brightness rises with exposure. The tests check this at the corners of the box.

use serde::{Deserialize, Serialize};

use crate::film::FilmLayers;
use crate::poly::HuePoly;
use crate::spline::{move_ratios, HueSpline};

/// Fourier order.
pub const HUE_SHAPE_K: usize = 3;
/// Coefficients per band: a0, then (a_k, b_k) for k = 1…K.
pub const HUE_SHAPE_NC: usize = 1 + 2 * HUE_SHAPE_K;
/// Chroma (opponent plane, RGB ratios) where the hue-dependent parts are half on. 0.35
/// (0.15 in 0.14.0): a gentler fade turns less of the hue and chroma jitter of noise near
/// neutral into brightness noise (DECISIONS.md D53).
pub const HUE_SHAPE_C0: f32 = 0.35;
/// The band blend's exponent, 2 / (3 ln 2).
pub const HUE_SHAPE_BLEND_P: f32 = 0.961_796_7;
/// The band blend's centre, in `tsn` (18 % gray).
pub const HUE_SHAPE_MID: f32 = 0.18;

/// Hue Shaping coefficients: `c[band][i]` = (S, H, L) coefficient `i` (a0, a1, b1, a2, b2,
/// a3, b3); band 0 shadows, 1 highlights. Angles in radians, S and L in stops.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HueShape {
    pub c: [[[f32; 3]; HUE_SHAPE_NC]; 2],
    /// Film layers (before OpenDRT's colour work) and polynomials (after the Fourier
    /// curves), fitted together (None: curves only; D57).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<HueLayers>,
    /// The TPS3D part, applied last (D56).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spline: Option<HueSpline>,
}

/// The two parts of Hue Shaping fitted together (D57).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct HueLayers {
    pub film: FilmLayers,
    pub poly: HuePoly,
}

impl Default for HueShape {
    fn default() -> Self {
        HueShape { c: [[[0.0; 3]; HUE_SHAPE_NC]; 2], layers: None, spline: None }
    }
}

/// (min, max) of one coefficient: `f` 0 = S, 1 = H, 2 = L; `i` as in [`HueShape::c`].
///
/// With x = c²/(c² + c0²): w = x, c·w′ = 2x(1 − x) ≤ 1/2, w·c·w′ = 2x²(1 − x) ≤ 0.296.
/// In polar coordinates (c, θ) → (c′, θ′) = (c·2^(a0 + w·S̃), θ + w·H), S̃ = S − a0, at a
/// fixed exposure (fixed t, so fixed blended coefficients, each inside the box):
/// - ∂θ′/∂θ = 1 + w·H′ ≥ 1 − 0.5, as Σ k(|a_k| + |b_k|) ≤ 0.5 for H;
/// - ∂c′/∂c = g·(1 + ln2·c·w′·S̃) ≥ g·(1 − ln2·0.5·0.99) = 0.657g (|S̃| ≤ 0.99 for S);
/// - |∂c′/∂θ · ∂θ′/∂c| = g·ln2·|S′|·|H|·w·c·w′ ≤ g·0.693·1.2·0.85·0.296 = 0.21g
///   (Σ k(|a_k| + |b_k|) ≤ 1.2 for S; |H| ≤ 0.35 + 0.5);
///
/// so the polar Jacobian's determinant is at least (0.657·0.5 − 0.21)g > 0: no fold.
/// Brightness: |L| ≤ 1.95 in each band and t moves at most 1/6 per stop, so
/// ∂log₂(tsn·2^(w²L)) / ∂log₂ tsn ≥ 1 − 3.9/6 > 0.
pub fn coefficient_bounds(f: usize, i: usize) -> (f32, f32) {
    let k = i.div_ceil(2) as f32; // harmonic of coefficient i (0 for a0)
    let m = match (f, i) {
        (0, 0) => 1.5,
        (0, _) => 1.2 / (2.0 * HUE_SHAPE_K as f32 * k),
        (1, 0) => 0.35,
        (1, _) => 0.5 / (2.0 * HUE_SHAPE_K as f32 * k),
        (_, 0) => 0.75,
        _ => 0.2,
    };
    (-m, m)
}

impl HueShape {
    /// (min, max) of every value in [`HueShape::to_vec`] order.
    pub fn bounds() -> Vec<(f32, f32)> {
        let mut b = Vec::with_capacity(6 * HUE_SHAPE_NC);
        for _band in 0..2 {
            for i in 0..HUE_SHAPE_NC {
                for f in 0..3 {
                    b.push(coefficient_bounds(f, i));
                }
            }
        }
        b
    }

    /// Every Fourier coefficient, band by band, coefficient by coefficient, (S, H, L).
    pub fn to_vec(&self) -> Vec<f32> {
        self.c.iter().flatten().flatten().copied().collect()
    }

    pub fn from_vec(v: &[f32]) -> HueShape {
        let mut s = HueShape::default();
        for (d, x) in s.c.iter_mut().flatten().flatten().zip(v) {
            *d = *x;
        }
        s
    }

    /// Every coefficient inside its bounds (and finite), and a valid spline.
    pub fn in_bounds(&self) -> bool {
        self.spline.is_none_or(|s| s.is_valid())
            && self.layers.is_none_or(|l| l.film.is_valid() && l.poly.is_finite())
            && self.to_vec().iter().zip(Self::bounds()).all(|(v, (lo, hi))| v.is_finite() && *v >= lo - 1e-6 && *v <= hi + 1e-6)
    }

    /// The shaping of RGB ratios `r` at norm `tsn` with amount `amt`: (new ratios, factor
    /// on the norm). Mirrored operation for operation by `hue_shape` / `hue_shape_lum` in
    /// the written DCTL.
    pub fn apply(&self, r: [f32; 3], tsn: f32, amt: f32) -> ([f32; 3], f32) {
        let (r, l) = self.before_spline(r, tsn, amt);
        match &self.spline {
            Some(s) => {
                let d = s.shift(r, tsn * l, amt);
                (move_ratios(r, d[0], d[1]), l * d[2].exp2())
            }
            None => (r, l),
        }
    }

    /// The curves, then the polynomials.
    pub fn before_spline(&self, r: [f32; 3], tsn: f32, amt: f32) -> ([f32; 3], f32) {
        let (r, l) = self.curves(r, tsn, amt);
        match &self.layers {
            Some(p) => {
                let d = p.poly.shift(r, tsn * l, amt);
                (move_ratios(r, d[0], d[1]), l * d[2].exp2())
            }
            None => (r, l),
        }
    }

    /// The Fourier curves alone.
    pub fn curves(&self, r: [f32; 3], tsn: f32, amt: f32) -> ([f32; 3], f32) {
        let u = r[0] - r[2];
        let v = r[1] - (r[0] + r[2]) / 2.0;
        let c2 = u * u + v * v;
        if c2 <= 1e-20 {
            return (r, 1.0);
        }
        let c = c2.sqrt();
        let (c1, s1) = (u / c, v / c);
        let (c2h, s2h) = (c1 * c1 - s1 * s1, 2.0 * s1 * c1);
        let (c3h, s3h) = (c2h * c1 - s2h * s1, s2h * c1 + c2h * s1);
        let q = (tsn.max(1e-10) / HUE_SHAPE_MID).powf(HUE_SHAPE_BLEND_P);
        let t = 1.0 - 1.0 / (1.0 + q);
        let basis = [1.0, c1, s1, c2h, s2h, c3h, s3h];
        let mut fs = [0.0f32; 3];
        let mut a0 = 0.0f32;
        for (i, b) in basis.iter().enumerate() {
            for (f, acc) in fs.iter_mut().enumerate() {
                let k = (self.c[0][i][f] * (1.0 - t) + self.c[1][i][f] * t) * amt;
                if i == 0 && f == 0 {
                    a0 = k;
                }
                *acc += k * b;
            }
        }
        let w = c2 / (c2 + HUE_SHAPE_C0 * HUE_SHAPE_C0);
        let gain = (a0 + w * (fs[0] - a0)).exp2();
        let d = w * fs[1];
        let (cd, sd) = (d.cos(), d.sin());
        let u2 = c * gain * (c1 * cd - s1 * sd);
        let v2 = c * gain * (s1 * cd + c1 * sd);
        let lum = (w * w * fs[2]).exp2();
        let m = (r[0] + r[1] + r[2]) / 3.0;
        let g = m + 2.0 * v2 / 3.0;
        let rb = 3.0 * m - g;
        ([(rb + u2) / 2.0, g, (rb - u2) / 2.0], lum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shapes with every coefficient at a bound (pseudo-random corners of the box), plus
    /// half-amount versions: the worst cases the bounds allow.
    fn extremes() -> Vec<HueShape> {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut bit = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed & 1 == 1
        };
        (0..120)
            .map(|_| HueShape::from_vec(&HueShape::bounds().iter().map(|(lo, hi)| if bit() { *lo } else { *hi }).collect::<Vec<_>>()))
            .collect()
    }

    fn ratios(c: f32, th: f32, m: f32) -> [f32; 3] {
        let (u, v) = (c * th.cos(), c * th.sin());
        let g = m + 2.0 * v / 3.0;
        let rb = 3.0 * m - g;
        [(rb + u) / 2.0, g, (rb - u) / 2.0]
    }

    fn uv(r: [f32; 3]) -> (f64, f64) {
        ((r[0] - r[2]) as f64, (r[1] - (r[0] + r[2]) / 2.0) as f64)
    }

    #[test]
    fn vector_round_trip_and_bounds() {
        for s in extremes() {
            assert!(s.in_bounds());
            assert_eq!(HueShape::from_vec(&s.to_vec()), s);
        }
        assert_eq!(HueShape::bounds().len(), 6 * HUE_SHAPE_NC);
        // The blend exponent is 2 / (3 ln 2).
        assert!((HUE_SHAPE_BLEND_P as f64 - 2.0 / (3.0 * std::f64::consts::LN_2)).abs() < 1e-7);
    }

    #[test]
    fn neutrals_and_amount_zero_are_untouched() {
        for s in extremes() {
            for l in [0.0f32, 1e-3, 1.0, 37.0] {
                assert_eq!(s.apply([l, l, l], 0.18, 1.0), ([l, l, l], 1.0));
            }
            let r = ratios(0.4, 1.0, 1.0);
            let (o, k) = s.apply(r, 0.5, 0.0);
            assert!(o.iter().zip(&r).all(|(a, b)| (a - b).abs() < 1e-6) && k == 1.0, "{o:?} {r:?}");
        }
    }

    /// The band blend is ½ + ½·tanh(log2(tsn/0.18)/3).
    #[test]
    fn blend_is_the_tanh_in_stops() {
        let mut s = HueShape::default();
        s.c[1][0][0] = 1.0; // a0 of S in the highlight band only: gain = 2^t
        for stops in [-8.0f32, -3.0, -1.0, 0.0, 0.5, 2.0, 6.0] {
            let tsn = 0.18 * stops.exp2();
            let (o, _) = s.apply(ratios(0.3, 0.7, 1.0), tsn, 1.0);
            let (u, v) = uv(o);
            let t = (u.hypot(v) / 0.3).log2();
            let want = 0.5 + 0.5 * (stops as f64 / 3.0).tanh();
            assert!((t - want).abs() < 2e-5, "{stops}: {t} vs {want}");
        }
    }

    /// The opponent-plane map at fixed exposure never folds: its Jacobian determinant is
    /// positive everywhere (chroma 1e-3…6, every hue, three exposures, amounts 1 and 0.5)
    /// for every extreme coefficient set; hue order and chroma order are kept.
    #[test]
    fn never_folds_and_keeps_hue_and_chroma_order() {
        let n_th = 360;
        for s in extremes() {
            for (tsn, amt) in [(0.01f32, 1.0f32), (0.18, 1.0), (3.0, 1.0), (0.18, 0.5)] {
                for ci in 0..60 {
                    let c = 1e-3 * (6.0f32 / 1e-3).powf(ci as f32 / 59.0);
                    let mut prev: Option<f64> = None;
                    for ti in 0..n_th {
                        let th = -std::f32::consts::PI + std::f32::consts::TAU * ti as f32 / n_th as f32;
                        let h = 1e-3 * c.max(1e-2);
                        let f = |c: f32, th: f32| uv(s.apply(ratios(c, th, 1.0), tsn, amt).0);
                        let (p, pc, pt) = (f(c, th), f(c + h, th), f(c, th + 1e-3));
                        let (dux, duy) = ((pc.0 - p.0) / h as f64, (pc.1 - p.1) / h as f64);
                        let (dtx, dty) = ((pt.0 - p.0) / 1e-3, (pt.1 - p.1) / 1e-3);
                        let det = dux * dty - duy * dtx;
                        assert!(det > 0.0, "c {c} th {th} tsn {tsn}: det {det}");
                        assert!(pc.0.hypot(pc.1) > p.0.hypot(p.1), "chroma reversal at c {c} th {th}");
                        let ang = p.1.atan2(p.0);
                        if let Some(a0) = prev {
                            let d = (ang - a0 + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                            assert!(d > 0.0, "hue order reversed at c {c} th {th}");
                        }
                        prev = Some(ang);
                    }
                }
            }
        }
    }

    /// Brightness keeps rising with exposure: the norm times its factor grows with the
    /// norm for every hue and chroma.
    #[test]
    fn brightness_rises_with_exposure() {
        for s in extremes() {
            for c in [0.05f32, 0.3, 1.5] {
                for ti in 0..72 {
                    let th = std::f32::consts::TAU * ti as f32 / 72.0;
                    let mut last = 0.0f32;
                    for k in 0..=160 {
                        let tsn = 0.18 * 2f32.powf(-10.0 + k as f32 / 8.0);
                        let out = tsn * s.apply(ratios(c, th, 1.0), tsn, 1.0).1;
                        assert!(out > last, "c {c} th {th} tsn {tsn}");
                        last = out;
                    }
                }
            }
        }
    }

    /// Smooth through neutral: as chroma → 0 the map tends to the uniform scale 2^a0 from
    /// every direction (no crease at gray).
    #[test]
    fn smooth_through_neutral() {
        for s in extremes() {
            let a0 = s.c[0][0][0] * 0.5 + s.c[1][0][0] * 0.5; // t = 0.5 at tsn = 0.18
            for ti in 0..36 {
                let th = std::f32::consts::TAU * ti as f32 / 36.0;
                let c = 1e-3f32;
                let (u, v) = uv(s.apply(ratios(c, th, 1.0), 0.18, 1.0).0);
                let gain = u.hypot(v) / c as f64;
                assert!((gain - (a0 as f64).exp2()).abs() < 2e-3, "{gain} vs {}", (a0 as f64).exp2());
            }
        }
    }

    /// The multiple-angle harmonics equal cos kθ, sin kθ.
    #[test]
    fn harmonics_match_trig() {
        for i in 0..HUE_SHAPE_NC {
            let mut s = HueShape::default();
            let f = 1; // H: rotation w·H(θ), read back from the angle
            s.c[0][i][f] = 0.05;
            s.c[1][i][f] = 0.05;
            for ti in 0..24 {
                let th = std::f32::consts::TAU * ti as f32 / 24.0 - 3.0;
                let c = 3.0f32; // w ≈ 0.9975
                let (u, v) = uv(s.apply(ratios(c, th, 1.0), 0.18, 1.0).0);
                let k = i.div_ceil(2) as f32;
                let basis = if i == 0 { 1.0 } else if i % 2 == 1 { (k * th).cos() } else { (k * th).sin() };
                let w = c * c / (c * c + HUE_SHAPE_C0 * HUE_SHAPE_C0);
                let d = ((v.atan2(u) - th as f64) + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                assert!((d - (w * 0.05 * basis) as f64).abs() < 1e-5, "i {i} th {th}: {d}");
            }
        }
    }
}
