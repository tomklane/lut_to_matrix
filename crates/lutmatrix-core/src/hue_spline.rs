//! Fits Hue Shaping's TPS3D part (`lutmatrix_opendrt::spline`, DECISIONS.md D56) to a LUT,
//! after everything else is fitted and with all of it fixed.
//!
//! The shift the spline makes is linear in its 384 unknowns, so this is a Gauss–Newton
//! least-squares fit with exact chain-rule Jacobians: colour error, plus the thin-plate
//! bending energy, plus one-sided penalties that keep artifacts out:
//! - noise: brightness and colour noise against the LUT's (D53, D55);
//! - folds of the whole OpenDRT (D51), and of the spline's own map, whatever tonescale
//!   follows it;
//! - transitions sharper than the stock looks';
//! - luminance falling as exposure rises.
//!
//! Penalised points are found by scanning, added, and the fit repeated until the scans are
//! clean. The finished spline is then checked as a whole ([`accept`]) and weakened, or
//! dropped, if anything got worse.

// Small fixed-size matrix code reads best with indices.
#![allow(clippy::needless_range_loop)]

use lutmatrix_opendrt::spline::{move_ratios, HUE_SPLINE_CENTRES, HUE_SPLINE_E2, HUE_SPLINE_N, HUE_SPLINE_PER_STOP, HUE_SPLINE_STOPS};
use lutmatrix_opendrt::{Config, HueSpline, OpenDrt};
use nalgebra::{DMatrix, DVector};

use crate::difference::{xyz_nits_to_ictcp, Metric, Scorer};
use crate::math::Vec3;
use crate::opendrt_match::{code_nits, exposure_reversals, exposure_sweeps, fold_scan, noise_of, noise_six, open_ended, other_displays, roughness, roughness_lines, to_di, FOLD_MARGIN};
use crate::sample::{hue_ring, RingLimit, Settings};
use crate::spaces::{InputSpace, OutputSpace};
use crate::work::{parallel_map, render};

/// Bending energy weight, per training colour.
const BENDING: f64 = 0.03;
/// Free coefficients per output: the affine part (x, y), and the weights less the four
/// combinations a thin-plate spline excludes.
const M: usize = HUE_SPLINE_N - 4 + 2;
/// Rounds of scan and refit, and Gauss–Newton steps in each.
const ROUNDS: usize = 12;
const STEPS: usize = 10;
/// Penalty weights: fold determinant, the spline's own determinant, second difference,
/// relative luminance drop per ⅛ stop.
const W_FOLD: f64 = 300.0;
const W_OWN: f64 = 60.0;
const W_SHARP: f64 = 100.0;
const W_DROP: f64 = 1500.0;
/// The spline's own map keeps at least this fraction of the identity's volume.
const OWN_MARGIN: f64 = 0.15;
/// Step of the numeric derivatives with respect to the shift.
const H: f64 = 4e-3;

pub(crate) type V3 = [f64; 3];

pub(crate) struct SplineFit<'a> {
    pub cfg: Config,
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
    /// `MatchSettings::hue_shape_noise` and `noise_cap`.
    pub noise_limit: f64,
    pub noise_cap: Option<f64>,
    pub fold_grid: &'a [[f32; 3]],
    pub stock_roughness: f64,
}

/// Training colours, camera-linear: 36 hues × 10–95 % of the camera limit × −6…+7 stops.
pub(crate) fn training(input: &InputSpace, ring_space: &InputSpace, output: &OutputSpace) -> Vec<Vec3> {
    let to_cam = input.xyz_d65_to_rgb();
    let st = Settings {
        hues: 36,
        saturations: vec![0.1, 0.25, 0.4, 0.6, 0.8, 0.95],
        ring_limit: RingLimit::Camera,
        ..Settings::default()
    };
    let ring = |s: i32| hue_ring(&st, ring_space, output, 0.18 * 2f64.powi(s));
    (-6..=7).flat_map(ring).map(|(_, x)| to_cam * x).filter(|c| c.min() >= -1e-9).collect()
}

/// A near-uniform colour space for the residuals: CIELAB, or ICtCp scaled to ΔE ITP.
pub(crate) fn uniform(s: &Scorer, xyz: &Vec3) -> Vec3 {
    match s.metric {
        Metric::DeltaEItp => {
            let i = xyz_nits_to_ictcp(xyz);
            Vec3::new(720.0 * i.x, 360.0 * i.y, 720.0 * i.z)
        }
        _ => crate::difference::xyz_to_lab(xyz, &s.lab_white),
    }
}

/// Turns a difference in [`uniform`] into one whose length is about the metric's ΔE at the
/// target (CIEDE2000's lightness, chroma and hue weights).
pub(crate) fn weights(s: &Scorer, t: &Vec3) -> [V3; 3] {
    if s.metric == Metric::DeltaEItp {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    let (c, h) = (t.y.hypot(t.z), t.z.atan2(t.y));
    let l2 = (t.x - 50.0).powi(2);
    let sl = 1.0 + 0.015 * l2 / (20.0 + l2).sqrt();
    let (sc, sh) = (1.0 + 0.045 * c, 1.0 + 0.015 * c);
    [[1.0 / sl, 0.0, 0.0], [0.0, h.cos() / sc, h.sin() / sc], [0.0, -h.sin() / sh, h.cos() / sh]]
}

/// A point the spline acts on: its state (ratios, norm) and the reduced basis there.
#[derive(Clone, Default)]
struct Pt {
    r: [f32; 3],
    tsn: f32,
    b: Vec<f64>,
}

struct Basis {
    radius: f64,
    /// Null space of the thin-plate side conditions, N × (N − 4).
    z: DMatrix<f64>,
}

fn coords(r: [f32; 3], tsn: f32, radius: f64) -> V3 {
    let r = r.map(|v| v as f64);
    let stops = ((tsn as f64).max(1e-10) / 0.18).log2().clamp(-HUE_SPLINE_STOPS as f64, HUE_SPLINE_STOPS as f64);
    [(r[0] - r[2]) / radius, (r[1] - (r[0] + r[2]) / 2.0) / radius, HUE_SPLINE_PER_STOP as f64 * stops]
}

/// Kernel value of every control point at `x`, and its derivatives by x, y, s.
fn kernels(x: &V3) -> [Vec<f64>; 4] {
    let mut o: [Vec<f64>; 4] = std::array::from_fn(|_| Vec::with_capacity(HUE_SPLINE_N));
    for c in &HUE_SPLINE_CENTRES {
        let c = c.map(|v| v as f64);
        let (dx, dy, ds) = (x[0] - c[0], x[1] - c[1], x[2] - c[2]);
        let z = ds * ds + HUE_SPLINE_E2 as f64;
        let (r1, r0) = ((dx * dx + dy * dy + z).sqrt(), (c[0] * c[0] + c[1] * c[1] + z).sqrt());
        o[0].push(r1 - r0);
        o[1].push(dx / r1);
        o[2].push(dy / r1);
        o[3].push(ds / r1 - ds / r0);
    }
    o
}

impl Basis {
    fn new(radius: f64) -> Basis {
        let c = |i: usize, j: usize| if j == 0 { 1.0 } else { HUE_SPLINE_CENTRES[i][j - 1] as f64 };
        let n = HUE_SPLINE_N;
        let full = DMatrix::from_fn(n, n, |i, j| if j < 4 { c(i, j) } else { (i == j) as u8 as f64 });
        Basis { radius, z: full.qr().q().columns(4, n - 4).into_owned() }
    }

    /// Bending energy matrix of the reduced weights (positive semidefinite).
    fn energy(&self) -> DMatrix<f64> {
        let n = HUE_SPLINE_N;
        let k = DMatrix::from_fn(n, n, |i, j| {
            let d2: f32 = (0..3).map(|a| (HUE_SPLINE_CENTRES[i][a] - HUE_SPLINE_CENTRES[j][a]).powi(2)).sum();
            -((d2 + HUE_SPLINE_E2) as f64).sqrt()
        });
        self.z.transpose() * k * &self.z
    }

    fn reduce(&self, x: f64, y: f64, k: Vec<f64>) -> Vec<f64> {
        let mut b = vec![x, y];
        b.extend(self.z.tr_mul(&DVector::from_vec(k)).iter());
        b
    }

    fn at(&self, r: [f32; 3], tsn: f32) -> Vec<f64> {
        let x = coords(r, tsn, self.radius);
        let [k, ..] = kernels(&x);
        self.reduce(x[0], x[1], k)
    }

    /// The spline of the reduced coefficients.
    fn spline(&self, th: &[V3]) -> HueSpline {
        let w = std::array::from_fn(|i| std::array::from_fn(|k| (0..M - 2).map(|j| self.z[(i, j)] * th[j + 2][k]).sum()));
        HueSpline::new(self.radius as f32, [th[0].map(|v| v as f32), th[1].map(|v| v as f32)], &w)
    }
}

fn dot(b: &[f64], th: &[V3]) -> V3 {
    let mut o = [0.0; 3];
    for (b, t) in b.iter().zip(th) {
        for k in 0..3 {
            o[k] += b * t[k];
        }
    }
    o
}

/// The spline's own map at one state, for its fold check: the volume change of the colour
/// `norm·ratios` per change of (u, v, stops), over the identity's. `d`: the shift; `j[a]`:
/// its derivative by u, v, stop. 1 for no shift; ≤ 0 is a fold.
fn own_volume(u: f64, v: f64, d: &V3, j: &[V3; 3]) -> f64 {
    let ln2 = std::f64::consts::LN_2;
    // Ratios sit on the sphere of radius √3: the mean follows from u, v.
    let m = (1.0 - u * u / 6.0 - 2.0 * v * v / 9.0).max(0.02).sqrt();
    let p = [u + d[0], v + d[1], m];
    let base = [[1.0, 0.0, -u / (6.0 * m)], [0.0, 1.0, -2.0 * v / (9.0 * m)], [0.0; 3]];
    let c: [V3; 3] = std::array::from_fn(|a| {
        let g = ln2 * (j[a][2] + (a == 2) as u8 as f64);
        [base[a][0] + j[a][0] + g * p[0], base[a][1] + j[a][1] + g * p[1], base[a][2] + g * p[2]]
    });
    let det = c[0][0] * (c[1][1] * c[2][2] - c[1][2] * c[2][1]) - c[0][1] * (c[1][0] * c[2][2] - c[1][2] * c[2][0])
        + c[0][2] * (c[1][0] * c[2][1] - c[1][1] * c[2][0]);
    det * m / ln2
}

/// Shift and its derivatives (by u, v, stop) of `s` at a state, times `amt`.
fn shift_and_slopes(s: &HueSpline, r: [f32; 3], tsn: f32, amt: f64) -> (f64, f64, V3, [V3; 3]) {
    let radius = s.radius as f64;
    let x = coords(r, tsn, radius);
    let ks = kernels(&x);
    let per = [1.0 / radius, 1.0 / radius, HUE_SPLINE_PER_STOP as f64];
    let sum = |k: &[f64]| -> V3 {
        let mut f = [0.0; 3];
        for (k, w) in k.iter().zip(&s.w) {
            for a in 0..3 {
                f[a] += k * w[a] as f64;
            }
        }
        std::array::from_fn(|a| f[a] * s.step[a] as f64)
    };
    let aff = |a: usize, k: usize| s.affine[a][k] as f64;
    let f = sum(&ks[0]);
    let d = std::array::from_fn(|k| amt * (f[k] + aff(0, k) * x[0] + aff(1, k) * x[1]));
    let j = std::array::from_fn(|a| {
        let g = sum(&ks[a + 1]);
        std::array::from_fn(|k| amt * per[a] * (g[k] + if a < 2 { aff(a, k) } else { 0.0 }))
    });
    (x[0] * radius, x[1] * radius, d, j)
}

/// The penalty sets, as point lists (grown round by round).
#[derive(Default)]
struct Sets {
    folds: std::collections::BTreeSet<usize>,
    /// Folds with the Hue Shaping Amount slider at a half.
    half_folds: std::collections::BTreeSet<usize>,
    own: std::collections::BTreeSet<usize>,
    lines: std::collections::BTreeSet<usize>,
    drops: std::collections::BTreeSet<usize>,
}

impl SplineFit<'_> {
    fn di(&self, cam: &Vec3) -> [f32; 3] {
        to_di(&(self.input.rgb_to_xyz_d65() * *cam))
    }

    fn lab(&self, xyz: &Vec3) -> Vec3 {
        crate::difference::xyz_to_lab(xyz, &self.scorer.lab_white)
    }

    fn xyz(&self, code: [f32; 3]) -> Vec3 {
        self.output.rgb_to_xyz() * self.output.decode(&Vec3::new(code[0] as f64, code[1] as f64, code[2] as f64))
    }

    /// The spline, or why there is none.
    pub fn fit(&self) -> Result<HueSpline, String> {
        let drt = OpenDrt::new(&self.cfg);
        // Without the final clamp, for folds.
        let open_drt = OpenDrt::new(&open_ended(&self.cfg));
        let half_drt = OpenDrt::new(&half(&self.cfg));
        let (cams, targets) = (self.cams, self.targets);
        if cams.len() < 400 {
            return Err(format!("only {} colours inside the LUT's range", cams.len()));
        }
        let states: Vec<([f32; 3], f32)> = cams.iter().map(|c| drt.ratios(self.di(c))).collect();
        let radius = states.iter().map(|(r, t)| coords(*r, *t, 1.0)).map(|x| x[0].hypot(x[1])).fold(0.0, f64::max).max(0.1);
        let basis = Basis::new(radius);
        let energy = basis.energy();
        let pt = |di: [f32; 3]| -> Pt {
            let (r, tsn) = drt.ratios(di);
            Pt { r, tsn, b: basis.at(r, tsn) }
        };
        let pts = |v: &[[f32; 3]]| -> Vec<Pt> { parallel_map(v, |p| pt(*p)) };
        let train = pts(&cams.iter().map(|c| self.di(c)).collect::<Vec<_>>());
        // Noise points: six neighbours each (± one sigma of camera noise per channel).
        let noise_w = 20.0 * self.noise_limit;
        let use_noise = noise_w > 0.0 || self.noise_cap.is_some();
        let keep: Vec<usize> = (0..self.noise_pts.len())
            .filter(|i| use_noise && self.noise_ref[*i].0 > 1e-6 && self.noise_ref[*i].1 > 1e-6)
            // Every point with a cap (it holds the worst colour); a third otherwise.
            .filter(|i| self.noise_cap.is_some() || i % 3 == 0)
            .collect();
        let six: Vec<[f32; 3]> = keep
            .iter()
            .flat_map(|&i| {
                let c = self.noise_pts[i];
                noise_six(&c)
            })
            .map(|c| self.di(&c))
            .collect();
        let noise_pts = pts(&six);

        let moved = |p: &Pt, d: V3| -> ([f32; 3], f32) { (move_ratios(p.r, d[0] as f32, d[1] as f32), p.tsn * (d[2] as f32).exp2()) };
        // The codes of neighbouring points, each with the spline's shift there.
        let codes_of = |d: &OpenDrt, p: &[Pt], th: &[V3]| -> Vec<[f32; 3]> { d.from_ratios_all(&p.iter().map(|p| moved(p, dot(&p.b, th))).collect::<Vec<_>>()) };
        let codes = |p: &[Pt], th: &[V3]| codes_of(&drt, p, th);
        // A function of the code at a point, with its derivative by the shift: [by output][by shift].
        let slopes = |drt: &OpenDrt, p: &Pt, d: V3, f: &dyn Fn([f32; 3]) -> V3| -> (V3, [V3; 3]) {
            let at: [([f32; 3], f32); 7] = std::array::from_fn(|i| {
                let mut e = d;
                if i < 6 {
                    e[i / 2] += if i % 2 == 0 { H } else { -H };
                }
                moved(p, e)
            });
            let o: Vec<V3> = drt.from_ratios_all(&at).into_iter().map(f).collect();
            (o[6], std::array::from_fn(|c| std::array::from_fn(|k| (o[2 * k][c] - o[2 * k + 1][c]) / (2.0 * H))))
        };
        let as_f64 = |c: [f32; 3]| c.map(|v| v as f64);
        let lab_of = |c: [f32; 3]| -> V3 { self.lab(&self.xyz(c)).into() };
        let uni_of = |c: [f32; 3]| -> V3 { uniform(&self.scorer, &self.xyz(c)).into() };

        // The spline's own fold check: every state on the fold grid, and 15 % beyond it.
        let grid_states: Vec<([f32; 3], f32)> = parallel_map(self.fold_grid, |p| drt.ratios(*p));
        let own_states: Vec<([f32; 3], f32)> = grid_states
            .iter()
            .step_by(3)
            .flat_map(|&(r, t)| {
                let out = r.map(|v| 1.0 + 1.15 * (v - 1.0));
                [(r, t), (out, t)]
            })
            .collect();
        let lines = roughness_lines(&self.ring_space, 33);
        let sharp_cap = (0.8 * self.stock_roughness).max(roughness(&self.cfg, &self.ring_space, 33));

        // Neighbouring exposures of the reversal check's sweeps.
        let steps: Vec<[[f32; 3]; 2]> =
            exposure_sweeps(&self.ring_space, &self.output).iter().flat_map(|(_, s)| s.windows(2).map(|w| [w[0], w[1]]).collect::<Vec<_>>()).collect();
        // Relative luminance drop from the first code to the second.
        let drop = |a: [f32; 3], b: [f32; 3]| -> f64 {
            let (a, b) = (code_nits(&self.output, a), code_nits(&self.output, b));
            (a - b) / (a + 0.05)
        };

        let n_train = train.len() as f64;
        let mut th = vec![[0.0; 3]; M];
        let mut sets = Sets::default();
        for round in 0..ROUNDS {
            let up = 2f64.powi(round.saturating_sub(3) as i32);
            let (w_fold, w_own, w_sharp, w_drop) = (W_FOLD * up, W_OWN * up, W_SHARP * up, W_DROP * up);
            let cap_w = if self.noise_cap.is_some() { 20.0 * up } else { 0.0 };
            // (brightness target, weight), (colour target, weight).
            let nb = (self.noise_cap.map_or(1.05, |c| (c - 0.01).min(1.05)), noise_w.max(cap_w));
            let nc = (1.05, 0.5 * noise_w);
            let around = |set: &std::collections::BTreeSet<usize>| -> Vec<[f32; 3]> {
                set.iter()
                    .flat_map(|&i| {
                        let p = self.fold_grid[i];
                        (0..6).map(move |k| {
                            let mut q = p;
                            q[k / 2] += if k % 2 == 0 { 4e-3 } else { -4e-3 };
                            q
                        })
                    })
                    .collect()
            };
            let mut fold_six: Vec<Pt> = pts(&around(&sets.folds));
            // At half amount: the state with half the curves, and half the shift.
            fold_six.extend(parallel_map(&around(&sets.half_folds), |p| {
                let (r, tsn) = half_drt.ratios(*p);
                Pt { r, tsn, b: basis.at(r, tsn).into_iter().map(|v| 0.5 * v).collect() }
            }));
            let line_pts: Vec<Pt> = pts(&sets.lines.iter().flat_map(|&i| lines[i]).collect::<Vec<_>>());
            let step_pts: Vec<Pt> = pts(&sets.drops.iter().flat_map(|&i| steps[i]).collect::<Vec<_>>());
            // Own-map points: the basis and its three slopes.
            let own_idx: Vec<usize> = sets.own.iter().copied().collect();
            let own: Vec<(f64, f64, [Vec<f64>; 4])> = parallel_map(&own_idx, |&i| {
                let (r, t) = own_states[i];
                let x = coords(r, t, radius);
                let [k0, k1, k2, k3] = kernels(&x);
                let scale = |v: Vec<f64>, s: f64| v.into_iter().map(|a| a * s).collect::<Vec<f64>>();
                let b = [
                    basis.reduce(x[0], x[1], k0),
                    scale(basis.reduce(1.0, 0.0, k1), 1.0 / radius),
                    scale(basis.reduce(0.0, 1.0, k2), 1.0 / radius),
                    scale(basis.reduce(0.0, 0.0, k3), HUE_SPLINE_PER_STOP as f64),
                ];
                (x[0] * radius, x[1] * radius, b)
            });

            let spread_of = |six: &[V3]| -> ([V3; 3], f64, f64) {
                let d: [V3; 3] = std::array::from_fn(|k| std::array::from_fn(|c| 0.5 * (six[2 * k][c] - six[2 * k + 1][c])));
                let l = d.iter().map(|d| d[0] * d[0]).sum::<f64>().sqrt();
                let c = d.iter().map(|d| d[1] * d[1] + d[2] * d[2]).sum::<f64>().sqrt();
                (d, l, c)
            };
            let bend = |th: &[V3]| -> f64 {
                (0..3)
                    .map(|k| {
                        let v = DVector::from_iterator(M - 2, th[2..].iter().map(|t| t[k]));
                        BENDING * n_train * (v.transpose() * &energy * &v)[0]
                    })
                    .sum()
            };
            let sum = |n: usize, f: &(dyn Fn(usize) -> f64 + Sync)| -> f64 {
                parallel_map(&(0..n).collect::<Vec<_>>(), |&i| f(i)).iter().sum()
            };
            let cost = |th: &[V3]| -> f64 {
                let fit = sum(train.len().div_ceil(64), &|b| {
                    let at = 64 * b..(64 * b + 64).min(train.len());
                    codes(&train[at.clone()], th).into_iter().zip(&targets[at]).map(|(o, t)| self.scorer.delta(&self.xyz(o), t).min(1e3).powi(2)).sum()
                });
                let noise = sum(keep.len(), &|i| {
                    let l: Vec<V3> = codes(&noise_pts[6 * i..6 * i + 6], th).into_iter().map(lab_of).collect();
                    let (_, l, c) = spread_of(&l);
                    let r = self.noise_ref[keep[i]];
                    (nb.1 * (l / r.0 - nb.0).max(0.0)).powi(2) + (nc.1 * (c / r.1 - nc.0).max(0.0)).powi(2)
                });
                let folds = sum(fold_six.len() / 6, &|i| {
                    let o = codes_of(&open_drt, &fold_six[6 * i..6 * i + 6], th);
                    let o: [V3; 6] = std::array::from_fn(|k| as_f64(o[k]));
                    (w_fold * (2.0 * FOLD_MARGIN - six_det(&o)).max(0.0)).powi(2)
                });
                let sharp = sum(line_pts.len() / 3, &|i| {
                    let o = codes(&line_pts[3 * i..3 * i + 3], th);
                    let o: [V3; 3] = std::array::from_fn(|k| as_f64(o[k]));
                    (0..3).map(|c| second_difference(&o, c).map_or(0.0, |d| (w_sharp * (d.abs() - sharp_cap).max(0.0)).powi(2))).sum()
                });
                let drops = sum(step_pts.len() / 2, &|i| {
                    let o = codes(&step_pts[2 * i..2 * i + 2], th);
                    (w_drop * drop(o[0], o[1]).max(0.0)).powi(2)
                });
                let own = sum(own.len(), &|i| {
                    let (u, v, b) = &own[i];
                    let q = own_volume(*u, *v, &dot(&b[0], th), &std::array::from_fn(|a| dot(&b[a + 1], th)));
                    (w_own * (OWN_MARGIN - q).max(0.0)).powi(2)
                });
                fit + noise + folds + sharp + drops + own + bend(th)
            };
            // Adds `g · basis` for one output component's shift gradient to a row.
            let add = |row: &mut [f64], b: &[f64], g: V3| {
                for (r, b) in row.chunks_mut(3).zip(b) {
                    for k in 0..3 {
                        r[k] += g[k] * b;
                    }
                }
            };

            let n = 3 * M;
            let (mut mu, mut c0) = (1e-3, cost(&th));
            for _ in 0..STEPS {
                // Rows (gradient, residual) of every active term.
                type Row = (Vec<f64>, f64);
                let rows_of = |count: usize, f: &(dyn Fn(usize) -> Vec<Row> + Sync)| -> (DMatrix<f64>, DVector<f64>) {
                    // Normal equations by blocks, one per thread.
                    let block = 400;
                    let starts: Vec<usize> = (0..count).step_by(block).collect();
                    let parts: Vec<Option<(DMatrix<f64>, DVector<f64>)>> = parallel_map(&starts, |&s| {
                        let rows: Vec<Row> = (s..(s + block).min(count)).flat_map(f).collect();
                        if rows.is_empty() {
                            return None;
                        }
                        let j = DMatrix::from_row_iterator(rows.len(), n, rows.iter().flat_map(|r| r.0.iter().copied()));
                        let r = DVector::from_iterator(rows.len(), rows.iter().map(|r| r.1));
                        Some((j.tr_mul(&j), j.tr_mul(&r)))
                    });
                    let mut h = DMatrix::zeros(n, n);
                    let mut g = DVector::zeros(n);
                    for (a, b) in parts.into_iter().flatten() {
                        h += a;
                        g += b;
                    }
                    (h, g)
                };
                let (mut h, mut g) = rows_of(train.len(), &|i| {
                    let p = &train[i];
                    let (o, j) = slopes(&drt, p, dot(&p.b, &th), &uni_of);
                    let t = uniform(&self.scorer, &targets[i]);
                    let m = weights(&self.scorer, &t);
                    let d = [o[0] - t.x, o[1] - t.y, o[2] - t.z];
                    let r: V3 = std::array::from_fn(|a| (0..3).map(|b| m[a][b] * d[b]).sum());
                    // Scaled so the residual's length is the exact ΔE.
                    let len = r.iter().map(|v| v * v).sum::<f64>().sqrt();
                    let de = self.scorer.delta(&self.xyz(codes(std::slice::from_ref(p), &th)[0]), &targets[i]);
                    let s = if len > 1e-6 && de.is_finite() { (de / len).clamp(0.3, 2.0) } else { 1.0 };
                    (0..3)
                        .map(|a| {
                            let mut row = vec![0.0; n];
                            add(&mut row, &p.b, std::array::from_fn(|k| s * (0..3).map(|b| m[a][b] * j[b][k]).sum::<f64>()));
                            (row, s * r[a])
                        })
                        .collect()
                });
                let mut join = |(a, b): (DMatrix<f64>, DVector<f64>)| {
                    h += a;
                    g += b;
                };
                join(rows_of(keep.len(), &|i| {
                    let ps = &noise_pts[6 * i..6 * i + 6];
                    let v: Vec<V3> = codes(ps, &th).into_iter().map(lab_of).collect();
                    let (d, l, c) = spread_of(&v);
                    let r = self.noise_ref[keep[i]];
                    let active: Vec<_> = [(l, r.0, nb, 0..1), (c, r.1, nc, 1..3)].into_iter().filter(|(v, r, (t, w), _)| *w > 0.0 && v / r > *t).collect();
                    if active.is_empty() {
                        return Vec::new();
                    }
                    let j: Vec<[V3; 3]> = ps.iter().map(|p| slopes(&drt, p, dot(&p.b, &th), &lab_of).1).collect();
                    active
                        .into_iter()
                        .map(|(v, r, (t, w), chans)| {
                            let mut row = vec![0.0; n];
                            for k in 0..3 {
                                for ch in chans.clone() {
                                    let f = 0.5 * w / r * d[k][ch] / v;
                                    add(&mut row, &ps[2 * k].b, j[2 * k][ch].map(|x| f * x));
                                    add(&mut row, &ps[2 * k + 1].b, j[2 * k + 1][ch].map(|x| -f * x));
                                }
                            }
                            (row, w * (v / r - t))
                        })
                        .collect()
                }));
                join(rows_of(fold_six.len() / 6, &|i| {
                    let ps = &fold_six[6 * i..6 * i + 6];
                    let o = codes_of(&open_drt, ps, &th);
                    let o: [V3; 6] = std::array::from_fn(|k| as_f64(o[k]));
                    let q = six_det(&o);
                    if q >= 2.0 * FOLD_MARGIN {
                        return Vec::new();
                    }
                    let mut row = vec![0.0; n];
                    for k in 0..6 {
                        let (_, j) = slopes(&open_drt, &ps[k], dot(&ps[k].b, &th), &as_f64);
                        for c in 0..3 {
                            let mut o2 = o;
                            o2[k][c] += 1e-6;
                            let dq = (six_det(&o2) - q) / 1e-6;
                            add(&mut row, &ps[k].b, j[c].map(|x| -w_fold * dq * x));
                        }
                    }
                    vec![(row, w_fold * (2.0 * FOLD_MARGIN - q))]
                }));
                join(rows_of(line_pts.len() / 3, &|i| {
                    let ps = &line_pts[3 * i..3 * i + 3];
                    let o = codes(ps, &th);
                    let o: [V3; 3] = std::array::from_fn(|k| as_f64(o[k]));
                    let over: Vec<(usize, f64)> = (0..3).filter_map(|c| second_difference(&o, c).map(|d| (c, d))).filter(|(_, d)| d.abs() > sharp_cap).collect();
                    if over.is_empty() {
                        return Vec::new();
                    }
                    let j: Vec<[V3; 3]> = ps.iter().map(|p| slopes(&drt, p, dot(&p.b, &th), &as_f64).1).collect();
                    over.into_iter()
                        .map(|(c, d)| {
                            let mut row = vec![0.0; n];
                            for (k, f) in [1.0, -2.0, 1.0].into_iter().enumerate() {
                                add(&mut row, &ps[k].b, j[k][c].map(|x| w_sharp * d.signum() * f * x));
                            }
                            (row, w_sharp * (d.abs() - sharp_cap))
                        })
                        .collect()
                }));
                join(rows_of(step_pts.len() / 2, &|i| {
                    let ps = &step_pts[2 * i..2 * i + 2];
                    let o = codes(ps, &th);
                    let q = drop(o[0], o[1]);
                    if q <= 0.0 {
                        return Vec::new();
                    }
                    let mut row = vec![0.0; n];
                    let first = slopes(&drt, &ps[0], dot(&ps[0].b, &th), &|c| [drop(c, o[1]), 0.0, 0.0]).1;
                    let second = slopes(&drt, &ps[1], dot(&ps[1].b, &th), &|c| [drop(o[0], c), 0.0, 0.0]).1;
                    add(&mut row, &ps[0].b, first[0].map(|x| w_drop * x));
                    add(&mut row, &ps[1].b, second[0].map(|x| w_drop * x));
                    vec![(row, w_drop * q)]
                }));
                join(rows_of(own.len(), &|i| {
                    let (u, v, b) = &own[i];
                    let d: [V3; 4] = std::array::from_fn(|a| dot(&b[a], &th));
                    let vol = |d: &[V3; 4]| own_volume(*u, *v, &d[0], &[d[1], d[2], d[3]]);
                    let q = vol(&d);
                    if q >= OWN_MARGIN {
                        return Vec::new();
                    }
                    let mut row = vec![0.0; n];
                    for a in 0..4 {
                        let grad: V3 = std::array::from_fn(|k| {
                            let mut d2 = d;
                            d2[a][k] += 1e-6;
                            -w_own * (vol(&d2) - q) / 1e-6
                        });
                        add(&mut row, &b[a], grad);
                    }
                    vec![(row, w_own * (OWN_MARGIN - q))]
                }));
                for k in 0..3 {
                    for i in 0..M - 2 {
                        for j in 0..M - 2 {
                            let e = BENDING * n_train * energy[(i, j)];
                            h[(3 * (i + 2) + k, 3 * (j + 2) + k)] += e;
                            g[3 * (i + 2) + k] += e * th[j + 2][k];
                        }
                    }
                }
                let mut gained = 0.0;
                for _ in 0..8 {
                    let mut a = h.clone();
                    for i in 0..n {
                        a[(i, i)] += mu * (h[(i, i)] + 1e-6);
                    }
                    let Some(ch) = a.cholesky() else {
                        mu *= 10.0;
                        continue;
                    };
                    let step = ch.solve(&g);
                    let t: Vec<V3> = th.iter().enumerate().map(|(b, t)| std::array::from_fn(|k| t[k] - step[3 * b + k])).collect();
                    let c = cost(&t);
                    if c < c0 {
                        gained = (c0 - c) / c0;
                        (th, c0) = (t, c);
                        mu = (mu * 0.2f64).max(1e-8);
                        break;
                    }
                    mu *= 6.0;
                }
                if gained < 1e-4 {
                    break;
                }
            }

            // Scans: anything over a limit joins its penalty set.
            let sp = basis.spline(&th);
            let cfg = self.with(&sp);
            let mut over = 0;
            let mut grow = |set: &mut std::collections::BTreeSet<usize>, found: Vec<usize>, near: Vec<usize>| {
                over += found.len();
                set.extend(found);
                set.extend(near);
            };
            grow(&mut sets.folds, fold_scan(&cfg, self.fold_grid, 0.0), fold_scan(&cfg, self.fold_grid, FOLD_MARGIN));
            let h = half(&cfg);
            grow(&mut sets.half_folds, fold_scan(&h, self.fold_grid, 0.0), fold_scan(&h, self.fold_grid, FOLD_MARGIN));
            grow(&mut sets.own, own_scan(&sp, &own_states, 0.02), own_scan(&sp, &own_states, OWN_MARGIN));
            let d = OpenDrt::new(&cfg);
            let sharp = sharpness(&d, &lines);
            let above = |t: f64| sharp.iter().enumerate().filter(|(_, v)| **v > t).map(|(i, _)| i).collect::<Vec<_>>();
            let falls: Vec<f64> = render(&d, steps.as_flattened()).chunks(2).map(|o| drop(o[0], o[1])).collect();
            let above_drop = |t: f64| falls.iter().enumerate().filter(|(_, v)| **v > t).map(|(i, _)| i).collect::<Vec<_>>();
            grow(&mut sets.drops, above_drop(1.5e-3), above_drop(-5e-4));
            grow(&mut sets.lines, above(1.1 * sharp_cap.max(self.stock_roughness)), above(sharp_cap));
            if over == 0 && self.noise_cap.is_none_or(|c| self.worst_noise(&cfg) <= c * 1.005) {
                break;
            }
        }
        self.accept(&basis.spline(&th), &own_states)
    }

    fn with(&self, s: &HueSpline) -> Config {
        let mut c = self.cfg;
        c.hue_shape.get_or_insert_with(Default::default).spline = Some(*s);
        c
    }

    /// Largest brightness noise ratio to the LUT's.
    fn worst_noise(&self, cfg: &Config) -> f64 {
        let d = OpenDrt::new(cfg);
        let six: Vec<[f32; 3]> = self.noise_pts.iter().flat_map(noise_six).map(|c| self.di(&c)).collect();
        let lab: Vec<Vec3> = render(&d, &six).iter().map(|o| self.lab(&self.xyz(*o))).collect();
        lab.chunks(6).zip(self.noise_ref).map(|(v, r)| if r.0 > 1e-6 { noise_of(v).0 / r.0 } else { 0.0 }).fold(0.0, f64::max)
    }

    /// The strongest of the spline at 100, 85, 70, 50 and 30 % that makes nothing worse
    /// than without it: folds (also at half amount), its own map (at every quarter of the
    /// amount slider), brightness reversals, sharpness (the stock looks' + 10 %), noise cap.
    fn accept(&self, s: &HueSpline, own_states: &[([f32; 3], f32)]) -> Result<HueSpline, String> {
        let folds = |c: &Config| fold_scan(c, self.fold_grid, 0.0).len();
        let (f1, f5) = (folds(&self.cfg), folds(&half(&self.cfg)));
        let elsewhere = |c: &Config| other_displays(c).iter().map(|d| folds(&d.1)).sum::<usize>();
        let f9 = elsewhere(&self.cfg);
        let rev = exposure_reversals(&self.cfg, &self.ring_space, &self.output).len();
        let sharp = roughness(&self.cfg, &self.ring_space, 33).max(1.1 * self.stock_roughness);
        let cap = self.noise_cap.map(|c| (1.01 * c).max(self.worst_noise(&self.cfg)));
        let mut why = String::new();
        for k in [1.0f32, 0.85, 0.7, 0.5, 0.3] {
            let s = s.scaled(k);
            let c = self.with(&s);
            let own = [0.25f32, 0.5, 0.75, 1.0].iter().map(|a| own_scan(&s.scaled(*a), own_states, 0.0).len()).sum::<usize>();
            why = if own > 0 {
                format!("{own} fold(s) in the spline")
            } else if folds(&c) > f1 || folds(&half(&c)) > f5 {
                "folds".into()
            } else if elsewhere(&c) > f9 {
                "folds in HDR or on Rec.709".into()
            } else if roughness(&c, &self.ring_space, 33) > sharp {
                "sharper transitions than the stock looks".into()
            } else if cap.is_some_and(|m| self.worst_noise(&c) > m) {
                "brightness noise above the cap".into()
            } else if exposure_reversals(&c, &self.ring_space, &self.output).len() > rev {
                "luminance falling with exposure".into()
            } else {
                return Ok(s);
            };
        }
        Err(why)
    }
}

/// `c` with the Hue Shaping Amount slider at a half.
fn half(c: &Config) -> Config {
    Config { hue_shape_amount: 0.5, ..*c }
}

/// States where the spline's own map keeps less than `margin` of the identity's volume.
fn own_scan(s: &HueSpline, states: &[([f32; 3], f32)], margin: f64) -> Vec<usize> {
    let bad = parallel_map(states, |&(r, t)| {
        let (u, v, d, j) = shift_and_slopes(s, r, t, 1.0);
        own_volume(u, v, &d, &j) < margin
    });
    bad.iter().enumerate().filter(|(_, b)| **b).map(|(i, _)| i).collect()
}

/// `fold_measure`'s normalised determinant from the outputs (without the final clamp) at ±
/// steps of each input channel (+r, −r, +g, −g, +b, −b); 1 where the colour in their middle
/// is at a clip limit.
pub(crate) fn six_det(o: &[V3; 6]) -> f64 {
    if (0..3).any(|c| !(0.002..=0.998).contains(&(o.iter().map(|o| o[c]).sum::<f64>() / 6.0))) {
        return 1.0;
    }
    let j: [V3; 3] = std::array::from_fn(|k| std::array::from_fn(|c| (o[2 * k][c] - o[2 * k + 1][c]) / 8e-3));
    let det = j[0][0] * (j[1][1] * j[2][2] - j[1][2] * j[2][1]) - j[0][1] * (j[1][0] * j[2][2] - j[1][2] * j[2][0])
        + j[0][2] * (j[1][0] * j[2][1] - j[1][1] * j[2][0]);
    let f2: f64 = j.iter().flatten().map(|v| v * v).sum();
    det / (f2 / 3.0).max(1e-9).powf(1.5)
}

/// Largest second difference of any channel along each line.
pub(crate) fn sharpness(d: &OpenDrt, lines: &[[[f32; 3]; 3]]) -> Vec<f64> {
    render(d, lines.as_flattened())
        .chunks(3)
        .map(|o| {
            let o: [V3; 3] = std::array::from_fn(|k| o[k].map(|v| v as f64));
            (0..3).filter_map(|c| second_difference(&o, c)).fold(0.0f64, |m, v| m.max(v.abs()))
        })
        .collect()
}

/// Second difference of channel `c` along three points; None where it clips.
pub(crate) fn second_difference(o: &[V3; 3], c: usize) -> Option<f64> {
    (!o.iter().any(|p| p[c] <= 1e-6 || p[c] >= 1.0 - 1e-6)).then(|| o[0][c] - 2.0 * o[1][c] + o[2][c])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_spline() -> HueSpline {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let w = std::array::from_fn(|_| {
            std::array::from_fn(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % 2001) as f64 / 1e5 - 0.01
            })
        });
        HueSpline::new(1.2, [[0.05, -0.02, 0.01], [0.03, 0.04, -0.02]], &w)
    }

    /// The fit's basis, side conditions and shift agree with the spline OpenDRT applies.
    #[test]
    fn basis_matches_the_applied_spline() {
        let b = Basis::new(1.3);
        let th: Vec<V3> = (0..M).map(|i| [0.02 * (i as f64).sin(), 0.02 * (i as f64 * 1.7).cos(), 0.01 * (i as f64 * 0.6).sin()]).collect();
        let s = b.spline(&th);
        // Thin-plate side conditions: weights sum to 0, also times each coordinate.
        for k in 0..3 {
            for c in 0..4 {
                let v: f64 = s.w.iter().zip(&HUE_SPLINE_CENTRES).map(|(w, p)| w[k] as f64 * s.step[k] as f64 * if c == 0 { 1.0 } else { p[c - 1] as f64 }).sum();
                assert!(v.abs() < 2e-4, "{k} {c}: {v}");
            }
        }
        for (r, t) in [([1.4f32, 0.8, 0.5], 0.05f32), ([0.6, 1.3, 0.9], 0.9), ([0.9, 0.7, 1.35], 6.0)] {
            let (a, e) = (s.shift(r, t, 1.0), dot(&b.at(r, t), &th));
            assert!((0..3).all(|k| (a[k] as f64 - e[k]).abs() < 2e-4), "{a:?} {e:?}");
        }
        // Bending energy is not negative.
        let e = b.energy().symmetric_eigenvalues();
        assert!(e.min() > -1e-9, "{}", e.min());
    }

    /// The own-map check: 1 without a shift, and the volume change found by differences.
    #[test]
    fn own_volume_is_the_volume_change() {
        assert!((own_volume(0.7, -0.4, &[0.0; 3], &[[0.0; 3]; 3]) - 1.0).abs() < 1e-12);
        let s = some_spline();
        // The colour (u, v, mean)·norm of a state, moved by the spline (f64 differences of
        // f32 shifts need a wide step).
        let colour = |u: f64, v: f64, st: f64, on: bool| -> Vec3 {
            let m = (1.0 - u * u / 6.0 - 2.0 * v * v / 9.0).sqrt();
            let g = m + 2.0 * v / 3.0;
            let rb = 3.0 * m - g;
            let r = [((rb + u) / 2.0) as f32, g as f32, ((rb - u) / 2.0) as f32];
            let t = 0.18 * st.exp2();
            let d = if on { shift_and_slopes(&s, r, t as f32, 1.0).2 } else { [0.0; 3] };
            Vec3::new(u + d[0], v + d[1], m) * (t * d[2].exp2())
        };
        for (u, v, st) in [(0.5, 0.2, -2.0), (-0.8, 0.3, 1.0), (0.1, -0.6, 3.0)] {
            let det = |on: bool| {
                let h = 2e-3;
                let c = [
                    colour(u + h, v, st, on) - colour(u - h, v, st, on),
                    colour(u, v + h, st, on) - colour(u, v - h, st, on),
                    colour(u, v, st + h, on) - colour(u, v, st - h, on),
                ];
                c[0].cross(&c[1]).dot(&c[2])
            };
            let m = (1.0f64 - u * u / 6.0 - 2.0 * v * v / 9.0).sqrt();
            let g = m + 2.0 * v / 3.0;
            let rb = 3.0 * m - g;
            let (uu, vv, d, j) = shift_and_slopes(&s, [((rb + u) / 2.0) as f32, g as f32, ((rb - u) / 2.0) as f32], (0.18 * st.exp2()) as f32, 1.0);
            // The norm factor: the difference is of colour, own_volume of colour per its norm.
            let want = det(true) / det(false) / (3.0 * d[2]).exp2();
            let got = own_volume(uu, vv, &d, &j);
            assert!((got - want).abs() < 0.01, "{got} vs {want}");
        }
    }
}
