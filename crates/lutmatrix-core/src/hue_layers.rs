//! Fits Hue Shaping's film layers and polynomials (`lutmatrix_opendrt::{film, poly}`,
//! DECISIONS.md D57) to a LUT, together with the look values and the Fourier curves, from
//! the finished ordinary fit. The tonescale, middle gray, creative white and Tone Tint stay
//! as they are.
//!
//! Levenberg–Marquardt on about 200 unknowns: colour error, plus one-sided penalties that
//! keep artifacts out:
//! - noise: brightness and colour noise against the LUT's (D53, D55);
//! - folds of the whole OpenDRT (D51), at Hue Shaping Amount 1, ½ and 0, and with every
//!   stock tonescale;
//! - folds of the polynomials over their whole domain, which are then ruled out by proof;
//! - transitions sharper than the stock looks';
//! - luminance falling as exposure rises;
//! - the look on its own (Hue Shaping off) drifting from the LUT.
//!
//! Penalised points are found by scanning, added, and the fit repeated until the scans are
//! clean. The result is then checked as a whole ([`LayerFit::problem`]) and moved back
//! towards the ordinary fit, or dropped for it, if anything got worse.

// Small fixed-size matrix code reads best with indices.
#![allow(clippy::needless_range_loop)]

use std::collections::BTreeSet;

use lutmatrix_opendrt::film::{layer_min_det, FILM_LAYERS, FILM_MIN_DET};
use lutmatrix_opendrt::poly::{basis, Unproven, POLY_LEVELS, POLY_TERMS};
use lutmatrix_opendrt::shape::HUE_SHAPE_NC;
use lutmatrix_opendrt::spline::move_ratios;
use lutmatrix_opendrt::{Config, HueLayers, LookParams, OpenDrt, ToneParams, Tonescale};
use nalgebra::{DMatrix, DVector};

use crate::difference::Scorer;
use crate::hue_spline::{second_difference, sharpness, six_det, uniform, weights, V3};
use crate::math::{whites, Vec3};
use crate::opendrt_match::{boxed_step, open_ended, other_displays, code_nits, exposure_reversals, exposure_sweeps, fold_scan, noise_of, noise_six, roughness, roughness_lines, to_di, Vars, GREY, FOLD_MARGIN};
use crate::sample::{hue_ring, RingLimit, Settings};
use crate::spaces::{InputSpace, OutputSpace};
use crate::work::{parallel_map, render};

/// Rounds of scan and refit; LM steps in the first and in later ones.
const ROUNDS: usize = 9;
const STEPS: (usize, usize) = (50, 30);
/// Turning points the film layers start from, in stops from middle gray: every pair is
/// carried through, and the closest kept.
const STARTS: [[f64; 2]; 2] = [[-4.0, 4.0], [-2.0, 2.0]];
/// Penalty weights: noise ratio above the limit, fold determinant, second difference,
/// relative luminance drop per ⅛ stop, the polynomials' volume, a film layer's determinant.
const W_NOISE: f64 = 20.0;
const W_FOLD: f64 = 300.0;
const W_SHARP: f64 = 100.0;
const W_DROP: f64 = 1500.0;
const W_VOLUME: f64 = 30.0;
const W_DET: f64 = 1e3;
/// Noise allowed above the LUT's before the limit pushes back.
const NOISE_MARGIN: f64 = 1.05;
/// The polynomials keep at least this much of the volume everywhere.
const VOLUME_MARGIN: f64 = 0.25;
/// Fold points a scan adds, at most, per variant.
const FOLD_POINTS: usize = 300;
/// Weight of the look on its own against the LUT.
const W_OFF: f64 = 0.1;
/// Weight of a gray (its colour is fixed by construction; the look must not move it).
const W_GRAY: f64 = 2.0;
/// Pull to the starting values, in unit ranges: everything but the polynomials; they.
const PULL: (f64, f64) = (3.0, 1.5);
/// Errors above this ΔE count by their square root (colours beyond reach don't dominate).
const FAR: f64 = 8.0;

const N_CURVES: usize = 6 * HUE_SHAPE_NC;
const N_FILM: usize = 7 * FILM_LAYERS;
const N_POLY: usize = 3 * POLY_LEVELS * POLY_TERMS;
/// Unit ranges: a film layer's turning point in stops from middle gray; its mixing
/// amounts; polynomial coefficients.
const TURN: (f64, f64) = (-10.0, 18.0);
const MIX: f64 = 1.6;
const COEF: f64 = 6.0;
/// Steps of the numeric derivatives: unknowns (unit ranges), and the shift.
const STEP: f64 = 2e-3;
const H: f64 = 4e-3;
/// Terms per job.
const BLOCK: usize = 128;

/// What the fit does about the stock tonescales, under which it may not fold either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tones {
    /// Looked at in the end: a look seldom folds there when it doesn't with its own (D72).
    Checked,
    /// Worked against in the fit, too.
    Steered,
    /// Not looked at, for a LUT that no such fit follows, as one with a log output.
    Ignored,
}

pub(crate) struct LayerFit<'a> {
    pub tones: Tones,
    /// The finished ordinary fit, with Fourier curves.
    pub cfg: Config,
    /// Look parameters kept (as in `MatchSettings::freeze`).
    pub frozen: &'a [String],
    pub input: InputSpace,
    pub ring_space: InputSpace,
    pub output: OutputSpace,
    pub scorer: Scorer,
    /// Training colours ([`training`]) and the LUT's display XYZ for them.
    pub cams: &'a [Vec3],
    pub targets: &'a [Vec3],
    /// Factor on the pull to the look it starts from (Smoothing, D71).
    pub firm: f64,
    /// Camera colours for the noise limit, with the LUT's (brightness, colour) noise.
    pub noise_pts: &'a [Vec3],
    pub noise_ref: &'a [(f64, f64)],
    /// The noise cap's (finer) grid, and the LUT's noise there.
    pub cap_pts: &'a [Vec3],
    pub cap_ref: &'a [(f64, f64)],
    /// `MatchSettings::hue_shape_noise` and `noise_cap`.
    pub noise_limit: f64,
    pub noise_cap: Option<f64>,
    pub fold_grid: &'a [[f32; 3]],
    pub stock_roughness: f64,
}

/// Training colours, camera-linear: grays, and 24 hues × 12–95 % of the camera limit, at
/// −5…+7 stops.
pub(crate) fn training(input: &InputSpace, ring_space: &InputSpace, output: &OutputSpace) -> Vec<Vec3> {
    let to_cam = input.xyz_d65_to_rgb();
    let st = Settings { hues: 24, saturations: vec![0.12, 0.3, 0.5, 0.75, 0.95], ring_limit: RingLimit::Camera, ..Settings::default() };
    (-5..=7)
        .flat_map(|s: i32| {
            let level = 0.18 * 2f64.powi(s);
            let mut v = vec![whites::D65.to_xyz() * level];
            v.extend(hue_ring(&st, ring_space, output, level).into_iter().map(|(_, x)| x));
            v
        })
        .map(|x| to_cam * x)
        .filter(|c| c.min() >= -1e-9)
        .collect()
}

/// ΔE that a unit of noise ratio above the second number is worth, on a run's noisiest
/// colour, when runs are compared.
const NOISY: f64 = 0.25;
const NOISY_FROM: f64 = 1.3;

/// A start, and each round's mean error and unknowns.
type Run = (Vec<f64>, Vec<(f64, Vec<f64>)>);

/// How a point is rendered: Hue Shaping at full, half, off, a quarter and three quarters.
/// (Another tonescale only changes brightness, D72.)
type At = usize;
const FULL: At = 0;
const HALF: At = 1;
const OFF: At = 2;
const QUARTER: At = 3;
const MOST: At = 4;
/// On other displays (HDR, Rec.709), only looked at for folds (D73).
const ELSEWHERE: At = 5;
/// With the stock tonescale that takes bright colours furthest up the look's own (Dystopic):
/// a look whose own stays dark is asked for its colour at exposures it never sees itself.
const BRIGHT: At = 7;
const BRIGHTEST: usize = 8;
const LOOKS: usize = 8;
/// Each of those again without the final clamp, for folds ([`crate::opendrt_match::fold_measure`]).
const VARIANTS: usize = 2 * LOOKS;

/// Hue Shaping's amount in a variant that has it.
fn amount(at: At) -> f64 {
    match at {
        QUARTER => 0.25,
        HALF => 0.5,
        MOST => 0.75,
        _ => 1.0,
    }
}

fn variant(c: &Config, at: At) -> Config {
    match at {
        FULL => *c,
        QUARTER | HALF | MOST => at_amount(c, amount(at) as f32),
        OFF => off(c),
        BRIGHT => with_tone(c, BRIGHTEST),
        t if t < BRIGHT => other_displays(c).get(t - ELSEWHERE).map_or(*c, |d| d.1),
        t => open_ended(&variant(c, t - LOOKS)),
    }
}

/// What a term of the fit does with its points' output codes.
#[derive(Clone, Copy)]
enum Kind {
    /// Colour error to training colour `i`'s target (1 point), times a weight.
    Colour(usize, f64),
    /// Noise over the limits at reference (brightness, colour) noise (6 points).
    Noise((f64, f64)),
    /// A fold (6 points around one).
    Fold,
    /// A second difference over the cap (3 points).
    Sharp,
    /// Luminance falling from the first to the second (2 points).
    Drop,
}

struct Term {
    kind: Kind,
    at: At,
    pts: Vec<[f32; 3]>,
}

/// Penalty weights and limits of a round.
struct Limits {
    /// (brightness target, weight), (colour target, weight).
    noise: [(f64, f64); 2],
    fold: f64,
    sharp: f64,
    sharp_cap: f64,
    drop: f64,
    volume: f64,
}

/// Points found by the scans, as indices.
#[derive(Default)]
struct Sets {
    folds: [BTreeSet<usize>; LOOKS],
    /// With Hue Shaping on, and off.
    lines: [BTreeSet<usize>; 2],
    drops: [BTreeSet<usize>; 2],
    noise: BTreeSet<usize>,
    /// Polynomial domain points (X, Y, z) where the proof found a fold.
    volume: Vec<V3>,
}

/// The renderers for one set of unknowns, of the variants in use.
struct Drts(Vec<Option<OpenDrt>>);

impl Drts {
    fn new(cfg: &Config, used: &[bool; VARIANTS]) -> Drts {
        Drts((0..VARIANTS).map(|at| used[at].then(|| OpenDrt::new(&variant(cfg, at)))).collect())
    }
    fn get(&self, at: At) -> &OpenDrt {
        self.0[at].as_ref().expect("a variant in use")
    }
}

fn at_amount(c: &Config, amt: f32) -> Config {
    Config { hue_shape_amount: amt, ..*c }
}

fn off(c: &Config) -> Config {
    Config { hue_shape: None, ..*c }
}

fn as_f64(c: [f32; 3]) -> V3 {
    c.map(|v| v as f64)
}

/// A point that moves active rows: its input and output code, the first of its rows, and
/// each row's slope by the code.
type Active = ([f32; 3], V3, usize, Vec<V3>);

/// Output codes and slopes: what [`LayerFit::solve`] keeps of the terms' points, in order.
struct Points {
    /// Where each term's points start.
    first: Vec<usize>,
    /// The points of each variant: which they are, and their input.
    of: Vec<(Vec<usize>, Vec<[f32; 3]>)>,
    count: usize,
}

impl Points {
    fn new(terms: &[&Term]) -> Points {
        let mut p = Points { first: Vec::with_capacity(terms.len()), of: vec![(Vec::new(), Vec::new()); VARIANTS], count: 0 };
        for t in terms {
            p.first.push(p.count);
            let of = &mut p.of[t.at];
            of.0.extend(p.count..p.count + t.pts.len());
            of.1.extend(&t.pts);
            p.count += t.pts.len();
        }
        p
    }

    fn codes(&self, d: &Drts) -> Vec<V3> {
        let mut out = vec![[0.0; 3]; self.count];
        for (at, (which, pts)) in self.of.iter().enumerate().filter(|(_, p)| !p.0.is_empty()) {
            for (i, c) in which.iter().zip(render(d.get(at), pts)) {
                out[*i] = as_f64(c);
            }
        }
        out
    }
}

impl LayerFit<'_> {
    fn di(&self, cam: &Vec3) -> [f32; 3] {
        to_di(&(self.input.rgb_to_xyz_d65() * *cam))
    }

    fn xyz(&self, c: V3) -> Vec3 {
        self.output.rgb_to_xyz() * self.output.decode(&Vec3::from(c))
    }

    fn lab(&self, c: V3) -> V3 {
        crate::difference::xyz_to_lab(&self.xyz(c), &self.scorer.lab_white).into()
    }

    /// The look values fitted: all but the tonescale and creative white, less frozen ones.
    fn vars(&self) -> Vars {
        let mut v = Vars::new(self.frozen, GREY);
        let info = LookParams::info();
        v.look_idx.retain(|&i| !info[i].name.starts_with("tn_") && !info[i].name.starts_with("cwp"));
        v.grey = None;
        v.with_hue_shape()
    }

    fn config(&self, vars: &Vars, u: &[f64]) -> Config {
        let n = vars.look_idx.len() + N_CURVES;
        let mut c = vars.apply(&self.cfg, &u[..n]);
        let mut l = HueLayers::default();
        for (i, f) in u[n..n + N_FILM].chunks(7).enumerate() {
            l.film.a[i] = (0.18 * (TURN.0 + TURN.1 * f[0]).exp2()) as f32;
            l.film.m[i] = std::array::from_fn(|k| ((f[k + 1] - 0.5) * MIX) as f32);
        }
        for (o, v) in l.poly.c.iter_mut().flatten().flatten().zip(&u[n + N_FILM..]) {
            *o = ((v - 0.5) * COEF) as f32;
        }
        c.hue_shape.get_or_insert_with(Default::default).layers = Some(l);
        c
    }

    /// Residuals of a term from its points' codes.
    fn residuals(&self, kind: Kind, o: &[V3], lim: &Limits) -> [f64; 3] {
        let mut r = [0.0; 3];
        match kind {
            Kind::Colour(i, w) => {
                let t = uniform(&self.scorer, &self.targets[i]);
                let m = weights(&self.scorer, &t);
                let v = uniform(&self.scorer, &self.xyz(o[0])) - t;
                r = std::array::from_fn(|a| (0..3).map(|b| m[a][b] * v[b]).sum::<f64>());
                let n = r.iter().map(|v| v * v).sum::<f64>().sqrt();
                let s = w * if n > FAR { (FAR / n).sqrt() } else { 1.0 };
                r = r.map(|v| s * v);
            }
            Kind::Noise((l0, c0)) => {
                let lab: [V3; 6] = std::array::from_fn(|k| self.lab(o[k]));
                let (mut l, mut c) = (0.0, 0.0);
                for k in 0..3 {
                    let d: V3 = std::array::from_fn(|a| 0.5 * (lab[2 * k][a] - lab[2 * k + 1][a]));
                    l += d[0] * d[0];
                    c += d[1] * d[1] + d[2] * d[2];
                }
                let [(tl, wl), (tc, wc)] = lim.noise;
                r = [wl * (l.sqrt() / l0 - tl).max(0.0), wc * (c.sqrt() / c0 - tc).max(0.0), 0.0];
            }
            Kind::Fold => r[0] = lim.fold * (2.0 * FOLD_MARGIN - six_det(&std::array::from_fn(|k| o[k]))).max(0.0),
            Kind::Sharp => {
                let o: [V3; 3] = std::array::from_fn(|k| o[k]);
                r = std::array::from_fn(|c| second_difference(&o, c).map_or(0.0, |d| lim.sharp * (d.abs() - lim.sharp_cap).max(0.0)));
            }
            Kind::Drop => {
                let y: [f64; 2] = std::array::from_fn(|k| self.xyz(o[k]).y);
                r[0] = lim.drop * ((y[0] - y[1]) / (y[0] + 0.05)).max(0.0);
            }
        }
        r.map(|v| if v.is_finite() { v } else { 1e3 })
    }

    /// Levenberg–Marquardt from `u`: the best unknowns found, and their cost.
    #[allow(clippy::too_many_arguments)]
    fn solve(&self, vars: &Vars, u0: &[f64], mut u: Vec<f64>, terms: &[&Term], dom: &[V3], lim: &Limits, steps: usize) -> (Vec<f64>, f64) {
        let (nl, nc) = (vars.look_idx.len(), vars.look_idx.len() + N_CURVES);
        let np = nc + N_FILM;
        let n = np + N_POLY;
        let mut used = [false; VARIANTS];
        for t in terms {
            used[t.at] = true;
        }
        // Terms on the unknowns alone: (row index, slope)s and residual.
        type Sparse = (Vec<(usize, f64)>, f64);
        let own = |u: &[f64], slopes: bool| -> Vec<Sparse> {
            let l = self.layers(vars, u);
            let mut rows: Vec<Sparse> = (0..n)
                .map(|k| {
                    let p = if k < np { PULL.0 * self.firm } else { PULL.1 };
                    (vec![(k, p)], p * (u[k] - u0[k]))
                })
                .collect();
            for i in 0..FILM_LAYERS {
                let m: [f64; 6] = std::array::from_fn(|k| (u[nc + 7 * i + 1 + k] - 0.5) * MIX);
                let f = |m: &[f64; 6]| W_DET * (1.5 * FILM_MIN_DET - layer_min_det(m));
                let r = f(&m);
                if r > 0.0 {
                    let g = (0..6).map(|k| {
                        let mut q = m;
                        q[k] += 1e-6;
                        (nc + 7 * i + 1 + k, MIX * (f(&q) - r) / 1e-6)
                    });
                    rows.push((g.collect(), r));
                }
            }
            let w = lim.volume;
            rows.extend(parallel_map(dom, |&[x, y, z]| {
                let r = w * (VOLUME_MARGIN - l.poly.volume(x, y, z));
                if r <= 0.0 {
                    return (Vec::new(), 0.0);
                }
                let mut g = Vec::new();
                if slopes {
                    let k = (z.floor() as usize).clamp(1, 4) - 1;
                    let mut p = l.poly;
                    for lev in k..k + 4 {
                        for t in 0..POLY_TERMS {
                            for o in 0..3 {
                                let v = p.c[lev][t][o];
                                p.c[lev][t][o] = v + 1e-3;
                                let d = (w * (VOLUME_MARGIN - p.volume(x, y, z)) - r) / (p.c[lev][t][o] - v) as f64;
                                p.c[lev][t][o] = v;
                                g.push((np + 3 * (lev * POLY_TERMS + t) + o, COEF * d));
                            }
                        }
                    }
                }
                (g, r)
            }));
            rows
        };
        let points = Points::new(terms);
        let blocks: Vec<usize> = (0..terms.len()).step_by(BLOCK).collect();
        let block = |s: usize| s..(s + BLOCK).min(terms.len());
        let cost = |u: &[f64]| -> f64 {
            let o = points.codes(&Drts::new(&self.config(vars, u), &used));
            let a = parallel_map(&blocks, |&s| {
                let of = |i: usize| &o[points.first[i]..points.first[i] + terms[i].pts.len()];
                block(s).map(|i| self.residuals(terms[i].kind, of(i), lim).iter().map(|v| v * v).sum::<f64>()).sum::<f64>()
            });
            a.iter().sum::<f64>() + own(u, false).iter().map(|r| r.1 * r.1).sum::<f64>()
        };

        let (mut c0, mut mu, mut slow) = (cost(&u), 1e-2, 0);
        for _ in 0..steps {
            let cfg = self.config(vars, &u);
            let d = Drts::new(&cfg, &used);
            // State before the polynomials, for their basis.
            let mut bare = cfg;
            if let Some(l) = bare.hue_shape.as_mut().and_then(|h| h.layers.as_mut()) {
                l.poly = Default::default();
            }
            let bare = Drts::new(&bare, &used);
            // One renderer per look, curve and film unknown, a step away.
            let moved: Vec<(f64, Drts)> = (0..np)
                .map(|k| {
                    let h = if u[k] > 0.5 { -STEP } else { STEP };
                    let mut w = u.clone();
                    w[k] += h;
                    (h, Drts::new(&self.config(vars, &w), &used))
                })
                .collect();
            let codes = points.codes(&d);
            let parts: Vec<Option<(DMatrix<f64>, DVector<f64>)>> = parallel_map(&blocks, |&s| {
                // Active rows, and the points that move them with the rows' slopes by the
                // point's code.
                let mut res = Vec::new();
                let mut active: Vec<Vec<Active>> = vec![Vec::new(); VARIANTS];
                for i in block(s) {
                    let t = terms[i];
                    let mut o = codes[points.first[i]..points.first[i] + t.pts.len()].to_vec();
                    let r = self.residuals(t.kind, &o, lim);
                    let act: Vec<usize> = (0..3).filter(|&a| r[a] != 0.0).collect();
                    if act.is_empty() {
                        continue;
                    }
                    for (k, p) in t.pts.iter().enumerate() {
                        let mut g = vec![[0.0; 3]; act.len()];
                        for c in 0..3 {
                            let v = o[k][c];
                            o[k][c] = v + 1e-6;
                            let a = self.residuals(t.kind, &o, lim);
                            o[k][c] = v - 1e-6;
                            let b = self.residuals(t.kind, &o, lim);
                            o[k][c] = v;
                            for (g, &i) in g.iter_mut().zip(&act) {
                                g[c] = (a[i] - b[i]) / 2e-6;
                            }
                        }
                        if g.iter().flatten().any(|v| *v != 0.0) {
                            active[t.at].push((*p, o[k], res.len(), g));
                        }
                    }
                    res.extend(act.iter().map(|&a| r[a]));
                }
                if res.is_empty() {
                    return None;
                }
                let mut j = DMatrix::<f64>::zeros(res.len(), n);
                for (at, active) in active.iter().enumerate().filter(|(_, a)| !a.is_empty()) {
                    let pts: Vec<[f32; 3]> = active.iter().map(|a| a.0).collect();
                    // Slopes of a point's code by an unknown, times the rows' slopes by the code.
                    let mut add = |k: usize, (_, _, row, g): &Active, s: V3| {
                        for (i, g) in g.iter().enumerate() {
                            j[(row + i, k)] += g[0] * s[0] + g[1] * s[1] + g[2] * s[2];
                        }
                    };
                    // With Hue Shaping off, only the look matters.
                    for (k, (h, m)) in moved.iter().enumerate().take(if at % LOOKS == OFF { nl } else { np }) {
                        for (a, q) in active.iter().zip(m.get(at).apply_all(&pts)) {
                            add(k, a, std::array::from_fn(|c| (q[c] as f64 - a.1[c]) / h));
                        }
                    }
                    if at % LOOKS == OFF {
                        continue;
                    }
                    // By the polynomials' coefficients: through the shift they add.
                    let (d, amt) = (d.get(at), amount(at % LOOKS));
                    let around: Vec<([f32; 3], f32)> = d
                        .ratios_all(&pts)
                        .into_iter()
                        .flat_map(|(r, tsn)| {
                            (0..6).map(move |i| {
                                let mut e = [0f64; 3];
                                e[i / 2] = if i % 2 == 0 { H } else { -H };
                                (move_ratios(r, e[0] as f32, e[1] as f32), tsn * (e[2] as f32).exp2())
                            })
                        })
                        .collect();
                    let moved = d.from_ratios_all(&around);
                    for ((a, q), (r, tsn)) in active.iter().zip(moved.chunks(6)).zip(bare.get(at).ratios_all(&pts)) {
                        let js: [V3; 3] =
                            std::array::from_fn(|k| std::array::from_fn(|c| (q[2 * k][c] as f64 - q[2 * k + 1][c] as f64) / (2.0 * H)));
                        let (level, w, m) = basis(r, tsn);
                        for (l, w) in w.iter().enumerate() {
                            for (t, m) in m.iter().enumerate() {
                                let b = (w * m) as f64;
                                if b != 0.0 {
                                    for k in 0..3 {
                                        add(np + 3 * ((level + l) * POLY_TERMS + t) + k, a, js[k].map(|v| COEF * amt * b * v));
                                    }
                                }
                            }
                        }
                    }
                }
                j.iter_mut().filter(|v| !v.is_finite()).for_each(|v| *v = 0.0);
                let t = j.transpose();
                Some((&t * &j, &t * DVector::from_vec(res)))
            });
            let (mut h, mut g) = (DMatrix::zeros(n, n), DVector::zeros(n));
            for (a, b) in parts.into_iter().flatten() {
                h += a;
                g += b;
            }
            for (row, r) in own(&u, true) {
                for &(i, a) in &row {
                    g[i] += a * r;
                    for &(k, b) in &row {
                        h[(i, k)] += a * b;
                    }
                }
            }
            let free: Vec<usize> = (0..n).filter(|&k| !((u[k] <= 0.0 && g[k] > 0.0) || (u[k] >= 1.0 && g[k] < 0.0))).collect();
            let mut gain = 0.0;
            for _ in 0..10 {
                let Some(s) = boxed_step(&h, &g, (mu, 1e-3), &u, &free) else {
                    mu *= 8.0;
                    continue;
                };
                let w: Vec<f64> = u.iter().zip(&s).map(|(u, s)| (u + s).clamp(0.0, 1.0)).collect();
                let c = cost(&w);
                if c < c0 {
                    gain = (c0 - c) / c0;
                    (u, c0) = (w, c);
                    mu = (mu * 0.3f64).max(1e-6);
                    break;
                }
                mu *= 4.0;
            }
            slow = if gain < 1e-3 { slow + 1 } else { 0 };
            if gain == 0.0 || slow >= 3 {
                break;
            }
        }
        (u, c0)
    }

    /// The fitted configuration, or why the ordinary fit is kept.
    pub fn fit(&self) -> Result<Config, String> {
        if self.cams.len() < 400 {
            return Err(format!("only {} colours inside the LUT's range", self.cams.len()));
        }
        let vars = self.vars();
        let nc = vars.look_idx.len() + N_CURVES;
        // The starting values with the film layers turning at `turns` and mixing nothing; and
        // the same with a trace of mixing: with none, the turning points have no slope.
        let start = |turns: [f64; 2]| -> (Vec<f64>, Vec<f64>) {
            let mut u0 = vars.to_unit(&self.cfg);
            for t in turns {
                u0.push((t - TURN.0) / TURN.1);
                u0.extend([0.5; 6]);
            }
            u0.extend([0.5; N_POLY]);
            let mut u = u0.clone();
            for i in 0..FILM_LAYERS {
                for k in 0..6 {
                    let j = nc + 7 * i + 1 + k;
                    u[j] += 2e-3 * ((j * 7919 % 13) as f64 - 6.0) / 6.0;
                }
            }
            (u0, u)
        };
        let lines = roughness_lines(&self.ring_space, 33);
        let steps: Vec<[[f32; 3]; 2]> =
            exposure_sweeps(&self.ring_space, &self.output).iter().flat_map(|(_, s)| s.windows(2).map(|w| [w[0], w[1]]).collect::<Vec<_>>()).collect();
        let sharp_cap = 0.8 * self.stock_roughness;
        // The polynomials' whole domain: 5 radii × 16 angles × 15 levels, denser at the rim.
        let mut domain: Vec<V3> = Vec::new();
        for k in 0..15 {
            let z = 1.02 + 3.96 * k as f64 / 14.0;
            domain.push([0.0, 0.0, z]);
            for r in [0.3, 0.55, 0.75, 0.9, 0.995] {
                domain.extend((0..16).map(|a| {
                    let (s, c) = (std::f64::consts::TAU * a as f64 / 16.0).sin_cos();
                    [r * c, r * s, z]
                }));
            }
        }

        let mut base_terms: Vec<Term> = Vec::new();
        for (i, c) in self.cams.iter().enumerate() {
            let w = if self.is_gray(c) { W_GRAY } else { 1.0 };
            base_terms.push(Term { kind: Kind::Colour(i, w), at: FULL, pts: vec![self.di(c)] });
            base_terms.push(Term { kind: Kind::Colour(i, w * W_OFF), at: OFF, pts: vec![self.di(c)] });
        }
        let noise_term = |c: &Vec3, r: (f64, f64)| -> Option<Term> {
            (r.0 > 1e-6 && r.1 > 1e-6).then(|| Term { kind: Kind::Noise(r), at: FULL, pts: noise_six(c).map(|p| self.di(&p)).to_vec() })
        };
        if self.noise_limit > 0.0 || self.noise_cap.is_some() {
            base_terms.extend(self.noise_pts.iter().zip(self.noise_ref).filter_map(|(c, r)| noise_term(c, *r)));
        }

        // Every start is carried through all its rounds, with its own penalty points: the fit has
        // many near-equal valleys, and which one is closest shows only at the end.
        let run = |turns: [f64; 2]| -> Run {
            let (u0, mut u) = start(turns);
            let mut sets = Sets::default();
            let mut rounds: Vec<(f64, Vec<f64>)> = Vec::new();
            for round in 0..ROUNDS {
                let up = 2f64.powi(round.saturating_sub(3) as i32);
                let nw = W_NOISE * self.noise_limit;
                let cap_w = if self.noise_cap.is_some() { W_NOISE * up } else { 0.0 };
                let lim = Limits {
                    noise: [(self.noise_cap.map_or(NOISE_MARGIN, |c| (c - 0.01).min(NOISE_MARGIN)), nw.max(cap_w)), (NOISE_MARGIN, 0.5 * nw)],
                    fold: W_FOLD * up,
                    sharp: W_SHARP * up,
                    sharp_cap,
                    drop: W_DROP * up,
                    volume: W_VOLUME * up,
                };
                let mut extra: Vec<Term> = Vec::new();
                for (at, set) in sets.folds.iter().enumerate() {
                    extra.extend(set.iter().map(|&i| {
                        let p = self.fold_grid[i];
                        let pts = (0..6).map(|k| {
                            let mut q = p;
                            q[k / 2] += if k % 2 == 0 { 4e-3 } else { -4e-3 };
                            q
                        });
                        Term { kind: Kind::Fold, at: at + LOOKS, pts: pts.collect() }
                    }));
                }
                for (k, at) in [FULL, OFF].into_iter().enumerate() {
                    extra.extend(sets.lines[k].iter().map(|&i| Term { kind: Kind::Sharp, at, pts: lines[i].to_vec() }));
                    extra.extend(sets.drops[k].iter().map(|&i| Term { kind: Kind::Drop, at, pts: steps[i].to_vec() }));
                }
                extra.extend(sets.noise.iter().filter_map(|&i| noise_term(&self.cap_pts[i], self.cap_ref[i])));
                let terms: Vec<&Term> = base_terms.iter().chain(&extra).collect();
                let dom: Vec<V3> = domain.iter().chain(&sets.volume).copied().collect();

                let n = if round == 0 { STEPS.0 } else { STEPS.1 };
                u = self.solve(&vars, &u0, u, &terms, &dom, &lim, n).0;

                // Scans: anything over a limit joins its penalty set.
                let cfg = self.config(&vars, &u);
                let mut over = 0;
                let looks = ELSEWHERE + other_displays(&cfg).len();
                for (at, set) in sets.folds.iter_mut().enumerate().filter(|(at, _)| *at < looks || (*at == BRIGHT && self.tones == Tones::Steered)) {
                    let c = variant(&cfg, at);
                    let near = fold_scan(&c, self.fold_grid, FOLD_MARGIN);
                    if !near.is_empty() {
                        over += self.folds(&c);
                        // Neighbours fold together: a few hundred spread points hold them all, and
                        // the next scan adds any that slip through.
                        let step = near.len().div_ceil(FOLD_POINTS);
                        set.extend(near.into_iter().step_by(step));
                    }
                }
                for (k, at) in [FULL, OFF].into_iter().enumerate() {
                    let d = OpenDrt::new(&variant(&cfg, at));
                    let sharp = sharpness(&d, &lines);
                    over += sharp.iter().filter(|v| **v > 1.05 * self.stock_roughness).count();
                    sets.lines[k].extend((0..lines.len()).filter(|&i| sharp[i] > 0.9 * self.stock_roughness));
                    let falls: Vec<f64> = render(&d, steps.as_flattened())
                        .chunks(2)
                        .map(|o| {
                            let y = [code_nits(&self.output, o[0]), code_nits(&self.output, o[1])];
                            (y[0] - y[1]) / (y[0] + 0.05)
                        })
                        .collect();
                    over += falls.iter().filter(|v| **v > 1.5e-3).count();
                    sets.drops[k].extend((0..steps.len()).filter(|&i| falls[i] > 5e-4));
                }
                if let Some(cap) = self.noise_cap {
                    let r = self.noise_ratios(&cfg);
                    over += r.iter().filter(|v| **v > cap * 1.005).count();
                    sets.noise.extend((0..r.len()).filter(|&i| r[i] > cap - 0.01));
                } else if self.noise_limit > 0.0 {
                    // Without a cap, the finer grid's noisiest colours still count like the
                    // limit's own points: a single colour can be noisy between those.
                    let r = self.noise_ratios(&cfg);
                    over += usize::from(round < 2 && r.iter().any(|v| *v > NOISY_FROM));
                    sets.noise.extend((0..r.len()).filter(|&i| r[i] > NOISY_FROM - 0.1));
                }
                if let Err(e) = self.layers(&vars, &u).poly.prove() {
                    over += 1;
                    if let Unproven::Fold { at, .. } = e {
                        sets.volume.push(at);
                    }
                }
                rounds.push((self.error(&cfg), u.clone()));
                if over == 0 {
                    break;
                }
            }
            (u0, rounds)
        };
        let gates = self.gates();
        let end = |r: &Run| r.1.last().map(|r| self.config(&vars, &r.1));
        // How good a run's end is: its error, and its noisiest colour.
        let grade = |r: &Run| -> f64 {
            let (Some((e, _)), Some(c)) = (r.1.last(), end(r)) else { return f64::MAX };
            e + NOISY * (self.noise_ratios(&c).into_iter().fold(0.0, f64::max) - NOISY_FROM).max(0.0)
        };
        let runs: Vec<Run> = parallel_map(&STARTS, |t| run(*t));
        let mut graded: Vec<(f64, Run)> = runs.into_iter().map(|r| (grade(&r), r)).collect();
        graded.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut runs: Vec<Run> = graded.into_iter().map(|g| g.1).collect();

        // The closest run's last round, if it makes nothing worse than the ordinary fit; then
        // the next run's; then the closest earlier round that doesn't; then the last rounds
        // (the ones held hardest) moved back towards the ordinary fit.
        let mut tries: Vec<Vec<f64>> = runs.iter_mut().filter_map(|r| r.1.pop()).map(|r| r.1).collect();
        let back: Vec<Vec<f64>> = runs
            .iter()
            .zip(&tries)
            .flat_map(|((u0, _), u)| [0.9, 0.75, 0.5].map(|k| u.iter().zip(u0).map(|(a, b)| b + k * (a - b)).collect()))
            .collect();
        let mut earlier: Vec<(f64, Vec<f64>)> = runs.into_iter().flat_map(|r| r.1).collect();
        earlier.sort_by(|a, b| a.0.total_cmp(&b.0));
        tries.extend(earlier.into_iter().map(|r| r.1));
        tries.extend(back);
        let mut why = None;
        for u in tries {
            let c = self.config(&vars, &u);
            match self.problem(&c, &gates) {
                None => return Ok(c),
                Some(w) => why = why.or(Some(w)),
            }
        }
        Err(why.unwrap_or_default())
    }

    fn is_gray(&self, cam: &Vec3) -> bool {
        let g = self.input.xyz_d65_to_rgb() * whites::D65.to_xyz();
        let k = cam.y / g.y;
        (cam - g * k).norm() < 1e-6 * cam.norm()
    }

    fn layers(&self, vars: &Vars, u: &[f64]) -> HueLayers {
        self.config(vars, u).hue_shape.and_then(|h| h.layers).unwrap_or_default()
    }

    /// Brightness noise ratio to the LUT's at every point of the cap's grid.
    fn noise_ratios(&self, cfg: &Config) -> Vec<f64> {
        let d = OpenDrt::new(cfg);
        let blocks: Vec<usize> = (0..self.cap_pts.len()).step_by(64).collect();
        parallel_map(&blocks, |&s| {
            let e = (s + 64).min(self.cap_pts.len());
            let six: Vec<[f32; 3]> = self.cap_pts[s..e].iter().flat_map(noise_six).map(|c| self.di(&c)).collect();
            let lab: Vec<Vec3> = d.apply_all(&six).iter().map(|o| Vec3::from(self.lab(as_f64(*o)))).collect();
            let r = lab.chunks(6).zip(&self.cap_ref[s..e]);
            r.map(|(v, r)| if r.0 > 1e-6 { noise_of(v).0 / r.0 } else { 0.0 }).collect::<Vec<_>>()
        })
        .concat()
    }

    /// Mean ΔE over the training colours.
    pub fn error(&self, cfg: &Config) -> f64 {
        let d = OpenDrt::new(cfg);
        let o = render(&d, &self.cams.iter().map(|c| self.di(c)).collect::<Vec<_>>());
        let e: Vec<f64> = o.iter().zip(self.targets).map(|(o, t)| self.scorer.delta(&self.xyz(as_f64(*o)), t)).collect();
        e.iter().map(|v| if v.is_finite() { *v } else { 1e3 }).sum::<f64>() / e.len() as f64
    }

    fn folds(&self, c: &Config) -> usize {
        fold_scan(c, self.fold_grid, 0.0).len()
    }

    /// Folds under each stock tonescale (0 if they don't matter).
    fn tone_folds(&self, c: &Config) -> [usize; 13] {
        TONES.map(|t| if self.tones == Tones::Ignored { 0 } else { self.folds(&with_tone(c, t)) })
    }

    fn gates(&self) -> Gates {
        let (on, no) = (self.cfg, off(&self.cfg));
        Gates {
            error: self.error(&on),
            folds: AMOUNTS.map(|a| self.folds(&at_amount(&on, a))),
            displays: other_displays(&on).iter().map(|d| self.folds(&d.1)).collect(),
            tones: self.tone_folds(&on),
            reversals: [&on, &no].map(|c| exposure_reversals(c, &self.ring_space, &self.output).len()),
            sharp: [&on, &no].map(|c| roughness(c, &self.ring_space, 33).max(1.1 * self.stock_roughness)),
            cap: self.noise_cap.map(|c| (1.01 * c).max(self.noise_ratios(&on).into_iter().fold(0.0, f64::max))),
        }
    }

    /// What `c` does worse than the ordinary fit; None if nothing.
    fn problem(&self, c: &Config, g: &Gates) -> Option<String> {
        let l = c.hue_shape.and_then(|h| h.layers)?;
        if !l.film.is_valid() {
            return Some("a film layer that folds".into());
        }
        if let Err(e) = l.poly.prove() {
            return Some(format!("polynomials: {e}"));
        }
        if self.error(c) >= g.error {
            return Some("no closer to the LUT".into());
        }
        for (a, n) in AMOUNTS.into_iter().zip(g.folds) {
            if self.folds(&at_amount(c, a)) > n {
                return Some(format!("folds at Hue Shaping Amount {a}"));
            }
        }
        for ((name, c), n) in other_displays(c).iter().zip(&g.displays) {
            if self.folds(c) > *n {
                return Some(format!("folds on another display ({name})"));
            }
        }
        for ((t, n), now) in TONES.into_iter().zip(g.tones).zip(self.tone_folds(c)) {
            if now > n {
                return Some(format!("folds with tonescale preset {t}"));
            }
        }
        for (i, c) in [c, &off(c)].into_iter().enumerate() {
            if roughness(c, &self.ring_space, 33) > g.sharp[i] {
                return Some("sharper transitions than the stock looks".into());
            }
            if exposure_reversals(c, &self.ring_space, &self.output).len() > g.reversals[i] {
                return Some("luminance falling with exposure".into());
            }
        }
        if g.cap.is_some_and(|m| self.noise_ratios(c).into_iter().fold(0.0, f64::max) > m) {
            return Some("brightness noise above the cap".into());
        }
        None
    }
}

/// Amounts and tonescale presets the folds are counted at.
const AMOUNTS: [f32; 5] = [1.0, 0.75, 0.5, 0.25, 0.0];
const TONES: [usize; 13] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];

/// What the ordinary fit does, that the new one may not do worse.
struct Gates {
    error: f64,
    folds: [usize; 5],
    displays: Vec<usize>,
    tones: [usize; 13],
    /// With Hue Shaping on, and off.
    reversals: [usize; 2],
    sharp: [f64; 2],
    cap: Option<f64>,
}

/// `c` shown with a stock tonescale at 10 nits, as the DCTL's Tonescale Preset menu does it (D72).
pub(crate) fn with_tone(c: &Config, tonescale: usize) -> Config {
    let mut c = *c;
    c.tonescale = ToneParams::preset(tonescale).map(|tone| Tonescale { tone, grey_nits: 10.0 });
    c
}
