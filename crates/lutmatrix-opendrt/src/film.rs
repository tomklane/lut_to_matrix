//! Film layers (not in stock OpenDRT; DECISIONS.md D57): how a print film twists hues,
//! differently in shadows and highlights. Hue Shaping's first part, applied to the
//! scene-linear picture before OpenDRT's own colour work.
//!
//! Each layer is `x → a·sinh(M·asinh(x/a))` on DaVinci Wide Gamut channels: the channels
//! are mixed in a scale that is linear well below `a` and logarithmic above it, as dye
//! layers mix. The rows of M sum to 1.
//!
//! Neither step can go wrong, whatever the numbers:
//! - the rows summing to 1 keeps neutrals (equal channels stay equal and unchanged), so the
//!   tonescale and tints don't move;
//! - asinh, a matrix with positive determinant and sinh are each one-to-one and keep
//!   orientation, so a layer can't fold colours ([`FilmLayers::is_valid`] checks the
//!   determinant, at every amount).

use serde::{Deserialize, Serialize};

/// P3-D65 → DaVinci Wide Gamut, linear: the inverse of OpenDRT's own
/// `matrix_xyz_to_p3d65 · matrix_davinciwg_to_xyz`.
pub const P3D65_TO_DWG: [[f32; 3]; 3] =
    [[0.673_517_2, 0.201_591_53, 0.124_891_23], [0.060_329_06, 0.750_034_2, 0.189_636_73], [0.056_543_8, 0.127_074_17, 0.816_382_05]];
/// DaVinci Wide Gamut → P3-D65, linear (OpenDRT's `matrix_xyz_to_p3d65 · matrix_davinciwg_to_xyz`).
pub const DWG_TO_P3D65: [[f32; 3]; 3] =
    [[1.531_543_7, -0.387_184_97, -0.144_358_75], [-0.100_317_664, 1.413_254_7, -0.312_937_08], [-0.090_461_954, -0.193_163_57, 1.283_625_5]];

/// Layers.
pub const FILM_LAYERS: usize = 2;
/// Smallest determinant of a layer's matrix.
pub const FILM_MIN_DET: f64 = 0.05;
/// `asinh`, `sinh` below these use their series: the closed forms lose digits near 0.
pub(crate) const ASINH_SERIES: f32 = 0.25;
pub(crate) const SINH_SERIES: f32 = 0.5;
/// The mixed values are held inside ±this (sinh of it is about 5·10¹²).
pub(crate) const FILM_HOLD: f32 = 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FilmLayers {
    /// Where each layer turns from linear to logarithmic, scene-linear.
    pub a: [f32; FILM_LAYERS],
    /// Off-diagonals of each layer's matrix: red←green, red←blue, green←red, green←blue,
    /// blue←red, blue←green. The diagonal makes each row sum to 1.
    pub m: [[f32; 6]; FILM_LAYERS],
}

impl Default for FilmLayers {
    fn default() -> Self {
        FilmLayers { a: [0.045, 0.72], m: [[0.0; 6]; FILM_LAYERS] }
    }
}

pub(crate) fn asinh(x: f32) -> f32 {
    let u = x.max(-x);
    if u < ASINH_SERIES {
        let s = x * x;
        return x * (1.0 + s * (-0.166_666_67 + s * (0.075 + s * (-0.044_642_86 + s * 0.030_381_944))));
    }
    let r = (u + (u * u + 1.0).sqrt()).ln();
    if x < 0.0 { -r } else { r }
}

pub(crate) fn sinh(y: f32) -> f32 {
    let u = y.max(-y);
    if u < SINH_SERIES {
        let s = y * y;
        return y * (1.0 + s * (0.166_666_67 + s * (0.008_333_334 + s * 0.000_198_412_7)));
    }
    let e = y.exp();
    0.5 * (e - 1.0 / e)
}

fn mul(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

impl FilmLayers {
    /// The layers on linear P3-D65 `rgb`, the matrices' departure from identity times
    /// `amt`. Mirrored operation for operation by `film_layers` in the written DCTL.
    // max then min, as the DCTL: also defined for NaN.
    #[allow(clippy::manual_clamp)]
    pub fn apply(&self, rgb: [f32; 3], amt: f32) -> [f32; 3] {
        let mut d = mul(&P3D65_TO_DWG, rgb);
        for (a, m) in self.a.iter().zip(&self.m) {
            let (x, y, z) = (asinh(d[0] / a), asinh(d[1] / a), asinh(d[2] / a));
            let hold = |v: f32| v.max(-FILM_HOLD).min(FILM_HOLD);
            // x + o₁(y − x) + o₂(z − x): exact for equal channels.
            d = [
                a * sinh(hold(x + amt * (m[0] * (y - x) + m[1] * (z - x)))),
                a * sinh(hold(y + amt * (m[2] * (x - y) + m[3] * (z - y)))),
                a * sinh(hold(z + amt * (m[4] * (x - z) + m[5] * (y - z)))),
            ];
        }
        mul(&DWG_TO_P3D65, d)
    }

    /// The smallest determinant of a layer's matrix over every amount from 0 to 1.
    pub fn min_det(&self) -> f64 {
        self.m.iter().map(|m| layer_min_det(&m.map(|v| v as f64))).fold(f64::INFINITY, f64::min)
    }

    /// One-to-one at every amount, and finite.
    pub fn is_valid(&self) -> bool {
        self.a.iter().all(|a| a.is_finite() && *a > 0.0) && self.m.iter().flatten().all(|v| v.is_finite()) && self.min_det() >= FILM_MIN_DET * 0.999
    }
}

/// min over t ∈ [0, 1] of det(I + t·N), N the off-diagonals with each row summing to 0.
pub fn layer_min_det(o: &[f64; 6]) -> f64 {
    let n = [[-o[0] - o[1], o[0], o[1]], [o[2], -o[2] - o[3], o[3]], [o[4], o[5], -o[4] - o[5]]];
    let minor = |i: usize, j: usize| n[i][i] * n[j][j] - n[i][j] * n[j][i];
    // N's rows sum to 0, so det N = 0 and the determinant is quadratic in t.
    let (b, c) = (n[0][0] + n[1][1] + n[2][2], minor(0, 1) + minor(0, 2) + minor(1, 2));
    crate::poly::cubic_min(b, c, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers() -> FilmLayers {
        FilmLayers { a: [0.146, 12.3], m: [[0.43, 0.06, 0.23, 0.11, 0.21, 0.37], [-0.22, 0.0, -0.12, -0.03, -0.12, -0.08]] }
    }

    #[test]
    fn asinh_and_sinh_are_accurate_and_inverse() {
        for k in 0..400 {
            let x = 10f32.powf(-6.0 + k as f32 * 0.03);
            for x in [x, -x] {
                let want = (x as f64).asinh();
                assert!(((asinh(x) as f64 - want) / want).abs() < 5e-7, "asinh {x}: {} vs {want}", asinh(x));
                let y = x.clamp(-20.0, 20.0);
                let want = (y as f64).sinh();
                assert!(((sinh(y) as f64 - want) / want).abs() < 3e-6, "sinh {y}: {} vs {want}", sinh(y));
            }
        }
    }

    #[test]
    fn neutrals_and_amount_zero_pass_through() {
        for l in [1e-5f32, 0.002, 0.18, 1.0, 40.0] {
            let o = layers().apply([l; 3], 1.0);
            assert!(o.iter().all(|v| ((v - l) / l).abs() < 2e-6), "{l}: {o:?}");
            let c = [l, 0.3 * l, 0.6 * l];
            let o = layers().apply(c, 0.0);
            assert!(o.iter().zip(&c).all(|(a, b)| ((a - b) / l).abs() < 3e-6), "{c:?}: {o:?}");
        }
    }

    #[test]
    fn matrices_are_each_others_inverse() {
        for (i, v) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0f32]].into_iter().enumerate() {
            let o = mul(&DWG_TO_P3D65, mul(&P3D65_TO_DWG, v));
            assert!((0..3).all(|k| (o[k] - v[k]).abs() < 3e-7), "{i}: {o:?}");
        }
    }

    /// The determinant bound is the smallest over amounts, and folding matrices are refused.
    #[test]
    fn determinant_over_amounts() {
        let det = |o: &[f64; 6], t: f64| {
            let m = [[1.0 - t * (o[0] + o[1]), t * o[0], t * o[1]], [t * o[2], 1.0 - t * (o[2] + o[3]), t * o[3]], [t * o[4], t * o[5], 1.0 - t * (o[4] + o[5])]];
            m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
        };
        for o in [[0.43, 0.06, 0.23, 0.11, 0.21, 0.37], [0.6, 0.5, 0.4, 0.5, 0.3, 0.6], [-0.2, 0.1, -0.1, 0.3, 0.0, 0.2]] {
            let want = (0..=1000).map(|k| det(&o, k as f64 / 1000.0)).fold(f64::INFINITY, f64::min);
            assert!((layer_min_det(&o) - want).abs() < 1e-5, "{o:?}: {} vs {want}", layer_min_det(&o));
        }
        assert!(layers().is_valid());
        let bad = FilmLayers { m: [[0.9, 0.0, 0.9, 0.0, 0.0, 0.0], [0.0; 6]], ..layers() };
        assert!(!bad.is_valid(), "{}", bad.min_det());
    }
}
