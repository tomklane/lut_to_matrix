//! A LUT's tonescale, fitted to its grays before anything else (DECISIONS.md D70).
//!
//! OpenDRT's tonescale controls overlap: several sets of them draw nearly the same curve, so
//! a fit of everything at once ends on whichever set its start and the colours lead to, and
//! LUTs that nearly match get tonescales that look unrelated. Here the controls come in one at
//! a time, simplest first, always from the same start, each held lightly to where it starts; at
//! every step those already in are fitted again. The look is then fitted on top, and may move
//! the tonescale only against [`hold`]. Nothing is switched in or out by a threshold: two LUTs
//! that nearly match would end up on either side of it.

use lutmatrix_opendrt::{Config, LookParams, OpenDrt};

use crate::difference::Scorer;
use crate::math::{whites, Vec3};
use crate::opendrt_match::{bounded_lm, code_nits, to_di};
use crate::spaces::OutputSpace;

/// The controls in the order they come in; `grey` is Display Grey Luminance.
const STEPS: [&[&str]; 4] = [
    &["grey", "tn_con", "tn_sh"],
    &["tn_toe", "tn_off"],
    &["tn_lcon", "tn_lcon_w"],
    &["tn_hcon", "tn_hcon_pv", "tn_hcon_st"],
];

/// Pull of every control to where it starts (ΔE per slider range): it decides between sets
/// that draw the same curve, and is too weak to bend one that differs.
const PULL: f64 = 0.35;

/// The curve's slope counts too, as this many ΔE per e-fold; differences between neighbouring
/// grays below the second number (ΔE per ¼ stop) are nothing to follow.
const SLOPE: (f64, f64) = (0.5, 0.003);

/// Weight of the look fits' hold on the tonescale, per slider range.
const HOLD: f64 = 40.0;
/// Error of the grays (root mean square, slope included) from which the hold loosens, as its
/// square: a curve the grays' fit can't follow, like a log output's, is no guide.
const GOOD: f64 = 0.5;

/// A tonescale, and how firmly look fits hold to it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct First {
    pub cfg: Config,
    weight: f64,
}

/// Residuals that hold a look fit's tonescale to the one its grays gave.
pub(crate) fn hold(c: &Config, first: &First, grey: (f64, f64), r: &mut Vec<f64>) {
    r.extend(STEPS.concat().into_iter().map(|n| {
        let l = range(n, grey);
        first.weight * (get(c, n) - get(&first.cfg, n)) / (l.1 - l.0)
    }));
}

/// Where every fit starts: OpenDRT's Standard look, with the two contrast stages neutral.
const START: [(&str, f64); 12] = [
    ("tn_con", 1.66),
    ("tn_sh", 0.5),
    ("tn_toe", 0.003),
    ("tn_off", 0.005),
    ("tn_lcon_enable", 1.0),
    ("tn_lcon", 0.0),
    ("tn_lcon_w", 0.5),
    ("tn_hcon_enable", 1.0),
    ("tn_hcon", 0.0),
    ("tn_hcon_pv", 1.0),
    ("tn_hcon_st", 4.0),
    ("cwp", 2.0),
];

/// Slider range of a control.
fn range(name: &str, grey: (f64, f64)) -> (f64, f64) {
    if name == "grey" {
        return grey;
    }
    let p = LookParams::info()[LookParams::index_of(name).expect("a look parameter")];
    (p.min as f64, p.max as f64)
}

fn set(c: &mut Config, name: &str, v: f64) {
    if name == "grey" {
        c.grey_nits = v as f32;
    } else {
        c.look.set(name, v as f32);
    }
}

fn get(c: &Config, name: &str) -> f64 {
    if name == "grey" { c.grey_nits as f64 } else { c.look.get(name).unwrap_or(0.0) as f64 }
}

/// `base` with the tonescale that fits the grays.
/// `grays`: (stops from middle gray, displayed cd/m²); `grey`: Display Grey Luminance measured
/// from the LUT, and its limits.
pub(crate) fn fit(base: &Config, grays: &[(f64, f64)], grey: (f64, (f64, f64)), output: &OutputSpace, scorer: &Scorer) -> First {
    let d65 = whites::D65.to_xyz();
    let di: Vec<[f32; 3]> = grays.iter().map(|(s, _)| to_di(&(d65 * (0.18 * s.exp2())))).collect();
    let shown = |nits: f64| -> Vec3 { scorer.prepare(&(d65 * nits)) };
    let want: Vec<Vec3> = grays.iter().map(|g| shown(g.1)).collect();
    // From each gray to the next: how far apart they look, which is also how much noise the
    // curve lets through there.
    let steps = |v: &[Vec3]| -> Vec<f64> { v.windows(2).map(|w| scorer.delta_prepared(&w[0], &w[1])).collect() };
    let want_steps = steps(&want);
    let errors = |c: &Config| -> Vec<f64> {
        let got: Vec<Vec3> = OpenDrt::new(c).apply_all(&di).iter().map(|o| shown(code_nits(output, *o))).collect();
        let slope = steps(&got).into_iter().zip(&want_steps).map(|(a, b)| SLOPE.0 * ((a + SLOPE.1) / (b + SLOPE.1)).ln());
        got.iter().zip(&want).map(|(a, b)| scorer.delta_prepared(a, b)).chain(slope).collect()
    };
    let mut cfg = *base;
    for (n, v) in START {
        set(&mut cfg, n, v);
    }
    set(&mut cfg, "grey", grey.0);
    let start = cfg;
    let scale = 1.0 / (di.len().max(1) as f64).sqrt();
    let mut on: Vec<&str> = Vec::new();
    for step in STEPS.iter() {
        let names: Vec<&str> = on.iter().chain(step.iter()).copied().collect();
        let lim: Vec<(f64, f64)> = names.iter().map(|n| range(n, grey.1)).collect();
        let to_unit = |c: &Config| -> Vec<f64> {
            names.iter().zip(&lim).map(|(n, l)| ((get(c, n) - l.0) / (l.1 - l.0)).clamp(0.0, 1.0)).collect()
        };
        let apply = |u: &[f64]| {
            let mut c = cfg;
            for ((n, l), u) in names.iter().zip(&lim).zip(u) {
                set(&mut c, n, l.0 + u * (l.1 - l.0));
            }
            c
        };
        let home = to_unit(&start);
        let resid = |u: &[f64]| -> Vec<f64> {
            let mut r: Vec<f64> = errors(&apply(u)).iter().map(|e| e * scale).collect();
            // The middle gray is measured, not guessed: no pull.
            r.extend(u.iter().zip(&home).zip(&names).map(|((u, h), n)| if *n == "grey" { 0.0 } else { PULL * (u - h) }));
            r
        };
        let mut u0 = to_unit(&cfg);
        // Off the neutral point, where the other two controls of a contrast have no slope.
        for (n, u) in names.iter().zip(&mut u0) {
            if step.contains(n) && matches!(*n, "tn_lcon" | "tn_hcon") {
                *u += 0.05;
            }
        }
        let c = apply(&bounded_lm(u0, &resid, 60));
        cfg = c;
        on = names;
    }
    let e = (errors(&cfg).iter().map(|e| e * e).sum::<f64>() / di.len().max(1) as f64).sqrt();
    First { cfg, weight: HOLD / (e / GOOD).powi(2).max(1.0) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::difference::Metric;
    use crate::spaces::{DisplayGamut, DisplayTransfer};
    use lutmatrix_opendrt::{Presets, ToneParams};

    fn setup() -> (Config, OutputSpace, Scorer) {
        let out = OutputSpace::new(DisplayGamut::Rec709, DisplayTransfer::Gamma { gamma: 2.4 });
        (Config::from_presets(&Presets::default()).unwrap(), out, Scorer { metric: Metric::DeltaE2000, lab_white: whites::D65.to_xyz() * 100.0 })
    }

    fn grays(c: &Config, out: &OutputSpace, bend: impl Fn(f64) -> f64) -> Vec<(f64, f64)> {
        let d = OpenDrt::new(c);
        let at = |s: f64| code_nits(out, d.apply(to_di(&(whites::D65.to_xyz() * (0.18 * s.exp2())))));
        (-28..=28).map(|i| i as f64 / 4.0).map(|s| (s, at(s) * bend(s))).collect()
    }

    /// Every stock tonescale's curve is followed closely, whatever its settings.
    #[test]
    fn follows_stock_curves() {
        let (base, out, scorer) = setup();
        for t in 1..=13 {
            let mut c = base;
            ToneParams::preset(t).unwrap().apply_to(&mut c.look);
            let g = grays(&c, &out, |_| 1.0);
            let f = fit(&base, &g, (10.0, (3.0, 25.0)), &out, &scorer);
            let got = grays(&f.cfg, &out, |_| 1.0);
            let far = got.iter().zip(&g).map(|(a, b)| {
                let l = |y: f64| crate::difference::xyz_to_lab(&(whites::D65.to_xyz() * y), &scorer.lab_white).x;
                (l(a.1) - l(b.1)).abs()
            });
            let far = far.fold(0.0, f64::max);
            assert!(far < 0.8, "tonescale {t}: {far}");
        }
    }

    /// Curves that nearly match get settings that nearly match.
    #[test]
    fn similar_curves_get_similar_settings() {
        let (base, out, scorer) = setup();
        let mut c = base;
        ToneParams::preset(9).unwrap().apply_to(&mut c.look);
        let one = fit(&base, &grays(&c, &out, |_| 1.0), (10.0, (3.0, 25.0)), &out, &scorer);
        let two = fit(&base, &grays(&c, &out, |s| 1.0 + 0.02 * (s / 2.0).sin()), (10.0, (3.0, 25.0)), &out, &scorer);
        for n in STEPS.concat() {
            let l = range(n, (3.0, 25.0));
            let d = (get(&one.cfg, n) - get(&two.cfg, n)).abs() / (l.1 - l.0);
            assert!(d < 0.15, "{n}: {} vs {}", get(&one.cfg, n), get(&two.cfg, n));
        }
        assert_eq!(one.weight, HOLD);
    }
}
