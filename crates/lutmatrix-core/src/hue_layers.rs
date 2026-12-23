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
use lutmatrix_opendrt::poly::{Unproven, POLY_LEVELS, POLY_TERMS};
use lutmatrix_opendrt::shape::HUE_SHAPE_NC;
use lutmatrix_opendrt::spline::move_ratios;
use lutmatrix_opendrt::{Config, HueLayers, LookParams, OpenDrt, ToneParams};
use nalgebra::{DMatrix, DVector};

use crate::difference::Scorer;
use crate::hue_spline::{second_difference, six_det, uniform, weights, V3};
use crate::math::{whites, Vec3};
use crate::opendrt_match::{camera_noise, code_nits, exposure_reversals, exposure_sweeps, fold_scan, noise_response, parallel_map, roughness, roughness_lines, to_di, Vars, FOLD_MARGIN};
use crate::sample::{hue_ring, RingLimit, Settings};
use crate::spaces::{InputSpace, OutputSpace};

/// Rounds of scan and refit; LM steps in the first and in later ones.
const ROUNDS: usize = 9;
const STEPS: (usize, usize) = (50, 30);
/// Turning points the film layers start from, in stops from middle gray: every pair is
/// tried in the first round and the closest carried on.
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
const PULL: (f64, f64) = (0.3, 1.5);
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

pub(crate) struct LayerFit<'a> {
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
    pub threads: usize,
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

/// How a point is rendered: Hue Shaping at full, half, or off; then, at full, with each
/// stock tonescale (index − 2).
type At = usize;
const FULL: At = 0;
const HALF: At = 1;
const OFF: At = 2;
const VARIANTS: usize = 3 + 13;

fn variant(c: &Config, at: At) -> Config {
    match at {
        FULL => *c,
        HALF => at_amount(c, 0.5),
        OFF => off(c),
        t => with_tone(c, t - OFF),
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
    folds: [BTreeSet<usize>; VARIANTS],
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

/// Per level and term, the polynomial basis at the state before the polynomials.
fn poly_basis(r: [f32; 3], tsn: f32) -> [f64; POLY_LEVELS * POLY_TERMS] {
    // The shift is linear in the coefficients: read the basis off unit coefficients.
    let mut o = [0.0; POLY_LEVELS * POLY_TERMS];
    let mut p = lutmatrix_opendrt::HuePoly::default();
    for t in 0..POLY_TERMS {
        // Three levels at a time: one per output.
        for l0 in (0..POLY_LEVELS).step_by(3) {
            for k in 0..3.min(POLY_LEVELS - l0) {
                p.c[l0 + k][t][k] = 1.0;
            }
            let s = p.shift(r, tsn, 1.0);
            for k in 0..3.min(POLY_LEVELS - l0) {
                o[(l0 + k) * POLY_TERMS + t] = s[k] as f64;
                p.c[l0 + k][t][k] = 0.0;
            }
        }
    }
    o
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
        let mut v = Vars::new(self.frozen);
        let info = LookParams::info();
        v.look_idx.retain(|&i| !info[i].name.starts_with("tn_") && !info[i].name.starts_with("cwp"));
        v.grey = false;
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
                    let p = if k < np { PULL.0 } else { PULL.1 };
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
            rows.extend(parallel_map(dom, self.threads, |&[x, y, z]| {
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
        let codes = |d: &Drts, t: &Term| -> Vec<V3> { t.pts.iter().map(|p| as_f64(d.get(t.at).apply(*p))).collect() };
        let cost = |u: &[f64]| -> f64 {
            let d = Drts::new(&self.config(vars, u), &used);
            let a: f64 = parallel_map(terms, self.threads, |t| self.residuals(t.kind, &codes(&d, t), lim).iter().map(|v| v * v).sum::<f64>()).iter().sum();
            a + own(u, false).iter().map(|r| r.1 * r.1).sum::<f64>()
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
            // Slopes of a point's code by every unknown, added to rows with `g`[row]·code.
            let point = |t: &Term, p: [f32; 3], o: &V3, g: &[V3], rows: &mut [Vec<f64>]| {
                let mut add = |k: usize, s: V3| {
                    for (row, g) in rows.iter_mut().zip(g) {
                        row[k] += g[0] * s[0] + g[1] * s[1] + g[2] * s[2];
                    }
                };
                // With Hue Shaping off, only the look matters.
                for (k, (h, m)) in moved.iter().enumerate().take(if t.at == OFF { nl } else { np }) {
                    let q = as_f64(m.get(t.at).apply(p));
                    add(k, std::array::from_fn(|c| (q[c] - o[c]) / h));
                }
                if t.at == OFF {
                    return;
                }
                let (d, amt) = (d.get(t.at), if t.at == HALF { 0.5 } else { 1.0 });
                let (r, tsn) = d.ratios(p);
                let js: [V3; 3] = std::array::from_fn(|k| {
                    let f = |s: f64| {
                        let mut e = [0f64; 3];
                        e[k] = s;
                        as_f64(d.from_ratios(move_ratios(r, e[0] as f32, e[1] as f32), tsn * (e[2] as f32).exp2()))
                    };
                    let (a, b) = (f(H), f(-H));
                    std::array::from_fn(|c| (a[c] - b[c]) / (2.0 * H))
                });
                let (r, tsn) = bare.get(t.at).ratios(p);
                for (i, b) in poly_basis(r, tsn).into_iter().enumerate() {
                    if b != 0.0 {
                        for k in 0..3 {
                            add(np + 3 * i + k, js[k].map(|v| COEF * amt * b * v));
                        }
                    }
                }
            };
            let block = 128;
            let starts: Vec<usize> = (0..terms.len()).step_by(block).collect();
            let parts: Vec<Option<(DMatrix<f64>, DVector<f64>)>> = parallel_map(&starts, self.threads, |&s| {
                let (mut j, mut res) = (Vec::new(), Vec::new());
                for t in &terms[s..(s + block).min(terms.len())] {
                    let o = codes(&d, t);
                    let r = self.residuals(t.kind, &o, lim);
                    let act: Vec<usize> = (0..3).filter(|&a| r[a] != 0.0).collect();
                    if act.is_empty() {
                        continue;
                    }
                    let mut rows = vec![vec![0.0; n]; act.len()];
                    for (k, p) in t.pts.iter().enumerate() {
                        // Slopes of the residuals by this point's code.
                        let mut g = vec![[0.0; 3]; act.len()];
                        for c in 0..3 {
                            let (mut a, mut b) = (o.clone(), o.clone());
                            a[k][c] += 1e-6;
                            b[k][c] -= 1e-6;
                            let (a, b) = (self.residuals(t.kind, &a, lim), self.residuals(t.kind, &b, lim));
                            for (g, &i) in g.iter_mut().zip(&act) {
                                g[c] = (a[i] - b[i]) / 2e-6;
                            }
                        }
                        if g.iter().flatten().any(|v| *v != 0.0) {
                            point(t, *p, &o[k], &g, &mut rows);
                        }
                    }
                    j.extend(rows.into_iter().flatten().map(|v| if v.is_finite() { v } else { 0.0 }));
                    res.extend(act.iter().map(|&a| r[a]));
                }
                if res.is_empty() {
                    return None;
                }
                let j = DMatrix::from_row_slice(res.len(), n, &j);
                Some((j.tr_mul(&j), j.tr_mul(&DVector::from_vec(res))))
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
                let a = DMatrix::from_fn(free.len(), free.len(), |x, y| {
                    h[(free[x], free[y])] + if x == y { mu * (h[(free[x], free[x])] + 1e-3) } else { 0.0 }
                });
                let Some(ch) = a.cholesky() else {
                    mu *= 8.0;
                    continue;
                };
                let s = ch.solve(&DVector::from_iterator(free.len(), free.iter().map(|&k| g[k])));
                let mut w = u.clone();
                for (x, &k) in free.iter().enumerate() {
                    w[k] = (w[k] - s[x]).clamp(0.0, 1.0);
                }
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
        let (mut u0, mut u) = start(STARTS[0]);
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
            let pts = (0..6).map(|k| {
                let mut p = *c;
                p[k / 2] += camera_noise(c[k / 2]) * if k % 2 == 0 { 1.0 } else { -1.0 };
                self.di(&p)
            });
            (r.0 > 1e-6 && r.1 > 1e-6).then(|| Term { kind: Kind::Noise(r), at: FULL, pts: pts.collect() })
        };
        if self.noise_limit > 0.0 || self.noise_cap.is_some() {
            base_terms.extend(self.noise_pts.iter().zip(self.noise_ref).filter_map(|(c, r)| noise_term(c, *r)));
        }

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
                    Term { kind: Kind::Fold, at, pts: pts.collect() }
                }));
            }
            for (k, at) in [FULL, OFF].into_iter().enumerate() {
                extra.extend(sets.lines[k].iter().map(|&i| Term { kind: Kind::Sharp, at, pts: lines[i].to_vec() }));
                extra.extend(sets.drops[k].iter().map(|&i| Term { kind: Kind::Drop, at, pts: steps[i].to_vec() }));
            }
            extra.extend(sets.noise.iter().filter_map(|&i| noise_term(&self.cap_pts[i], self.cap_ref[i])));
            let terms: Vec<&Term> = base_terms.iter().chain(&extra).collect();
            let dom: Vec<V3> = domain.iter().chain(&sets.volume).copied().collect();

            let solve = |u0: &[f64], u: Vec<f64>, steps: usize| self.solve(&vars, u0, u, &terms, &dom, &lim, steps);
            if round == 0 {
                let mut best = f64::INFINITY;
                for t in STARTS {
                    let (a, b) = start(t);
                    let (b, c) = solve(&a, b, STEPS.0);
                    if c < best {
                        (u0, u, best) = (a, b, c);
                    }
                }
            } else {
                u = solve(&u0, u, STEPS.1).0;
            }

            // Scans: anything over a limit joins its penalty set.
            let cfg = self.config(&vars, &u);
            let mut over = 0;
            for (at, set) in sets.folds.iter_mut().enumerate() {
                let c = variant(&cfg, at);
                let near = fold_scan(&c, self.fold_grid, FOLD_MARGIN, self.threads);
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
                let sharp = parallel_map(&lines, self.threads, |l| {
                    let o = l.map(|p| as_f64(d.apply(p)));
                    (0..3).filter_map(|c| second_difference(&o, c)).fold(0.0f64, |m, v| m.max(v.abs()))
                });
                over += sharp.iter().filter(|v| **v > 1.05 * self.stock_roughness).count();
                sets.lines[k].extend((0..lines.len()).filter(|&i| sharp[i] > 0.9 * self.stock_roughness));
                let falls = parallel_map(&steps, self.threads, |s| {
                    let y = s.map(|p| code_nits(&self.output, d.apply(p)));
                    (y[0] - y[1]) / (y[0] + 0.05)
                });
                over += falls.iter().filter(|v| **v > 1.5e-3).count();
                sets.drops[k].extend((0..steps.len()).filter(|&i| falls[i] > 5e-4));
            }
            if let Some(cap) = self.noise_cap {
                let r = self.noise_ratios(&cfg);
                over += r.iter().filter(|v| **v > cap * 1.005).count();
                sets.noise.extend((0..r.len()).filter(|&i| r[i] > cap - 0.01));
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

        // The closest round that makes nothing worse than the ordinary fit; if none does, the
        // last one (the one held hardest) moved back towards it.
        let gates = self.gates();
        let last = self.problem(&self.config(&vars, &u), &gates);
        let Some(why) = last else { return Ok(self.config(&vars, &u)) };
        rounds.pop();
        rounds.sort_by(|a, b| a.0.total_cmp(&b.0));
        let back = [0.9, 0.75, 0.5].map(|k| u.iter().zip(&u0).map(|(a, b)| b + k * (a - b)).collect::<Vec<f64>>());
        for w in rounds.into_iter().map(|r| r.1).chain(back) {
            let c = self.config(&vars, &w);
            if self.problem(&c, &gates).is_none() {
                return Ok(c);
            }
        }
        Err(why)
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
        let f = |c: &Vec3| Vec3::from(self.lab(as_f64(d.apply(self.di(c)))));
        parallel_map(&(0..self.cap_pts.len()).collect::<Vec<_>>(), self.threads, |&i| {
            let l = self.cap_ref[i].0;
            if l > 1e-6 { noise_response(&f, &self.cap_pts[i]).0 / l } else { 0.0 }
        })
    }

    /// Mean ΔE over the training colours.
    pub fn error(&self, cfg: &Config) -> f64 {
        let d = OpenDrt::new(cfg);
        let e = parallel_map(&(0..self.cams.len()).collect::<Vec<_>>(), self.threads, |&i| {
            self.scorer.delta(&self.xyz(as_f64(d.apply(self.di(&self.cams[i])))), &self.targets[i])
        });
        e.iter().map(|v| if v.is_finite() { *v } else { 1e3 }).sum::<f64>() / e.len() as f64
    }

    fn folds(&self, c: &Config) -> usize {
        fold_scan(c, self.fold_grid, 0.0, self.threads).len()
    }

    fn gates(&self) -> Gates {
        let (on, no) = (self.cfg, off(&self.cfg));
        Gates {
            error: self.error(&on),
            folds: AMOUNTS.map(|a| self.folds(&at_amount(&on, a))),
            tones: TONES.map(|t| self.folds(&with_tone(&on, t))),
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
        for (t, n) in TONES.into_iter().zip(g.tones) {
            if self.folds(&with_tone(c, t)) > n {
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
    tones: [usize; 13],
    /// With Hue Shaping on, and off.
    reversals: [usize; 2],
    sharp: [f64; 2],
    cap: Option<f64>,
}

/// `c` with a stock tonescale at 10 nits, as the DCTL's Tonescale Preset menu gives it.
fn with_tone(c: &Config, tonescale: usize) -> Config {
    let mut c = *c;
    if let Some(t) = ToneParams::preset(tonescale) {
        t.apply_to(&mut c.look);
    }
    c.grey_nits = 10.0;
    c
}
