//! A LUT's gray axis: the display colour of scene neutrals at each exposure, and how far
//! it is from D65 (DECISIONS.md D33, D50).
//!
//! OpenDRT renders scene neutrals as D65 at every level unless Creative White or Tone
//! Tint says otherwise, while film-print LUTs often tint them, and differently in
//! shadows, mid-tones and highlights. The OpenDRT match measures the tint here and
//! carries it as a Tone Tint (D50); the LUT itself is matched as it is.

use serde::{Deserialize, Serialize};

use crate::difference::xyz_to_lab;
use crate::lut::{Interpolation, Transform};
use crate::math::{whites, Vec3};
use crate::spaces::{InputSpace, OutputSpace};

/// The LUT's output for scene gray at one exposure.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct GrayPoint {
    /// Exposure, stops relative to 18% gray.
    pub stops: f64,
    /// Output luminance, cd/m².
    pub nits: f64,
    /// CIELAB of the output (white = D65 at the display peak).
    pub l: f64,
    pub a: f64,
    pub b: f64,
    /// u′v′ distance from D65 (0.004 is about a just-noticeable cast at mid-tones).
    pub duv: f64,
}

impl GrayPoint {
    pub fn new(stops: f64, xyz: &Vec3, output: &OutputSpace) -> GrayPoint {
        let d65 = whites::D65.to_xyz();
        let (wu, wv) = uv(&d65);
        let (u, v) = uv(xyz);
        let lab = xyz_to_lab(xyz, &(d65 * output.peak_nits()));
        GrayPoint { stops, nits: xyz.y, l: lab.x, a: lab.y, b: lab.z, duv: (u - wu).hypot(v - wv) }
    }

    /// The direction of the cast, in words ("yellow-green"); "neutral" below 0.0015 Δu′v′.
    pub fn cast(&self) -> &'static str {
        if self.duv < 0.0015 {
            return "neutral";
        }
        let h = self.b.atan2(self.a).to_degrees().rem_euclid(360.0);
        match h {
            h if (20.0..70.0).contains(&h) => "red-orange",
            h if (70.0..105.0).contains(&h) => "yellow",
            h if (105.0..150.0).contains(&h) => "yellow-green",
            h if (150.0..200.0).contains(&h) => "green",
            h if (200.0..250.0).contains(&h) => "cyan",
            h if (250.0..300.0).contains(&h) => "blue",
            h if (300.0..340.0).contains(&h) => "magenta",
            _ => "red-magenta",
        }
    }
}

/// Levels darker than this (L*) are not counted as a visible cast.
pub const VISIBLE_L: f64 = 10.0;
/// A cast this large (Δu′v′) at L* ≥ [`VISIBLE_L`] is reported.
pub const VISIBLE_DUV: f64 = 0.005;

fn uv(x: &Vec3) -> (f64, f64) {
    let d = x.x + 15.0 * x.y + 3.0 * x.z;
    (4.0 * x.x / d, 9.0 * x.y / d)
}

/// The measured gray axis of a LUT.
#[derive(Debug, Clone)]
pub struct GrayAxis {
    /// −10…+10 stops in ¼ stops, samples inside the LUT's input range only.
    pub points: Vec<GrayPoint>,
    /// (stops, absolute XYZ in cd/m²) of every point whose channels are all below the
    /// display's peak (a clipped channel would misstate the tint).
    unclipped: Vec<(f64, Vec3)>,
}

impl GrayAxis {
    pub fn measure(lut: &dyn Transform, input: &InputSpace, output: &OutputSpace, interp: Interpolation) -> GrayAxis {
        let d65 = whites::D65.to_xyz();
        let to_cam = input.xyz_d65_to_rgb();
        let disp = output.rgb_to_xyz();
        let peak = output.peak_nits();
        let mut points = Vec::new();
        let mut unclipped = Vec::new();
        for k in 0..=80 {
            let stops = -10.0 + 0.25 * k as f64;
            let code = input.encode(&(to_cam * (d65 * (0.18 * 2f64.powf(stops)))));
            if !lut.in_domain_rgb(&code) {
                continue;
            }
            let lin = output.decode(&lut.apply_rgb(&code, interp));
            let xyz = disp * lin;
            if !xyz.iter().all(|v| v.is_finite()) || xyz.y <= 1e-9 {
                continue;
            }
            points.push(GrayPoint::new(stops, &xyz, output));
            if lin.max() < 0.995 * peak && lin.min() > 0.0 {
                unclipped.push((stops, xyz));
            }
        }
        GrayAxis { points, unclipped }
    }

    /// The largest visible cast (L* ≥ [`VISIBLE_L`]) at whole stops, as reported.
    pub fn worst(&self) -> Option<GrayPoint> {
        self.whole_stops().into_iter().filter(|p| p.l >= VISIBLE_L).max_by(|a, b| a.duv.total_cmp(&b.duv))
    }

    /// The points at whole stops (for reports).
    pub fn whole_stops(&self) -> Vec<GrayPoint> {
        self.points.iter().filter(|p| p.stops.fract() == 0.0).copied().collect()
    }

    /// (stops, absolute XYZ) of the points that measure the tint (no clipped channel).
    pub fn tint_points(&self) -> &[(f64, Vec3)] {
        &self.unclipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lut::FnTransform;
    use crate::spaces::{CameraSpaceId, DisplayGamut, DisplayTransfer};

    fn rec709() -> OutputSpace {
        OutputSpace::new(DisplayGamut::Rec709, DisplayTransfer::Gamma { gamma: 2.4 })
    }

    /// A LUT from DWG/DI: a neutral tone curve with a display-RGB tint that depends on
    /// level (`tint(y)` multiplies R and divides B).
    fn tinted(tint: impl Fn(f64) -> f64 + Sync) -> impl Transform {
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let out = rec709();
        let to_disp = out.xyz_to_rgb() * input.rgb_to_xyz_d65();
        FnTransform(move |c: &Vec3| {
            let lin = to_disp * input.decode(c);
            let y = lin.map(|v| (v.max(0.0) / (v.max(0.0) + 0.6)).min(1.0));
            let t = tint(y.y);
            out.encode(&(Vec3::new(y.x * t, y.y, y.z / t) * out.peak_nits()).map(|v| v.min(out.peak_nits())))
        })
    }

    fn input() -> InputSpace {
        InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg)
    }

    #[test]
    fn measures_a_level_dependent_cast() {
        let ax = GrayAxis::measure(&tinted(|_| 1.0), &input(), &rec709(), Interpolation::Tetrahedral);
        assert!(ax.worst().unwrap().duv < 1e-6, "{:?}", ax.worst());
        let ax = GrayAxis::measure(&tinted(|y| 1.0 + 0.08 * y), &input(), &rec709(), Interpolation::Tetrahedral);
        assert!(ax.worst().unwrap().duv > VISIBLE_DUV, "{:?}", ax.worst());
        assert_eq!(ax.worst().unwrap().cast(), "yellow", "more red, less blue");
        // The clipped top is left out of the tint points.
        assert!(!ax.tint_points().is_empty() && ax.tint_points().len() < ax.points.len());
        assert!(ax.tint_points().iter().all(|(_, x)| x.y < rec709().peak_nits()));
    }
}
