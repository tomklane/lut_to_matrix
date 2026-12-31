//! What a LUT's look should give under another tonescale (DECISIONS.md D69).
//!
//! A LUT is only ever seen with its own tone curve, so a fit to it alone leaves open what its
//! preset does when the DCTL's Tonescale Preset menu swaps the curve: LUTs that nearly match
//! can get presets that part ways there. This module fills the gap from the LUT itself. A
//! tonescale shows middle gray, say, at some brightness; the LUT shows gray at that brightness
//! at some other exposure. A colour then takes the hue and saturation the LUT gives it at that
//! other exposure. So a colour's look follows how bright it is shown, as it does in the LUT;
//! grays are exactly the new tonescale's, and with the LUT's own curve nothing changes.

use lutmatrix_opendrt::{Config, OpenDrt};

use crate::math::{whites, Vec3};
use crate::opendrt_match::{code_nits, to_di};
use crate::spaces::{gamuts, OutputSpace};

/// Exposures of the curves, stops from middle gray: −12…+12 in 1⁄16 stops.
const STEPS: i32 = 12 * 16;

fn exposures() -> impl Iterator<Item = f64> {
    (-STEPS..=STEPS).map(|i| i as f64 / 16.0)
}

fn gray(stops: f64) -> Vec3 {
    whites::D65.to_xyz() * (0.18 * stops.exp2())
}

/// Displayed luminance of grays by exposure: (stops, cd/m²), never falling.
pub(crate) struct ToneCurve(Vec<(f64, f64)>);

impl ToneCurve {
    /// `nits` gives the luminance of a gray (scene XYZ), or None outside its range.
    pub(crate) fn new(nits: impl Fn(&Vec3) -> Option<f64>) -> ToneCurve {
        let mut top = 0f64;
        ToneCurve(
            exposures()
                .filter_map(|s| {
                    top = top.max(nits(&gray(s))?);
                    Some((s, top))
                })
                .collect(),
        )
    }

    pub(crate) fn of(cfg: &Config, output: &OutputSpace) -> ToneCurve {
        let d = OpenDrt::new(cfg);
        ToneCurve::new(|x| Some(code_nits(output, d.apply(to_di(x)))))
    }

    /// The points at whole ¼ stops within ±`limit`.
    pub(crate) fn quarters(&self, limit: f64) -> Vec<(f64, f64)> {
        self.0.iter().filter(|p| p.0.abs() <= limit && (4.0 * p.0).fract() == 0.0).copied().collect()
    }

    fn at(&self, stops: f64) -> f64 {
        let c = &self.0;
        let i = c.partition_point(|p| p.0 < stops).clamp(1, c.len() - 1);
        let (a, b) = (c[i - 1], c[i]);
        a.1 + (b.1 - a.1) * ((stops - a.0) / (b.0 - a.0)).clamp(0.0, 1.0)
    }

    /// The exposure shown at `nits`; the nearest end if none is.
    fn stops_at(&self, nits: f64) -> f64 {
        let c = &self.0;
        let i = c.partition_point(|p| p.1 < nits);
        if i == 0 {
            // The brightest of the grays shown as black.
            return c[c.partition_point(|p| p.1 <= c[0].1).saturating_sub(1)].0;
        }
        if i == c.len() {
            // The darkest of those shown as white.
            return c[c.partition_point(|p| p.1 < c[i - 1].1)].0;
        }
        let (a, b) = (c[i - 1], c[i]);
        a.0 + (b.0 - a.0) * (nits - a.1) / (b.1 - a.1)
    }
}

/// How bright a tonescale takes a colour (scene XYZ) to be, in stops from middle gray:
/// OpenDRT's norm, with the rendering space of its Standard look.
fn level(xyz: &Vec3) -> f64 {
    let rgb = gamuts::P3_D65.xyz_to_rgb() * xyz;
    let l = rgb.dot(&Vec3::new(0.25, 0.2, 0.55));
    let v = rgb.map(|c| 0.35 * l + 0.65 * c);
    ((v.norm() / 3f64.sqrt()).max(1e-9) / 0.18).log2()
}

/// The colour the LUT `lut` (scene XYZ → displayed XYZ, None outside its input range) with
/// gray curve `own` should show for `xyz` under the tonescale `new`.
pub(crate) fn carried(lut: impl Fn(&Vec3) -> Option<Vec3>, own: &ToneCurve, new: &ToneCurve, xyz: &Vec3) -> Option<Vec3> {
    if own.0.len() < 2 {
        return None;
    }
    let s = level(xyz);
    let nits = new.at(s);
    let to = own.stops_at(nits);
    let shown = lut(&(xyz * (to - s).exp2()))?;
    // Beyond the LUT's black or white, the rest is brightness only.
    let there = own.at(to);
    Some(if there > 1e-9 { shown * (nits / there) } else { shown })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spaces::{DisplayGamut, DisplayTransfer};
    use lutmatrix_opendrt::Presets;

    #[test]
    fn carries_colour_by_brightness() {
        let out = OutputSpace::new(DisplayGamut::Rec709, DisplayTransfer::Gamma { gamma: 2.4 });
        let cfg = |tonescale| Config::from_presets(&Presets { tonescale, ..Presets::default() }).unwrap();
        let shown = |d: &OpenDrt, x: &Vec3| {
            let o = d.apply(to_di(x));
            out.rgb_to_xyz() * out.decode(&Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64))
        };
        let lut = OpenDrt::new(&cfg(0));
        let (own, umbra) = (ToneCurve::of(&cfg(0), &out), ToneCurve::of(&cfg(9), &out));
        let seen = |x: &Vec3| Some(shown(&lut, x));
        for s in [-4.0, -1.5, 0.0, 1.0, 3.0] {
            // Its own tonescale changes nothing.
            let c = gray(s).component_mul(&Vec3::new(1.1, 1.0, 0.7));
            let same = carried(seen, &own, &own, &c).unwrap();
            assert!((same - shown(&lut, &c)).norm() < 0.02 * same.y, "{s}: {same}");
            // Grays are the new tonescale's.
            let g = carried(seen, &own, &umbra, &gray(s)).unwrap();
            let want = shown(&OpenDrt::new(&cfg(9)), &gray(s));
            assert!((g.y / want.y - 1.0).abs() < 0.02, "{s}: {} vs {}", g.y, want.y);
        }
    }

    #[test]
    fn curves_invert() {
        let c = ToneCurve::new(|x| (x.y < 3.0).then_some((100.0 * x.y).clamp(0.5, 100.0)));
        for s in [-4.0, -1.03, 0.0, 1.7] {
            assert!((c.stops_at(c.at(s)) - s).abs() < 1e-6, "{s}");
        }
        // Black and white: the gray next to the slope.
        assert!((c.at(c.stops_at(0.0)) - 0.5).abs() < 0.05);
        assert!((c.at(c.stops_at(500.0)) - 100.0).abs() < 1e-9);
    }
}
