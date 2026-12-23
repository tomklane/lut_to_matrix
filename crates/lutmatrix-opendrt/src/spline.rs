//! Hue Shaping's second part (not in stock OpenDRT; DECISIONS.md D56): a thin-plate spline
//! ("TPS3D") on the colours Hue Shaping's Fourier curves leave, so a LUT Match preset can
//! follow hue warping that changes with exposure and saturation.
//!
//! Like the Fourier part it works on OpenDRT's RGB ratios and tonescale norm, so the
//! tonescale, purity limits and path to white act on its result. Coordinates: the opponent
//! plane `x = u/R`, `y = v/R` (u = r − b, v = g − (r + b)/2; R the preset's radius) and
//! scene level `s = ¼·log2(tsn/0.18)`, held beyond ±9 stops. The shift
//! `(Δu, Δv, Δlog2 tsn)` is
//!
//! `A·(x, y) + Σ w_i·(φ(|p − c_i|) − φ(|p₀ − c_i|))`, p₀ = (0, 0, s),
//!
//! so neutrals never move, at any level. φ(r) = √(r² + 0.2²) is the 3D thin-plate kernel
//! φ(r) = r rounded at its tip: the plain kernel has a crease at every control point.
//! The control points are the same for every preset; weights are stored as 15-bit steps of
//! a per-output scale, which is how the DCTL's tables hold them, so app and DCTL agree
//! exactly and many presets fit in a DCTL's constant memory.

// Small fixed-size matrix code reads best with indices; max/min mirror the DCTL (NaN too).
#![allow(clippy::needless_range_loop, clippy::manual_clamp)]

use serde::{Deserialize, Serialize};

use crate::shape::HUE_SHAPE_MID;
pub use crate::spline_centres::HUE_SPLINE_CENTRES;

/// Control points.
pub const HUE_SPLINE_N: usize = 128;
/// Coordinate units per stop.
pub const HUE_SPLINE_PER_STOP: f32 = 0.25;
/// Scene level is held beyond this many stops from 18 % gray.
pub const HUE_SPLINE_STOPS: f32 = 9.0;
/// Kernel rounding, squared.
pub const HUE_SPLINE_E2: f32 = 0.04;
/// Weights are −16383…16383 steps of the scale.
pub const HUE_SPLINE_STEPS: i16 = 16383;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HueSpline {
    /// Opponent-plane chroma of 1 coordinate unit.
    pub radius: f32,
    /// Shift (Δu, Δv, Δlog2 tsn) per unit of x, and of y.
    pub affine: [[f32; 3]; 2],
    /// One weight step, per output.
    pub step: [f32; 3],
    #[serde(with = "weights")]
    pub w: [[i16; 3]; HUE_SPLINE_N],
}

mod weights {
    use super::HUE_SPLINE_N;
    use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(w: &[[i16; 3]; HUE_SPLINE_N], s: S) -> Result<S::Ok, S::Error> {
        w.as_slice().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[[i16; 3]; HUE_SPLINE_N], D::Error> {
        let v = Vec::<[i16; 3]>::deserialize(d)?;
        v.try_into().map_err(|v: Vec<_>| D::Error::custom(format!("{} spline weights, expected {HUE_SPLINE_N}", v.len())))
    }
}

impl HueSpline {
    /// From real-valued weights (rounded to steps).
    pub fn new(radius: f32, affine: [[f32; 3]; 2], weights: &[[f64; 3]; HUE_SPLINE_N]) -> HueSpline {
        let mut step = [0f32; 3];
        let mut w = [[0i16; 3]; HUE_SPLINE_N];
        for k in 0..3 {
            let m = weights.iter().fold(0f64, |m, x| m.max(x[k].abs()));
            if m > 0.0 {
                step[k] = (m / HUE_SPLINE_STEPS as f64) as f32;
                for (q, x) in w.iter_mut().zip(weights) {
                    q[k] = (x[k] / step[k] as f64).round().clamp(-(HUE_SPLINE_STEPS as f64), HUE_SPLINE_STEPS as f64) as i16;
                }
            }
        }
        HueSpline { radius, affine, step, w }
    }

    /// The same shift times `k`.
    pub fn scaled(&self, k: f32) -> HueSpline {
        HueSpline { affine: self.affine.map(|a| a.map(|v| v * k)), step: self.step.map(|v| v * k), ..*self }
    }

    pub fn is_valid(&self) -> bool {
        self.radius.is_finite()
            && self.radius > 0.0
            && self.affine.iter().flatten().chain(&self.step).all(|v| v.is_finite())
            && self.w.iter().flatten().all(|v| v.unsigned_abs() <= HUE_SPLINE_STEPS as u16)
    }

    /// The shift (Δu, Δv, Δlog2 tsn) at RGB ratios `r` and norm `tsn`. Mirrored operation
    /// for operation by `hue_spline` in the written DCTL.
    pub fn shift(&self, r: [f32; 3], tsn: f32, amt: f32) -> [f32; 3] {
        let x = (r[0] - r[2]) / self.radius;
        let y = (r[1] - (r[0] + r[2]) / 2.0) / self.radius;
        let s = HUE_SPLINE_PER_STOP * (tsn.max(1e-10) / HUE_SHAPE_MID).log2().max(-HUE_SPLINE_STOPS).min(HUE_SPLINE_STOPS);
        let mut f = [0f32; 3];
        for (c, w) in HUE_SPLINE_CENTRES.iter().zip(&self.w) {
            let (dx, dy, ds) = (x - c[0], y - c[1], s - c[2]);
            let z = ds * ds + HUE_SPLINE_E2;
            let p = (dx * dx + dy * dy + z).sqrt() - (c[0] * c[0] + c[1] * c[1] + z).sqrt();
            for (f, w) in f.iter_mut().zip(w) {
                *f += *w as f32 * p;
            }
        }
        std::array::from_fn(|k| (self.affine[0][k] * x + self.affine[1][k] * y + self.step[k] * f[k]) * amt)
    }
}

/// RGB ratios `r` with the opponent coordinates moved by (du, dv), the mean kept.
pub fn move_ratios(r: [f32; 3], du: f32, dv: f32) -> [f32; 3] {
    let u = r[0] - r[2] + du;
    let v = r[1] - (r[0] + r[2]) / 2.0 + dv;
    let m = (r[0] + r[1] + r[2]) / 3.0;
    let g = m + 2.0 * v / 3.0;
    let rb = 3.0 * m - g;
    [(rb + u) / 2.0, g, (rb - u) / 2.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spline() -> HueSpline {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let w: [[f64; 3]; HUE_SPLINE_N] = std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % 2001) as f64 / 1e5 - 0.01
            })
        });
        HueSpline::new(1.2, [[0.05, -0.02, 0.01], [0.03, 0.04, -0.02]], &w)
    }

    #[test]
    fn neutrals_never_move() {
        let s = spline();
        for l in [1e-6f32, 0.01, 0.18, 3.0, 80.0] {
            assert_eq!(s.shift([1.0; 3], l, 1.0), [0.0; 3]);
        }
    }

    #[test]
    fn weights_round_trip_through_steps_and_json() {
        let s = spline();
        assert!(s.is_valid());
        assert!(s.w.iter().any(|w| w[0].abs() == HUE_SPLINE_STEPS), "the largest weight uses the full range");
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<HueSpline>(&j).unwrap(), s);
        assert!(serde_json::from_str::<HueSpline>(&j.replace("\"w\":[[", "\"w\":[[1,1,1],[")).is_err(), "129 weights");
    }

    #[test]
    fn amount_and_scale_are_linear() {
        let s = spline();
        let r = [1.5f32, 0.8, 0.3];
        let (a, b, c) = (s.shift(r, 0.4, 1.0), s.shift(r, 0.4, 0.5), s.scaled(0.5).shift(r, 0.4, 1.0));
        for k in 0..3 {
            assert!((a[k] * 0.5 - b[k]).abs() < 1e-6 && (b[k] - c[k]).abs() < 1e-6);
            assert!(a[k].abs() > 1e-4);
        }
    }

    #[test]
    fn move_keeps_the_mean() {
        let o = move_ratios([1.2, 0.9, 0.4], 0.1, -0.2);
        assert!((o.iter().sum::<f32>() - 2.5).abs() < 1e-6);
        assert!((o[0] - o[2] - 0.9).abs() < 1e-6);
    }

    #[test]
    fn centres_are_spread_out() {
        for (i, a) in HUE_SPLINE_CENTRES.iter().enumerate() {
            assert!(a[0].hypot(a[1]) <= 1.001 && a[2].abs() <= HUE_SPLINE_STOPS * HUE_SPLINE_PER_STOP);
            for b in &HUE_SPLINE_CENTRES[..i] {
                let d = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
                assert!(d > 0.1, "{a:?} {b:?}");
            }
        }
    }
}
