//! Another tonescale on a look, without touching its colour (added; not in stock OpenDRT,
//! DECISIONS.md D72).
//!
//! OpenDRT's saturation follows its tonescale, so a look fitted with one tonescale changes
//! colour with another. A LUT Match look therefore always runs with its own. To show it with
//! tonescale T, each pixel is first moved to the exposure at which the look's own tonescale L
//! gives the brightness T gives here. For a pixel at level n that is the level
//! `q = L⁻¹(T(n + Offset of T))`. Grays then land exactly on T, and a colour is what the look
//! makes of it at that brightness.
//!
//! OpenDRT's Offset is neutral light added to the scene; it takes saturation out of the shadows,
//! which is part of the look. So q is made of colour and neutral light as the look has them:
//! `rgb · (q − o)/n + o`, with o the look's Offset (which the look itself adds). Only where T's
//! black isn't the look's does o differ: black is neutral light all of it (o = q₀, the q of
//! black), so noise in a black that T lifts isn't turned into colour, and from there o goes
//! smoothly to the look's.
//!
//! No folds: q only rises with n (both curves do), and so does its coloured part q − o, so no two
//! colours meet. No falling brightness: o rises too, or falls by at most a tenth of q's rise
//! ([`FALL`]), less than any channel of a colour in P3 gains, since the rendering space's
//! saturation (−35% for the Standard look) mixes some of every channel into each.
//!
//! Towards the peak, where the two curves end at different exposures, the brightness looked up
//! bends smoothly to stay under it, and the rest is put back at the end.

use serde::{Deserialize, Serialize};

use crate::params::{Config, LookParams, ToneParams};
use crate::transform::{compress_hyperbolic_power, compress_toe_cubic, compress_toe_quadratic, contrast_high, contrast_high_inv, on};

/// A tonescale with the middle gray it puts on the display.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tonescale {
    pub tone: ToneParams,
    /// Display Grey Luminance times the preset's scale, nits.
    pub grey_nits: f32,
}

impl Tonescale {
    pub fn of_look(look: &LookParams, grey_nits: f32) -> Tonescale {
        Tonescale { tone: ToneParams::from_look(look), grey_nits }
    }
}

/// A tonescale's curve for grays, with its constants ("Tonescale Constraint Calculations").
#[derive(Debug, Clone, Copy)]
pub(crate) struct Curve {
    t: ToneParams,
    x0: f32,
    /// (s, p, m2), as `ts_constants` in the DCTL.
    s: f32,
    p: f32,
    m2: f32,
    /// Scene-linear scale at 100 nits, for the level Tone Tint works on.
    s_lp100: f32,
    /// The display's peak (`ts_y1`).
    y1: f32,
}

/// Weights and strength of the rendering space the level is taken in: the Standard look's.
const LEVEL_W: [f32; 3] = [0.25, 0.2, 0.55];
const LEVEL_SA: f32 = 0.35;

impl Curve {
    pub(crate) fn new(t: &Tonescale, cfg: &Config) -> Curve {
        let (tone, lg) = (t.tone, t.grey_nits);
        let y1 = cfg.peak_nits / 100.0;
        let x1 = 2.0f32.powf(6.0 * tone.tn_sh + 4.0);
        let x0 = 0.18 + tone.tn_off;
        let y0 = lg / 100.0 * (1.0 + cfg.hdr_grey_boost * y1.log2());
        let s0 = compress_toe_quadratic(y0, tone.tn_toe, true);
        let p = tone.tn_con / (1.0 + cfg.surround as f32 * 0.05);
        let s10 = x0 * (s0.powf(-1.0 / tone.tn_con) - 1.0);
        let m1 = y1 / (x1 / (x1 + s10)).powf(tone.tn_con);
        let m2 = compress_toe_quadratic(m1, tone.tn_toe, true);
        let s = x0 * ((s0 / m2).powf(-1.0 / tone.tn_con) - 1.0);
        let s_lp100 = x0 * ((lg / 100.0).powf(-1.0 / tone.tn_con) - 1.0);
        Curve { t: tone, x0, s, p, m2, s_lp100, y1 }
    }

    fn lcon(&self) -> (f32, f32, f32) {
        let m = 2.0f32.powf(-self.t.tn_lcon);
        let mut w = self.t.tn_lcon_w / 4.0;
        w *= w;
        (m, w, compress_toe_cubic(self.x0, m, w, true) / self.x0)
    }

    /// Displayed level (1 = 100 nits) of a gray at scene level `x`, Offset included.
    pub(crate) fn forward(&self, x: f32) -> f32 {
        let t = &self.t;
        let mut x = x;
        if on(t.tn_lcon_enable) {
            let (m, w, sc) = self.lcon();
            x = compress_toe_cubic(x * sc, m, w, false);
        }
        if on(t.tn_hcon_enable) {
            x = contrast_high(x, 2.0f32.powf(t.tn_hcon), t.tn_hcon_pv, t.tn_hcon_st);
        }
        compress_toe_quadratic(compress_hyperbolic_power(x, self.s, self.p) * self.m2, t.tn_toe, false)
    }

    /// The scene level after the contrast stages that shows `y` (< the peak).
    fn bent(&self, y: f32) -> f32 {
        let a = compress_toe_quadratic(y.max(0.0), self.t.tn_toe, true) / self.m2;
        let q = a.powf(1.0 / self.p).min(0.999_999);
        self.s * q / (1.0 - q)
    }

    /// [`Curve::forward`] inverted, for `y` under the peak.
    pub(crate) fn inverse(&self, y: f32) -> f32 {
        let t = &self.t;
        let mut x = self.bent(y);
        if on(t.tn_hcon_enable) {
            x = contrast_high_inv(x, 2.0f32.powf(t.tn_hcon), t.tn_hcon_pv, t.tn_hcon_st);
        }
        if on(t.tn_lcon_enable) {
            let (m, w, sc) = self.lcon();
            x = toe_cubic_solve(x, m, w) / sc;
        }
        x
    }

    /// The level Tone Tint and Creative White work on (`tsn_const`) where this tonescale
    /// shows `y`.
    pub(crate) fn tint_level(&self, y: f32) -> f32 {
        compress_hyperbolic_power(self.bent(y / soft_peak(y / self.y1)), self.s_lp100, self.p)
    }
}

/// `compress_toe_cubic` inverted: the closed form, then two Newton steps for the digits it
/// loses in f32 in the shadows.
fn toe_cubic_solve(y: f32, m: f32, w: f32) -> f32 {
    if m == 1.0 {
        return y;
    }
    let mut x = compress_toe_cubic(y, m, w, true);
    for _ in 0..2 {
        let x2 = x * x;
        let d = x2 + w;
        x -= (x * (x2 + m * w) / d - y) * d * d / (x2 * x2 + (3.0 * w - m * w) * x2 + m * w * w);
    }
    x
}

/// What a level `r` (1 = the peak) is divided by to stay under the peak: 1 up to about 0.9,
/// then bending smoothly.
fn soft_peak(r: f32) -> f32 {
    let mut q = r.clamp(0.0, 4.0);
    for _ in 0..5 {
        q *= q;
    }
    (1.0 + q).powf(0.03125)
}

/// How fast the neutral light falls from a lifted black to the look's Offset, per unit of level.
const FALL: f32 = 0.1;

/// Shows a look fitted with the tonescale `own` with the tonescale `new`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Swap {
    own: Curve,
    new: Curve,
    /// The level of black, and how far the look's Offset is above it.
    q0: f32,
    gap: f32,
}

impl Swap {
    pub(crate) fn new(new: &Tonescale, cfg: &Config) -> Swap {
        let own = Curve::new(&Tonescale::of_look(&cfg.look, cfg.grey_nits * cfg.grey_scale), cfg);
        let new = Curve::new(new, cfg);
        let q0 = own.inverse(new.forward(new.t.tn_off));
        Swap { own, new, q0, gap: own.t.tn_off - q0 }
    }

    /// The pixel (linear P3-D65) moved, and the factor left for the display light.
    pub(crate) fn apply(&self, rgb: [f32; 3]) -> ([f32; 3], f32) {
        let l = rgb[0] * LEVEL_W[0] + rgb[1] * LEVEL_W[1] + rgb[2] * LEVEL_W[2];
        let d = rgb.map(|v| l * LEVEL_SA + v * (1.0 - LEVEL_SA));
        let n = ((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).max(0.0).sqrt() / 1.732_050_8).max(1e-10);
        let y = self.new.forward(n + self.new.t.tn_off);
        let m = soft_peak(y / self.new.y1);
        // Over black: neutral light to the look's Offset, the rest the pixel's colour.
        let z = (self.own.inverse(y / m) - self.q0).max(0.0);
        let mut o = 0.0;
        if self.gap > 0.0 {
            o = self.gap * z / (z * z + self.gap * self.gap).sqrt();
        } else if self.gap < 0.0 {
            o = self.gap * (1.0 - (FALL * z / self.gap).exp());
        }
        let g = (z - o) / n;
        let add = self.q0 + o - self.own.t.tn_off;
        (rgb.map(|v| v * g + add), m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Eotf, OpenDrt};

    fn tonescales() -> Vec<Tonescale> {
        let mut v: Vec<Tonescale> = (1..14).map(|t| Tonescale { tone: ToneParams::preset(t).unwrap(), grey_nits: 10.0 }).collect();
        // The corners of what a fit can find.
        for (k, con) in [1.0f32, 2.0].into_iter().enumerate() {
            for sh in [0.0, 1.0] {
                for (toe, off) in [(0.0, 0.0), (0.1, 0.02), (0.0, 0.02), (0.1, 0.0)] {
                    for (hcon, lcon) in [(-1.0, 3.0), (1.0, 0.0), (0.4, 1.5)] {
                        let tone = ToneParams {
                            tn_con: con, tn_sh: sh, tn_toe: toe, tn_off: off,
                            tn_hcon_enable: 1.0, tn_hcon: hcon, tn_hcon_pv: 0.5 + k as f32, tn_hcon_st: 3.0,
                            tn_lcon_enable: 1.0, tn_lcon: lcon, tn_lcon_w: 0.6,
                        };
                        v.push(Tonescale { tone, grey_nits: 6.0 + 6.0 * k as f32 });
                    }
                }
            }
        }
        // Day for night (D75): 18% gray far under the slider's 3 nits.
        for (grey_nits, con, sh, toe, off, hcon, lcon) in
            [(0.05, 1.0, 1.0, 0.0, 0.0, 0.6, 2.0), (0.12, 1.2, 1.0, 0.0, 0.001, 0.57, 1.85), (0.4, 1.1, 0.5, 0.026, 0.008, -0.65, 0.0), (1.5, 1.8, 0.2, 0.05, 0.02, -1.0, 1.0)]
        {
            let tone = ToneParams {
                tn_con: con, tn_sh: sh, tn_toe: toe, tn_off: off,
                tn_hcon_enable: 1.0, tn_hcon: hcon, tn_hcon_pv: 1.0, tn_hcon_st: 3.0,
                tn_lcon_enable: 1.0, tn_lcon: lcon, tn_lcon_w: 0.6,
            };
            v.push(Tonescale { tone, grey_nits });
        }
        v
    }

    /// Every `n`th of [`tonescales`], and always the four day-for-night ones at the end.
    fn some(all: &[Tonescale], n: usize) -> impl Iterator<Item = (usize, &Tonescale)> {
        let night = all.len() - 4;
        all.iter().enumerate().filter(move |(k, _)| k % n == 0 || *k >= night)
    }

    fn di(x: f32) -> f32 {
        if x <= 0.002_624_09 { x * 10.444_268 } else { ((x + 0.0075).log2() + 7.0) * 0.073_292_48 }
    }

    #[test]
    fn curves_invert() {
        for peak in [100.0f32, 1000.0] {
            let cfg = Config { peak_nits: peak, ..Config::default() };
            for (k, t) in tonescales().iter().enumerate() {
                let c = Curve::new(t, &cfg);
                for i in 0..=160 {
                    let x = 0.18 * 2.0f32.powf(-10.0 + i as f32 / 10.0);
                    let y = c.forward(x);
                    if y > 0.97 * c.y1 || y < 1e-7 {
                        continue;
                    }
                    let back = c.forward(c.inverse(y));
                    assert!((back / y - 1.0).abs() < 2e-3, "{k} peak {peak} at {x}: {y} -> {back}");
                }
            }
        }
    }

    /// Grays are exactly the new tonescale's, from black to white, whatever the look's own, in
    /// SDR and HDR (as PQ codes there).
    #[test]
    fn grays_are_the_new_tonescale() {
        let all = tonescales();
        for (peak, eotf) in [(100.0, Eotf::Power24), (400.0, Eotf::Pq), (1000.0, Eotf::Pq)] {
            for (k, own) in some(&all, 5) {
                for (j, new) in some(&all, 3) {
                    let mut c = Config { eotf, peak_nits: peak, grey_nits: own.grey_nits, ..Config::default() };
                    own.tone.apply_to(&mut c.look);
                    let mut n = Config { grey_nits: new.grey_nits, ..c };
                    new.tone.apply_to(&mut n.look);
                    c.tonescale = Some(*new);
                    let (a, b) = (OpenDrt::new(&c), OpenDrt::new(&n));
                    for i in 0..=140 {
                        let x = di(0.18 * 2.0f32.powf(-7.0 + i as f32 / 10.0));
                        let (p, q) = (a.apply([x; 3])[1], b.apply([x; 3])[1]);
                        assert!((p - q).abs() < 1.5e-3, "{k} shown with {j} at {i}, {peak} nits: {p} vs {q}");
                    }
                }
            }
        }
    }

    /// The level a colour is moved to only rises with its own.
    #[test]
    fn the_move_only_rises() {
        let cfg = Config::default();
        let all = tonescales();
        for (_, own) in some(&all, 4) {
            for (_, new) in some(&all, 3) {
                let (o, n) = (Curve::new(own, &cfg), Curve::new(new, &cfg));
                let mut last = 0.0f32;
                for i in 0..=800 {
                    let y = n.forward(0.18 * 2.0f32.powf(-12.0 + i as f32 / 40.0));
                    let t = o.inverse(y / soft_peak(y / n.y1));
                    assert!(t.is_finite() && t >= last * 0.9999, "{own:?} {new:?} at {i}: {last} then {t}");
                    last = last.max(t);
                }
            }
        }
    }

    /// Every channel the look starts from rises with exposure, for the purest colours of P3.
    #[test]
    fn channels_rise_with_exposure() {
        let all = tonescales();
        for (k, own) in some(&all, 4) {
            let mut cfg = Config { grey_nits: own.grey_nits, peak_nits: [100.0, 1000.0][k / 4 % 2], ..Config::default() };
            own.tone.apply_to(&mut cfg.look);
            for (_, new) in some(&all, 3) {
                let s = Swap::new(new, &cfg);
                for c in [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, 0.0], [0.0, 1.0, 1.0], [1.0, 0.0, 1.0], [1.0, 0.7, 0.5]] {
                    let mut last = [0.0f32; 3];
                    for i in 0..=400 {
                        let (o, _) = s.apply(c.map(|v| v * 0.18 * 2.0f32.powf(-12.0 + i as f32 / 20.0)));
                        let l = o[0] * LEVEL_W[0] + o[1] * LEVEL_W[1] + o[2] * LEVEL_W[2];
                        let now = o.map(|v| l * LEVEL_SA + v * (1.0 - LEVEL_SA) + own.tone.tn_off);
                        for k in 0..3 {
                            assert!(now[k] >= last[k] * 0.9999 - 1e-7, "{own:?} {new:?} {c:?} at {i}: {last:?} then {now:?}");
                        }
                        last = now;
                    }
                }
            }
        }
    }

    /// Black, below black and far over white stay finite and quiet.
    #[test]
    fn extremes_are_finite() {
        let all = tonescales();
        for (_, own) in some(&all, 7) {
            for (_, new) in some(&all, 3) {
                let mut c = Config { tonescale: Some(*new), grey_nits: own.grey_nits, ..Config::default() };
                own.tone.apply_to(&mut c.look);
                let d = OpenDrt::new(&c);
                for p in [[0.0f32; 3], [-0.05; 3], [-0.02, 0.01, 0.0], [1e-7, 0.0, 0.0], [1.2; 3], [1.2, 0.0, -0.05]] {
                    assert!(d.apply(p).iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)), "{own:?} {new:?} {p:?}: {:?}", d.apply(p));
                }
            }
        }
    }
}
