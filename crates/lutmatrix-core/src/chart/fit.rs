//! Fitting a correction from a measured chart to its target values.
//!
//! The correction runs where the DCTL runs: on DaVinci Wide Gamut / Intermediate
//! footage. Measured patches are decoded to CIE XYZ (D65) with the still's encoding; the
//! fit finds what takes them to the target (the published chart, or another camera's
//! chart):
//! - **Matrix**: one 3 × 3 matrix in linear XYZ, exactly as the LUT matrices (same DCTL).
//! - **Matrix + tone**: a per-channel power curve with a black offset in linear DWG
//!   first, then the matrix, for footage whose neutral row is not proportional to light
//!   (a baked-in tone curve, flare). The curve is linear below a toe so it stays monotonic
//!   and finite for negative values.
//!
//!
//! Every correction is also reported, and exported, as a **white balance** (per-channel
//! gains in linear DWG, green = 1, that make the camera's mid gray equal R, G, B, after
//! the tone curve) followed by the matrix that is left (`m_xyz_after_wb`); the DCTL can
//! switch the white balance off for footage balanced in the raw decode (D42).
//! - **Preserve neutrals** (either model): the matrix after the white balance keeps equal
//!   R, G, B equal (every row in DWG sums to the same gain; one curve for all three
//!   channels), so without the white balance clipped white stays white.
//!
//! Errors are ΔE2000 in CIELAB with the target's white (Y = 1 for a perfect reflector,
//! scaled by the exposure). The optimiser minimises ΔL*a*b* (smooth), neutral patches
//! weighted, seeded by least squares in XYZ (DECISIONS.md D39).

use nalgebra::{DMatrix, DVector};
use serde::{Deserialize, Serialize};

use crate::difference::{delta_e_2000, xyz_to_lab};
use crate::fit::{least_squares, least_squares_constrained, refine, Param};
use crate::math::{whites, Mat3, Vec3};
use crate::spaces::curves::di_encode;
use crate::spaces::davinci;

use super::mixer::{Mixer, MixerSpace, NodeChain, RESOLVE_SAT_WEIGHTS};
use super::tps::{dedupe, fit_tps, identity_anchors, GrayCurve, Tps, TpsPoint};

/// What happens to the chart's exposure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    /// The correction also sets the exposure: the target's neutral patches land at the
    /// target's level (the published reflectances, or the other chart's exposure).
    #[default]
    Match,
    /// The correction keeps the still's exposure: unity gain on the neutral patches.
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    #[default]
    Matrix,
    MatrixTone,
    /// TPS3D: a gray balance curve and a thin-plate spline, no matrix, colour only (D44,
    /// D45).
    Tps,
    /// The 3×3 matrix, then TPS3D (colour only) on what it leaves (D45).
    MatrixTps,
    /// Resolve's RGB Mixer: a 3×3 on the node's values (DI log by default) (D46).
    Mixer,
    /// The two-node chain: a linear node with Gain and Saturation, then the RGB Mixer on
    /// DI (D47).
    Nodes,
}

impl Model {
    /// Has the 3×3 matrix (and its white balance, neutral lock and preserve neutrals).
    pub fn has_matrix(self) -> bool {
        matches!(self, Model::Matrix | Model::MatrixTone | Model::MatrixTps)
    }

    /// Ends in a TPS3D stage.
    pub fn has_tps(self) -> bool {
        matches!(self, Model::Tps | Model::MatrixTps)
    }
}

/// Which colour patches the TPS3D spline is fitted to (the grays always are).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TpsPatches {
    /// All 18 colour patches.
    #[default]
    All,
    /// Red, yellow, green, cyan, blue, magenta: fewer points, a smoother spline.
    Primaries,
}

/// Chart indices of the six primaries: blue 13, green 14, red 15, yellow 16, magenta 17,
/// cyan 18 (0-based 12–17).
const PRIMARIES: [usize; 6] = [12, 13, 14, 15, 16, 17];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FitSettings {
    pub model: Model,
    pub exposure: Exposure,
    /// Map the measured neutral (sum of neutral 8 … neutral 3.5) exactly onto the
    /// target's, so gray stays gray.
    pub lock_neutral: bool,
    /// Weight of each neutral patch relative to a colour patch.
    pub neutral_weight: f64,
    /// Pull the matrix towards a plain white balance (per-channel gains in DWG that take
    /// the measured gray to the target's): 0 = none (best chart match), 1 = strong.
    /// Limits how hard the matrix works on colours the camera barely recorded (e.g. red
    /// under water), which amplifies noise and makes colours off the chart less
    /// predictable.
    pub restraint: f64,
    /// Equal R, G, B (linear DWG) in give equal R, G, B out, like an RGB mixer whose rows
    /// sum to 1: clipped white stays white. Replaces `lock_neutral` (both can't hold for
    /// a camera whose gray isn't neutral).
    pub preserve_neutrals: bool,
    /// TPS3D: the patches the spline is fitted to.
    pub tps_patches: TpsPatches,
    /// TPS3D: the spline's smoothing λ: 0 = through every patch exactly (as TPS3D Fast).
    pub tps_smoothing: f64,
    /// RGB Mixer: Resolve's *Preserve Luminance* (each output's sliders sum to 1).
    pub mixer_preserve: bool,
    /// RGB Mixer: what the node works on.
    pub mixer_space: MixerSpace,
    /// Noise-aware fitting (D48): 0 = off (best chart match) … 1 = strong. Weighs the
    /// noise the correction adds at mid gray (measured on the chart) against the chart
    /// error. Not used by TPS3D alone (its smoothing does that job).
    pub noise: f64,
    /// How much colour noise (a*, b*) counts against brightness noise (L*): 1 = the same,
    /// lower lets the fit move noise out of brightness into colour, where chroma noise
    /// reduction removes it with little loss of detail.
    pub noise_colour: f64,
}

/// Default for [`FitSettings::tps_smoothing`].
pub const DEFAULT_TPS_SMOOTHING: f64 = 0.0;

impl Default for FitSettings {
    fn default() -> Self {
        FitSettings {
            model: Model::Matrix,
            exposure: Exposure::Match,
            lock_neutral: true,
            neutral_weight: 2.0,
            restraint: 0.0,
            preserve_neutrals: false,
            tps_patches: TpsPatches::All,
            tps_smoothing: DEFAULT_TPS_SMOOTHING,
            mixer_preserve: true,
            mixer_space: MixerSpace::Di,
            noise: 0.0,
            noise_colour: DEFAULT_NOISE_COLOUR,
        }
    }
}

/// Default for [`FitSettings::noise_colour`].
pub const DEFAULT_NOISE_COLOUR: f64 = 0.5;

/// Strength of the noise term at `noise` = 1, relative to the chart error (D48).
const NOISE_SCALE: f64 = 40.0;

/// Per-channel tone curve in linear DWG: y = 0.18·((x − black)/0.18)^power above the
/// toe (x − black ≥ [`TONE_TOE`]), the tangent line below it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tone {
    pub power: [f64; 3],
    pub black: [f64; 3],
}

/// Where the tone curve turns into its tangent line (linear DWG, 8 stops under 18%).
pub const TONE_TOE: f64 = 0.18 / 256.0;

impl Tone {
    pub const IDENTITY: Tone = Tone { power: [1.0; 3], black: [0.0; 3] };

    pub fn channel(&self, k: usize, x: f64) -> f64 {
        tone_channel(x, self.power[k], self.black[k])
    }

    pub fn apply(&self, dwg: &Vec3) -> Vec3 {
        Vec3::new(self.channel(0, dwg.x), self.channel(1, dwg.y), self.channel(2, dwg.z))
    }
}

pub fn tone_channel(x: f64, p: f64, b: f64) -> f64 {
    let t = x - b;
    let y0 = 0.18 * (TONE_TOE / 0.18).powf(p);
    if t >= TONE_TOE {
        0.18 * (t / 0.18).powf(p)
    } else {
        y0 + p * y0 / TONE_TOE * (t - TONE_TOE)
    }
}

/// One patch in the fit.
#[derive(Debug, Clone, Copy)]
pub struct FitPatch {
    /// Measured, CIE XYZ D65.
    pub xyz: Vec3,
    /// Target, CIE XYZ D65, at the target's exposure.
    pub target: Vec3,
    pub neutral: bool,
    pub used: bool,
    /// Pixel noise of the patch: a covariance in linear DWG (None: not measured).
    pub noise: Option<Mat3>,
}

/// The noise at mid gray after the correction, relative to the still's own (exposure
/// matched): what the fit weighs when it is noise-aware, reported for every fit (D48).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct NoiseReport {
    /// Brightness (L*) noise, times the still's.
    pub brightness: f64,
    /// Colour (a*, b*) noise, times the still's.
    pub colour: f64,
    /// Linear DWG R, G, B noise, times the still's in the same channel.
    pub channels: [f64; 3],
    /// The same three for a plain white balance (gains in linear DWG), for comparison:
    /// about the least any full correction of the cast can do.
    pub wb_brightness: f64,
    pub wb_colour: f64,
    pub wb_channels: [f64; 3],
    /// The patch it is measured on (chart index), and whether its noise was measured in
    /// the still (false: assumed, each channel's variance proportional to its level).
    pub patch: usize,
    pub measured: bool,
}

/// Noise at one gray: where to look, and the noise (Cholesky factor `C`, C·Cᵀ = Σ in
/// linear DWG).
struct NoiseModel {
    x0: Vec3,
    c: Mat3,
    wn: Vec3,
    patch: usize,
    measured: bool,
}

impl NoiseModel {
    fn new(p: &[FitPatch], wn: Vec3) -> Option<NoiseModel> {
        let patch = [21, 20, 22, 19, 18, 23].into_iter().find(|&i| i < p.len() && p[i].used)?;
        let x0 = p[patch].xyz;
        let lvl = davinci::xyz_to_dwg() * x0;
        let (cov, measured) = match p[patch].noise {
            Some(c) if c.trace() > 0.0 => (c, true),
            _ => (Mat3::from_diagonal(&lvl.map(|v| v.abs().max(1e-6))), false),
        };
        let jitter = Mat3::identity() * (1e-9 * cov.trace());
        let c = (cov + jitter).cholesky()?.l();
        (c.iter().all(|v| v.is_finite()) && x0.iter().all(|v| v.is_finite())).then_some(NoiseModel { x0, c, wn, patch, measured })
    }

    /// Column k: the output's response to one standard deviation of noise along the
    /// k-th Cholesky direction, through `out` (Lab or DWG).
    fn response(&self, f: &dyn Fn(&Vec3) -> Vec3, out: &dyn Fn(&Vec3) -> Vec3) -> Mat3 {
        let mut j = Mat3::zeros();
        let lvl = (davinci::xyz_to_dwg() * self.x0).norm().max(1e-6);
        for k in 0..3 {
            let col = self.c.column(k).into_owned();
            let t = 1e-3 * lvl / col.norm().max(1e-12);
            let d = davinci::dwg_to_xyz() * (col * t);
            j.set_column(k, &((out(&f(&(self.x0 + d))) - out(&f(&(self.x0 - d)))) / (2.0 * t)));
        }
        j
    }

    fn lab_response(&self, f: &dyn Fn(&Vec3) -> Vec3) -> Mat3 {
        self.response(f, &|x| lab(x, &self.wn))
    }

    /// (brightness, colour, channels) noise of `f`.
    fn measure(&self, f: &dyn Fn(&Vec3) -> Vec3) -> (f64, f64, [f64; 3]) {
        let l = self.lab_response(f);
        let d = self.response(f, &|x| davinci::xyz_to_dwg() * x);
        (l.row(0).norm(), (l.row(1).norm_squared() + l.row(2).norm_squared()).sqrt(), std::array::from_fn(|k| d.row(k).norm()))
    }
}

/// The fitted correction.
#[derive(Debug, Clone, Serialize)]
pub struct ChartFit {
    pub settings: FitSettings,
    /// XYZ (D65) in → XYZ out, row-major.
    #[serde(serialize_with = "crate::math::ser::mat")]
    pub m_xyz: Mat3,
    /// The same as one matrix in linear DWG (XYZ_TO_DWG · M · DWG_TO_XYZ).
    #[serde(serialize_with = "crate::math::ser::mat")]
    pub m_dwg: Mat3,
    pub tone: Option<Tone>,
    /// Measured luminance over target luminance on the neutral patches (log-average):
    /// the still's exposure relative to the target, in stops = log2.
    pub exposure_ratio: f64,
    /// Neutral gain of the correction (Y out / Y in for the measured neutral).
    pub neutral_gain: f64,
    /// ΔE2000 per patch, every patch (the means count used patches only): before
    /// (exposure matched to the target), after.
    pub de_before: Vec<f64>,
    pub de_after: Vec<f64>,
    pub mean_before: f64,
    pub mean_after: f64,
    pub max_after: f64,
    pub neutral_after: f64,
    pub used: usize,
    /// The camera's mid gray in linear DWG, green = 1 (its cast; a white balance in the
    /// raw decode by the inverse gains makes it neutral).
    pub gray_dwg: [f64; 3],
    /// White balance: gains in linear DWG (green = 1) after the tone curve that give the
    /// camera's mid gray the target gray's balance (near equal R, G, B). The correction = matrix after WB · gains · tone.
    pub wb_gains: [f64; 3],
    /// The matrix after the white balance, XYZ (D65) in → out.
    #[serde(serialize_with = "crate::math::ser::mat")]
    pub m_xyz_after_wb: Mat3,
    /// The same in linear DWG.
    #[serde(serialize_with = "crate::math::ser::mat")]
    pub m_dwg_after_wb: Mat3,
    /// The TPS3D spline (model `Tps`; the matrix is then the identity).
    pub tps: Option<Tps>,
    /// The RGB Mixer (model `Mixer`; the matrix is then the identity).
    pub mixer: Option<Mixer>,
    /// The node chain (model `Nodes`; the matrix is then the identity).
    pub chain: Option<NodeChain>,
    /// Mean ΔE2000 of the 3×3 matrix model on the same chart (for comparison).
    pub mean_matrix: f64,
    /// TPS3D: mean ΔE2000 when each patch is predicted by a spline fitted without it
    /// (an honest estimate for colours between the patches).
    pub tps_check: Option<f64>,
    /// TPS3D: the same leave-one-out for the 3×3 matrix model, for a fair comparison.
    pub matrix_check: Option<f64>,
    /// Noise at mid gray after the correction (None: no usable gray).
    pub noise: Option<NoiseReport>,
    pub notes: Vec<String>,
}

impl ChartFit {
    /// Corrected XYZ for a measured XYZ.
    pub fn apply(&self, xyz: &Vec3) -> Vec3 {
        let x = match &self.tone {
            Some(t) => davinci::dwg_to_xyz() * t.apply(&(davinci::xyz_to_dwg() * xyz)),
            None => *xyz,
        };
        self.spline(self.m_xyz * x)
    }

    fn spline(&self, xyz: Vec3) -> Vec3 {
        let xyz = match (&self.mixer, &self.chain) {
            (Some(m), _) => m.apply_xyz(&xyz),
            (None, Some(c)) => c.apply_xyz(&xyz),
            (None, None) => xyz,
        };
        match &self.tps {
            Some(t) => t.apply_xyz(&xyz),
            None => xyz,
        }
    }

    /// [`ChartFit::apply`] with the white balance step on or off (off: the matrix after
    /// the white balance only, for footage balanced in the raw decode).
    pub fn apply_wb(&self, xyz: &Vec3, white_balance: bool) -> Vec3 {
        if white_balance {
            return self.apply(xyz);
        }
        let x = match &self.tone {
            Some(t) => davinci::dwg_to_xyz() * t.apply(&(davinci::xyz_to_dwg() * xyz)),
            None => *xyz,
        };
        self.spline(self.m_xyz_after_wb * x)
    }
}

fn lab(x: &Vec3, wn: &Vec3) -> Vec3 {
    xyz_to_lab(&x.map(|v| v.max(0.0)), wn)
}

/// Mid neutrals (neutral 8 … neutral 3.5): white often clips, black carries flare.
fn mid_neutrals(p: &[FitPatch]) -> Vec<usize> {
    (19..23).filter(|&i| p[i].used).collect()
}

/// Fit `patches` (24, chart order). Needs at least 6 used patches with 2 neutrals.
pub fn fit_chart(patches: &[FitPatch], s: &FitSettings) -> Result<ChartFit, String> {
    // TPS3D alone changes colour only: the still's exposure is kept.
    // So does the RGB Mixer (it has no exposure control; use Offset for that in Resolve).
    let s = &FitSettings { exposure: if matches!(s.model, Model::Tps | Model::Mixer) { Exposure::Keep } else { s.exposure }, ..*s };
    let used: Vec<usize> = (0..patches.len()).filter(|&i| patches[i].used).collect();
    let mids = mid_neutrals(patches);
    if used.len() < 6 {
        return Err(format!("only {} usable patches (6 needed): too many are clipped or excluded", used.len()));
    }
    let neutrals: Vec<usize> = used.iter().copied().filter(|&i| patches[i].neutral).collect();
    if neutrals.len() < 2 {
        return Err("fewer than 2 usable neutral patches".into());
    }
    let mut notes = Vec::new();
    // Exposure: log-average of measured/target luminance over mid neutrals (else all
    // usable neutrals).
    let ex_idx = if mids.len() >= 2 { mids.clone() } else { neutrals.clone() };
    let ratio = (ex_idx.iter().map(|&i| (patches[i].xyz.y.max(1e-9) / patches[i].target.y).ln()).sum::<f64>()
        / ex_idx.len() as f64)
        .exp();
    let k = match s.exposure {
        Exposure::Match => 1.0,
        Exposure::Keep => ratio,
    };
    // Lab white: a perfect reflector at the target exposure (times k when keeping).
    let wn = whites::D65.to_xyz() * k;
    let target: Vec<Vec3> = patches.iter().map(|p| p.target * k).collect();
    let weight = |i: usize| if patches[i].neutral { s.neutral_weight } else { 1.0 };

    // Noise-aware: the correction's noise at mid gray (L*, and a*, b* times
    // `noise_colour`), relative to the still's own, as extra residuals (D48).
    let nm = NoiseModel::new(patches, wn);
    let cw = if s.noise_colour.is_finite() { s.noise_colour.clamp(0.0, 1.0) } else { DEFAULT_NOISE_COLOUR };
    let still = move |x: &Vec3| x * (k / ratio);
    let noise_ref = nm.as_ref().map(|m| {
        let l = m.lab_response(&still);
        (l.row(0).norm_squared() + cw * cw * (l.row(1).norm_squared() + l.row(2).norm_squared())).sqrt().max(1e-12)
    });
    let noise_pen = |f: &dyn Fn(&Vec3) -> Vec3, r: &mut Vec<f64>| {
        if let (true, Some(m), Some(nr)) = (s.noise > 0.0 && s.noise.is_finite(), &nm, noise_ref) {
            let l = m.lab_response(f);
            let sc = NOISE_SCALE * s.noise * (used.len() as f64 / 24.0).sqrt() / nr;
            for c in 0..3 {
                r.extend([l[(0, c)] * sc, l[(1, c)] * sc * cw, l[(2, c)] * sc * cw]);
            }
        }
    };

    // Before: the measured chart, exposure matched to the target.
    let de_before: Vec<f64> = (0..patches.len())
        .map(|i| {
            let x = patches[i].xyz * (k / ratio);
            delta_e_2000(&lab(&x, &wn), &lab(&target[i], &wn))
        })
        .collect();

    let resid_m = |tone: Option<&Tone>, m: &Mat3| -> Vec<f64> {
        let mut r = Vec::with_capacity(used.len() * 3);
        for &i in &used {
            let x = tone_xyz(tone, &patches[i].xyz);
            let d = lab(&(m * x), &wn) - lab(&target[i], &wn);
            let w = weight(i).sqrt();
            r.extend([d.x * w, d.y * w, d.z * w]);
        }
        r
    };

    // Neutral direction for the lock.
    let lock = |tone: Option<&Tone>| -> Option<(Vec3, Vec3)> {
        let idx = if mids.len() >= 2 { &mids } else { &neutrals };
        let w: Vec3 = idx.iter().map(|&i| tone_xyz(tone, &patches[i].xyz)).sum();
        let t: Vec3 = idx.iter().map(|&i| target[i]).sum();
        (s.lock_neutral && !s.preserve_neutrals && w.norm() > 0.0).then_some((w, t))
    };

    // The plain white balance the restraint pulls towards.
    let wb = |tone: Option<&Tone>| -> Mat3 {
        let idx = if mids.len() >= 2 { &mids } else { &neutrals };
        let w = davinci::xyz_to_dwg() * idx.iter().map(|&i| tone_xyz(tone, &patches[i].xyz)).sum::<Vec3>();
        let t = davinci::xyz_to_dwg() * idx.iter().map(|&i| target[i]).sum::<Vec3>();
        let g = Vec3::new(t.x / w.x, t.y / w.y, t.z / w.z).map(|v| if v.is_finite() && v > 0.0 { v } else { 1.0 });
        davinci::dwg_to_xyz() * Mat3::from_diagonal(&g) * davinci::xyz_to_dwg()
    };
    let penalty = |m: &Mat3, m_wb: &Mat3, r: &mut Vec<f64>| {
        if s.restraint > 0.0 {
            // Per element, in units of the matrix in DWG (where "1" is a whole channel).
            let d = davinci::xyz_to_dwg() * (m - m_wb) * davinci::dwg_to_xyz();
            let scale = 20.0 * s.restraint * (used.len() as f64 / 24.0).sqrt();
            r.extend(d.iter().map(|v| v * scale));
        }
    };

    let ls = |tone: Option<&Tone>| -> Option<Mat3> {
        let x: Vec<Vec3> = used.iter().map(|&i| tone_xyz(tone, &patches[i].xyz)).collect();
        let y: Vec<Vec3> = used.iter().map(|&i| target[i]).collect();
        // Weight by 1/Y so dark patches count (an XYZ fit is dominated by bright ones).
        let wt: Vec<f64> = used.iter().map(|&i| weight(i) / target[i].y.max(1e-3)).collect();
        match lock(tone) {
            Some((w, t)) => least_squares_constrained(&x, &y, Some(&wt), &w, &t),
            None => least_squares(&x, &y, Some(&wt)),
        }
    };

    // Black offsets are bounded relative to each channel's measured neutral-5-ish level in
    // DWG (the flare a black offset models is a fraction of it).
    let lvl: Vec3 = {
        let idx = if mids.len() >= 2 { &mids } else { &neutrals };
        idx.iter().map(|&i| davinci::xyz_to_dwg() * patches[i].xyz).sum::<Vec3>() / idx.len() as f64
    };
    let gray_dwg = if lvl.y.abs() > 1e-12 { [lvl.x / lvl.y, 1.0, lvl.z / lvl.y] } else { [1.0; 3] };
    // White balance after the tone curve: DWG gains (green = 1) that give the mid gray
    // the target gray's balance (equal R, G, B up to the chart's own slight tint); and
    // the same as an XYZ matrix.
    let balance = |tone: Option<&Tone>| -> [f64; 3] {
        let idx = if mids.len() >= 2 { &mids } else { &neutrals };
        let w = davinci::xyz_to_dwg() * idx.iter().map(|&i| tone_xyz(tone, &patches[i].xyz)).sum::<Vec3>();
        let t = davinci::xyz_to_dwg() * idx.iter().map(|&i| target[i]).sum::<Vec3>();
        let r = Vec3::new(t.x / w.x, t.y / w.y, t.z / w.z);
        let g = |v: f64| if v.is_finite() && v > 0.0 && (v / r.y).is_finite() && r.y > 0.0 { v / r.y } else { 1.0 };
        [g(r.x), 1.0, g(r.z)]
    };
    let gains_xyz = |g: [f64; 3]| davinci::dwg_to_xyz() * Mat3::from_diagonal(&Vec3::from(g)) * davinci::xyz_to_dwg();

    // Preserve neutrals: after the white balance, the matrix in DWG with every row summing
    // to g, q = [g, a01, a02, a10, a12, a20, a21]; the tone model adds one power and one
    // black for all channels in front.
    let preserved = (s.preserve_neutrals && s.model.has_matrix()).then(|| {
        let to_xyz = |q: &[f64]| -> Mat3 {
            let g = q[0];
            let d = Mat3::new(g - q[1] - q[2], q[1], q[2], q[3], g - q[3] - q[4], q[4], q[5], q[6], g - q[5] - q[6]);
            davinci::dwg_to_xyz() * d * davinci::xyz_to_dwg()
        };
        let pack = |m: &Mat3| -> Vec<f64> {
            let d = davinci::xyz_to_dwg() * m * davinci::dwg_to_xyz();
            let g = (d.row(0).sum() + d.row(1).sum() + d.row(2).sum()) / 3.0;
            vec![g, d[(0, 1)], d[(0, 2)], d[(1, 0)], d[(1, 2)], d[(2, 0)], d[(2, 1)]]
        };
        // Restraint: towards a plain gain (an untouched mixer).
        let pull = |q: &[f64], r: &mut Vec<f64>| {
            if s.restraint > 0.0 {
                let scale = 20.0 * s.restraint * (used.len() as f64 / 24.0).sqrt();
                r.extend(q[1..7].iter().map(|v| v * scale));
                r.extend([q[1] + q[2], q[3] + q[4], q[5] + q[6]].map(|v| v * scale));
            }
        };
        let level = ((lvl.x + lvl.y + lvl.z).abs() / 3.0).max(1e-4);
        let tone_of = |p: f64, b: f64| Tone { power: [p; 3], black: [b * level; 3] };
        let resid_for = |with_tone: bool| {
            move |q: &[f64]| -> Vec<f64> {
                let off = if with_tone { 2 } else { 0 };
                let t = with_tone.then(|| tone_of(q[0], q[1]));
                let full = to_xyz(&q[off..]) * gains_xyz(balance(t.as_ref()));
                let mut r = resid_m(t.as_ref(), &full);
                pull(&q[off..], &mut r);
                noise_pen(&|x: &Vec3| full * tone_xyz(t.as_ref(), x), &mut r);
                r
            }
        };
        let resid = resid_for(false);
        // Seeds: a plain gain, and the free least-squares fit made neutral-preserving.
        let xs: Vec<Vec3> = used.iter().map(|&i| patches[i].xyz).collect();
        let ys: Vec<Vec3> = used.iter().map(|&i| target[i]).collect();
        let wt: Vec<f64> = used.iter().map(|&i| weight(i) / target[i].y.max(1e-3)).collect();
        let g0 = gains_xyz(balance(None));
        let mut seeds = vec![pack(&(Mat3::identity() * (k / ratio)))];
        if let (Some(m0), Some(gi)) = (least_squares(&xs, &ys, Some(&wt)), g0.try_inverse()) {
            seeds.push(pack(&(m0 * gi)));
        }
        let (lo, hi) = (vec![f64::NEG_INFINITY; 7], vec![f64::INFINITY; 7]);
        let cost = |q: &[f64]| resid(q).iter().map(|v| v * v).sum::<f64>();
        let best = seeds
            .into_iter()
            .map(|q| bounded_lm(&q, &lo, &hi, &resid, 300))
            .min_by(|a, b| cost(a).total_cmp(&cost(b)))
            .expect("at least one seed");
        if s.model != Model::MatrixTone {
            return (to_xyz(&best) * g0, None);
        }
        // Tone model: from the matrix (a power of 1 and no black are the identity), so it
        // is never worse than the matrix alone.
        let q0: Vec<f64> = [1.0, 0.0].into_iter().chain(best).collect();
        let lo: Vec<f64> = [0.5, -0.3].into_iter().chain([f64::NEG_INFINITY; 7]).collect();
        let hi: Vec<f64> = [2.0, 0.6].into_iter().chain([f64::INFINITY; 7]).collect();
        let q = bounded_lm(&q0, &lo, &hi, &resid_for(true), 300);
        let t = tone_of(q[0], q[1]);
        (to_xyz(&q[2..]) * gains_xyz(balance(Some(&t))), Some(t))
    });
    if let Some((_, Some(t))) = &preserved {
        if t.power[0] <= 0.501 || t.power[0] >= 1.999 {
            notes.push("the tone curve hit its limit (power 0.5 or 2): the grays are far from following the light".into());
        }
    }

    let (m, tone) = match (preserved, s.model) {
        (Some(r), _) => r,
        // TPS3D: no matrix, no white balance; the spline comes below.
        (None, Model::Tps | Model::Mixer | Model::Nodes) => (Mat3::identity(), None),
        (None, Model::Matrix | Model::MatrixTps) => {
            let m0 = ls(None).ok_or("the measured patches don't span three colour dimensions")?;
            let m_wb = wb(None);
            let res = |m: &Mat3| {
                let mut r = resid_m(None, m);
                penalty(m, &m_wb, &mut r);
                noise_pen(&|x: &Vec3| m * x, &mut r);
                r
            };
            let m = match lock(None) {
                Some((w, _)) => refine(&m0, &Param::Neutral { w }, &res),
                None => refine(&m0, &Param::Free, &res),
            };
            (m, None)
        }
        (None, Model::MatrixTone) => {
            let lvl = lvl.map(|v| v.abs().max(1e-4));
            let m0 = ls(None).ok_or("the measured patches don't span three colour dimensions")?;
            let mut p0: Vec<f64> = vec![1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
            p0.extend(m0.transpose().as_slice());
            let lo: Vec<f64> = [0.5, 0.5, 0.5, -0.3, -0.3, -0.3].into_iter().chain([f64::NEG_INFINITY; 9]).collect();
            let hi: Vec<f64> = [2.0, 2.0, 2.0, 0.6, 0.6, 0.6].into_iter().chain([f64::INFINITY; 9]).collect();
            let unpack = |p: &[f64]| -> (Tone, Mat3) {
                let t = Tone { power: [p[0], p[1], p[2]], black: [p[3] * lvl.x, p[4] * lvl.y, p[5] * lvl.z] };
                (t, Mat3::from_row_slice(&p[6..15]))
            };
            let resid = |p: &[f64]| -> Vec<f64> {
                let (t, m) = unpack(p);
                let mut r = resid_m(Some(&t), &m);
                penalty(&m, &wb(Some(&t)), &mut r);
                noise_pen(&|x: &Vec3| m * tone_xyz(Some(&t), x), &mut r);
                if let Some((w, tt)) = lock(Some(&t)) {
                    // Strong penalty instead of an exact constraint (the curve moves w).
                    let d = lab(&(m * w / mids.len().max(2) as f64), &wn) - lab(&(tt / mids.len().max(2) as f64), &wn);
                    r.extend([30.0 * d.x, 30.0 * d.y, 30.0 * d.z]);
                }
                r
            };
            let p = bounded_lm(&p0, &lo, &hi, &resid, 300);
            let (t, m) = unpack(&p);
            // Make the neutral exact like the matrix model: one more constrained matrix
            // refinement with the curve fixed.
            let m = match lock(Some(&t)) {
                Some((w, tt)) => {
                    let base = least_squares_constrained(
                        &used.iter().map(|&i| tone_xyz(Some(&t), &patches[i].xyz)).collect::<Vec<_>>(),
                        &used.iter().map(|&i| target[i]).collect::<Vec<_>>(),
                        Some(&used.iter().map(|&i| weight(i) / target[i].y.max(1e-3)).collect::<Vec<_>>()),
                        &w,
                        &tt,
                    )
                    .unwrap_or(m);
                    let m_wb = wb(Some(&t));
                    let res = |mm: &Mat3| {
                        let mut r = resid_m(Some(&t), mm);
                        penalty(mm, &m_wb, &mut r);
                        noise_pen(&|x: &Vec3| mm * tone_xyz(Some(&t), x), &mut r);
                        r
                    };
                    let start = if (res(&base).iter().map(|v| v * v).sum::<f64>()) < 1e30 { base } else { m };
                    refine(&start, &Param::Neutral { w }, &res)
                }
                None => m,
            };
            if t.power.iter().any(|p| *p <= 0.501 || *p >= 1.999) {
                notes.push("the tone curve hit its limit (power 0.5 or 2): the grays are far from following the light".into());
            }
            (m, Some(t))
        }
    };

    let wb_gains = if matches!(s.model, Model::Tps | Model::Mixer | Model::Nodes) { [1.0; 3] } else { balance(tone.as_ref()) };
    let m_after = m * gains_xyz(wb_gains).try_inverse().unwrap_or_else(Mat3::identity);
    let fit = ChartFit {
        settings: *s,
        m_xyz: m,
        m_dwg: davinci::xyz_to_dwg() * m * davinci::dwg_to_xyz(),
        wb_gains,
        m_xyz_after_wb: m_after,
        m_dwg_after_wb: davinci::xyz_to_dwg() * m_after * davinci::dwg_to_xyz(),
        tps: None,
        mixer: None,
        chain: None,
        mean_matrix: 0.0,
        tps_check: None,
        matrix_check: None,
        noise: None,
        tone,
        exposure_ratio: ratio,
        neutral_gain: 0.0,
        de_before,
        de_after: Vec::new(),
        mean_before: 0.0,
        mean_after: 0.0,
        max_after: 0.0,
        neutral_after: 0.0,
        used: used.len(),
        gray_dwg,
        notes,
    };
    let mean = |v: &[f64], idx: &[usize]| idx.iter().map(|&i| v[i]).sum::<f64>() / idx.len().max(1) as f64;
    let de = |f: &ChartFit, i: usize| delta_e_2000(&lab(&f.apply(&patches[i].xyz), &wn), &lab(&target[i], &wn));
    let mut fit = fit;
    fit.mean_matrix = used.iter().map(|&i| de(&fit, i)).sum::<f64>() / used.len() as f64;
    if s.model == Model::Mixer {
        let (space, pl) = (s.mixer_space, s.mixer_preserve);
        let to_node = |x: &Vec3| -> Vec3 {
            let d = davinci::xyz_to_dwg() * x;
            match space {
                MixerSpace::Di => d.map(di_encode),
                MixerSpace::Linear => d,
            }
        };
        // Seed: least squares in the node's values (each patch weighted like the fit).
        let xs: Vec<Vec3> = used.iter().map(|&i| to_node(&patches[i].xyz)).collect();
        let ys: Vec<Vec3> = used.iter().map(|&i| to_node(&target[i])).collect();
        let wt: Vec<f64> = used.iter().map(|&i| weight(i)).collect();
        let seed = least_squares(&xs, &ys, Some(&wt)).unwrap_or_else(Mat3::identity);
        let resid = |q: &[f64]| -> Vec<f64> {
            let mx = Mixer::from_params(q, space, pl);
            let mut r = Vec::with_capacity(used.len() * 3 + 9);
            for &i in &used {
                let d = lab(&mx.apply_xyz(&patches[i].xyz), &wn) - lab(&target[i], &wn);
                let w = weight(i).sqrt();
                r.extend([d.x * w, d.y * w, d.z * w]);
            }
            if s.restraint > 0.0 {
                // Towards the untouched mixer (identity).
                let scale = 20.0 * s.restraint * (used.len() as f64 / 24.0).sqrt();
                r.extend((mx.matrix() - Mat3::identity()).iter().map(|v| v * scale));
            }
            noise_pen(&|x: &Vec3| mx.apply_xyz(x), &mut r);
            r
        };
        let cost = |q: &[f64]| resid(q).iter().map(|v| v * v).sum::<f64>();
        let starts = [Mixer::with_preserve(seed, space, pl).params(), Mixer::with_preserve(Mat3::identity(), space, pl).params()];
        let n = starts[0].len();
        let (lo, hi) = (vec![f64::NEG_INFINITY; n], vec![f64::INFINITY; n]);
        let best = starts
            .iter()
            .map(|q| bounded_lm(q, &lo, &hi, &resid, 300))
            .min_by(|a, b| cost(a).total_cmp(&cost(b)))
            .expect("two starts");
        let mx = Mixer::from_params(&best, space, pl);
        if mx.rows.iter().flatten().any(|v| v.abs() > 2.0) {
            fit.notes.push("some RGB Mixer values are beyond ±2: Resolve's sliders may not reach them; Restraint keeps them smaller".into());
        }
        fit.mixer = Some(mx);
    }
    if s.model == Model::Nodes {
        let (space, pl) = (s.mixer_space, s.mixer_preserve);
        // q = [ln gain R, G, B, saturation, mixer params…]; gains start at the gray balance
        // (and exposure), saturation at 1, the mixer at identity.
        let unpack = |q: &[f64]| NodeChain {
            gains: [q[0].exp(), q[1].exp(), q[2].exp()],
            saturation: q[3],
            luma: RESOLVE_SAT_WEIGHTS,
            mixer: Mixer::from_params(&q[4..], space, pl),
        };
        let resid = |q: &[f64]| -> Vec<f64> {
            let c = unpack(q);
            let mut r = Vec::with_capacity(used.len() * 3 + 10);
            for &i in &used {
                let d = lab(&c.apply_xyz(&patches[i].xyz), &wn) - lab(&target[i], &wn);
                let w = weight(i).sqrt();
                r.extend([d.x * w, d.y * w, d.z * w]);
            }
            if s.restraint > 0.0 {
                // Towards an untouched mixer and saturation.
                let scale = 20.0 * s.restraint * (used.len() as f64 / 24.0).sqrt();
                r.extend((c.mixer.matrix() - Mat3::identity()).iter().map(|v| v * scale));
                r.push((c.saturation - 1.0) * scale);
            }
            noise_pen(&|x: &Vec3| c.apply_xyz(x), &mut r);
            r
        };
        let idx = if mids.len() >= 2 { &mids } else { &neutrals };
        let w = davinci::xyz_to_dwg() * idx.iter().map(|&i| patches[i].xyz).sum::<Vec3>();
        let t = davinci::xyz_to_dwg() * idx.iter().map(|&i| target[i]).sum::<Vec3>();
        let g0 = Vec3::new(t.x / w.x, t.y / w.y, t.z / w.z).map(|v| if v.is_finite() && v > 0.0 { v.ln() } else { 0.0 });
        let id = Mixer::with_preserve(Mat3::identity(), space, pl).params();
        let n = 4 + id.len();
        // Saturation within Resolve's slider (0 … 100 = 0 … 2), gains within 1/64 … 64.
        let mut lo = vec![-(64f64.ln()), -(64f64.ln()), -(64f64.ln()), 0.0];
        let mut hi = vec![64f64.ln(), 64f64.ln(), 64f64.ln(), 2.0];
        lo.resize(n, f64::NEG_INFINITY);
        hi.resize(n, f64::INFINITY);
        let cost = |q: &[f64]| resid(q).iter().map(|v| v * v).sum::<f64>();
        let mut starts: Vec<Vec<f64>> =
            [1.0, 1.4].iter().map(|&sat| [g0.x, g0.y, g0.z, sat].into_iter().chain(id.iter().copied()).collect()).collect();
        // Free rows: also start from the Preserve Luminance fit (it is one of their solutions).
        if !pl {
            if let Ok(f) = fit_chart(patches, &FitSettings { mixer_preserve: true, ..*s }) {
                if let Some(c) = f.chain {
                    starts.push(
                        [c.gains[0].ln(), c.gains[1].ln(), c.gains[2].ln(), c.saturation]
                            .into_iter()
                            .chain(c.mixer.rows.iter().flatten().copied())
                            .collect(),
                    );
                }
            }
        }
        let best = starts
            .iter()
            .map(|q0| bounded_lm(q0, &lo, &hi, &resid, 400))
            .min_by(|a, b| cost(a).total_cmp(&cost(b)))
            .expect("starts");
        let c = unpack(&best);
        if c.saturation >= 1.999 {
            fit.notes.push("Saturation reached Resolve's maximum (100): the chain wanted more".into());
        }
        if c.mixer.rows.iter().flatten().any(|v| v.abs() > 2.0) {
            fit.notes.push("some RGB Mixer values are beyond ±2: Resolve's sliders may not reach them; Restraint keeps them smaller".into());
        }
        fit.chain = Some(c);
    }
    if s.model.has_tps() {
        // In DI DWG, after the matrix (identity for TPS3D alone): a gray balance curve, then
        // the spline through the colour patches (all, or the six primaries) and the grays,
        // plus the identity anchors (tps.rs). Colour only: each target is moved to its
        // patch's own level, so neither stage changes brightness.
        let enc = |x: &Vec3| (davinci::xyz_to_dwg() * x).map(di_encode);
        let src: Vec<Vec3> = (0..patches.len()).map(|i| enc(&fit.apply(&patches[i].xyz))).collect();
        let grays: Vec<Vec3> = neutrals.iter().map(|&i| src[i]).collect();
        let curve = GrayCurve::balance(&grays).ok_or("TPS3D needs at least 2 usable grays that get brighter in every channel")?;
        let level = |v: &Vec3| (v.x + v.y + v.z) / 3.0;
        let colour = |i: usize| match s.tps_patches {
            TpsPatches::All => i < 18,
            TpsPatches::Primaries => PRIMARIES.contains(&i),
        };
        let pts: Vec<(usize, TpsPoint)> = used
            .iter()
            .copied()
            .filter(|&i| colour(i) || patches[i].neutral)
            .map(|i| {
                let from = curve.apply(&src[i]);
                // Grays: identity (the curve already put them on the neutral axis, where the
                // gray correction keeps them), as TPS3D Fast merges its neutrals.
                let to = if patches[i].neutral {
                    from
                } else {
                    let t = enc(&target[i]);
                    t + Vec3::repeat(level(&from) - level(&t))
                };
                (i, TpsPoint { from, to, weight: weight(i) })
            })
            .collect();
        // Synthetic neutrals at every patch's level (after the curve), grays included.
        let levels: Vec<Vec3> = pts.iter().map(|p| p.1.from).collect();
        let anchors = identity_anchors(&levels);
        let build = |skip: Option<usize>| -> Vec<TpsPoint> {
            dedupe(pts.iter().enumerate().filter(|(k, _)| Some(*k) != skip).map(|(_, p)| p.1).chain(anchors.iter().copied()).collect())
        };
        match fit_tps(&build(None), s.tps_smoothing) {
            Some(t) => {
                // Leave one out: each patch predicted by a spline that never saw it.
                let mut loo = 0.0;
                for (j, (i, _)) in pts.iter().enumerate() {
                    let mut f2 = fit.clone();
                    f2.tps = fit_tps(&build(Some(j)), s.tps_smoothing).map(|t| Tps { curve: Some(curve.clone()), ..t });
                    loo += de(&f2, *i);
                }
                fit.tps = Some(Tps { curve: Some(curve.clone()), ..t });
                fit.tps_check = Some(loo / pts.len().max(1) as f64);
            }
            None => return Err("the spline could not be fitted (the patches don't span colour space)".into()),
        }
        // For comparison: the matrix on the same chart, and its own leave-one-out.
        let ms = FitSettings { model: Model::Matrix, ..*s };
        // (For Matrix + TPS3D, the matrix is the one before the spline: same numbers.)
        let mm = fit_chart(patches, &ms)?;
        fit.mean_matrix = mm.mean_after;
        let mut loo = (0.0, 0usize);
        for &(i, _) in &pts {
            let mut p2 = patches.to_vec();
            p2[i].used = false;
            if let Ok(f2) = fit_chart(&p2, &ms) {
                loo.0 += f2.de_after[i];
                loo.1 += 1;
            }
        }
        fit.matrix_check = (loo.1 > 0).then_some(loo.0 / loo.1 as f64);
    }
    let de_after: Vec<f64> = (0..patches.len()).map(|i| de(&fit, i)).collect();
    if let (Some(c), Some(mc)) = (fit.tps_check, fit.matrix_check) {
        if c >= mc - 0.1 {
            fit.notes.push(format!(
                "TPS3D matches the chart but predicts other colours no better than the 3×3 matrix (cross-check {c:.1} vs {mc:.1} ΔE2000)"
            ));
        }
    }
    let g = {
        let idx = if mids.len() >= 2 { &mids } else { &neutrals };
        let w: Vec3 = idx.iter().map(|&i| patches[i].xyz).sum();
        fit.apply(&w).y / w.y
    };
    fit.mean_before = mean(&fit.de_before, &used);
    fit.mean_after = mean(&de_after, &used);
    fit.max_after = used.iter().map(|&i| de_after[i]).fold(0.0, f64::max);
    fit.neutral_after = mean(&de_after, &neutrals);
    fit.neutral_gain = g;
    fit.de_after = de_after;
    if let Some(m) = &nm {
        let (b0, c0, ch0) = m.measure(&still);
        let (b, c, ch) = m.measure(&|x: &Vec3| fit.apply(x));
        let w = wb(None);
        let (wb_b, wb_c, wb_ch) = m.measure(&|x: &Vec3| w * x);
        let rel = |a: f64, b: f64| if b > 1e-12 { a / b } else { f64::NAN };
        fit.noise = Some(NoiseReport {
            brightness: rel(b, b0),
            colour: rel(c, c0),
            channels: std::array::from_fn(|i| rel(ch[i], ch0[i])),
            wb_brightness: rel(wb_b, b0),
            wb_colour: rel(wb_c, c0),
            wb_channels: std::array::from_fn(|i| rel(wb_ch[i], ch0[i])),
            patch: m.patch,
            measured: m.measured,
        });
    }
    // What a clipped pixel (equal R, G, B, linear DWG) comes out as.
    let w = davinci::xyz_to_dwg() * fit.apply(&(davinci::dwg_to_xyz() * Vec3::repeat(1.0)));
    if w.min() < 0.8 * w.max() {
        fit.notes.push(format!(
            "clipped white comes out tinted (R {:.2} : G {:.2} : B {:.2}): turn on Highlight protection{}",
            w.x / w.max(),
            w.y / w.max(),
            w.z / w.max(),
            if s.model.has_matrix() { ", or white-balance in the raw decode and tick “WB Done In Raw” in the DCTL" } else { "" }
        ));
    }
    if fit.mean_after > 6.0 {
        fit.notes.push(format!(
            "{:.1} ΔE2000 left after correcting: {} can't fully undo this camera's colours here (typical under strongly \
             coloured or filtered light, or with a look baked into the still)",
            fit.mean_after,
            match s.model {
                Model::Matrix => "a 3×3 matrix",
                Model::MatrixTone => "a matrix and tone curve",
                Model::Tps => "TPS3D",
                Model::MatrixTps => "Matrix + TPS3D",
                Model::Mixer => "an RGB Mixer",
                Model::Nodes => "gain, saturation and an RGB Mixer",
            }
        ));
    }
    Ok(fit)
}

fn tone_xyz(tone: Option<&Tone>, xyz: &Vec3) -> Vec3 {
    match tone {
        Some(t) => davinci::dwg_to_xyz() * t.apply(&(davinci::xyz_to_dwg() * xyz)),
        None => *xyz,
    }
}

/// Box-bounded Levenberg–Marquardt (central differences, projected steps).
pub(crate) fn bounded_lm(p0: &[f64], lo: &[f64], hi: &[f64], resid: &dyn Fn(&[f64]) -> Vec<f64>, iters: usize) -> Vec<f64> {
    let n = p0.len();
    let mut p: Vec<f64> = p0.iter().enumerate().map(|(k, v)| v.clamp(lo[k], hi[k])).collect();
    let mut r = resid(&p);
    let cost = |r: &[f64]| r.iter().map(|v| v * v).sum::<f64>();
    let mut c = cost(&r);
    let mut lambda = 1e-3;
    for _ in 0..iters {
        let m = r.len();
        let mut j = DMatrix::<f64>::zeros(m, n);
        for k in 0..n {
            let h = 1e-6 * (1.0 + p[k].abs());
            let mut pp = p.clone();
            pp[k] = (p[k] + h).min(hi[k]);
            let up = pp[k];
            let rp = resid(&pp);
            pp[k] = (p[k] - h).max(lo[k]);
            let dn = pp[k];
            let rm = resid(&pp);
            let span = up - dn;
            if span <= 0.0 {
                continue;
            }
            for i in 0..m {
                j[(i, k)] = (rp[i] - rm[i]) / span;
            }
        }
        let rv = DVector::from_vec(r.clone());
        let jtj = j.transpose() * &j;
        let g = j.transpose() * &rv;
        let free: Vec<usize> = (0..n).filter(|&k| !((p[k] <= lo[k] && g[k] > 0.0) || (p[k] >= hi[k] && g[k] < 0.0))).collect();
        if free.is_empty() || free.iter().all(|&k| g[k].abs() < 1e-12) {
            break;
        }
        let mut improved = false;
        for _ in 0..20 {
            let nf = free.len();
            let mut a = DMatrix::from_fn(nf, nf, |i, k| jtj[(free[i], free[k])]);
            for d in 0..nf {
                a[(d, d)] += lambda * jtj[(free[d], free[d])].max(1e-12);
            }
            let b = DVector::from_fn(nf, |i, _| -g[free[i]]);
            let Some(step) = a.lu().solve(&b) else {
                lambda *= 10.0;
                continue;
            };
            let mut pn = p.clone();
            for (i, &k) in free.iter().enumerate() {
                pn[k] = (p[k] + step[i]).clamp(lo[k], hi[k]);
            }
            let rn = resid(&pn);
            let cn = cost(&rn);
            if cn < c {
                let rel = (c - cn) / c.max(1e-300);
                p = pn;
                r = rn;
                c = cn;
                lambda = (lambda * 0.3).max(1e-12);
                improved = true;
                if rel < 1e-10 {
                    return p;
                }
                break;
            }
            lambda *= 10.0;
        }
        if !improved {
            break;
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::reference::ChartEdition;

    fn patches(f: impl Fn(&Vec3) -> Vec3) -> Vec<FitPatch> {
        ChartEdition::After2014
            .xyz_d65()
            .iter()
            .enumerate()
            .map(|(i, t)| FitPatch { xyz: f(t), target: *t, neutral: i >= 18, used: true, noise: None })
            .collect()
    }

    fn cam() -> Mat3 {
        // A camera "look" that keeps D65 neutral, plus an exposure of −1 stop.
        let m = Mat3::new(1.12, -0.10, 0.03, -0.04, 1.05, -0.02, 0.02, -0.09, 1.15);
        let w = whites::D65.to_xyz();
        let g = m * w;
        Mat3::from_diagonal(&w.component_div(&g)) * m * 0.5
    }

    #[test]
    fn matrix_recovers_the_inverse() {
        let c = cam();
        let p = patches(|t| c * t);
        let f = fit_chart(&p, &FitSettings::default()).unwrap();
        assert!(f.mean_after < 1e-4, "{}", f.mean_after);
        assert!((f.m_xyz * c - Mat3::identity()).abs().max() < 1e-5, "{}", f.m_xyz * c);
        assert!((f.exposure_ratio - 0.5).abs() < 0.01, "{}", f.exposure_ratio);
        assert!(f.mean_before > 1.0);
        // Keep: same colours, unity neutral gain.
        let f = fit_chart(&p, &FitSettings { exposure: Exposure::Keep, ..Default::default() }).unwrap();
        assert!(f.mean_after < 1e-4 && (f.neutral_gain - 1.0).abs() < 1e-3, "{} {}", f.mean_after, f.neutral_gain);
    }

    #[test]
    fn tone_model_undoes_a_power_curve() {
        let c = cam();
        let tone = Tone { power: [1.25, 1.2, 1.3], black: [0.0; 3] };
        // Footage = inverse tone of the true colours (in DWG), so the fitted tone is ~tone.
        let inv = |x: f64, p: f64| if x > 0.0 { 0.18 * (x / 0.18).powf(1.0 / p) } else { x };
        let p = patches(|t| {
            let d = davinci::xyz_to_dwg() * (c * t);
            let d = Vec3::new(inv(d.x, tone.power[0]), inv(d.y, tone.power[1]), inv(d.z, tone.power[2]));
            davinci::dwg_to_xyz() * d
        });
        let m = fit_chart(&p, &FitSettings::default()).unwrap();
        let t = fit_chart(&p, &FitSettings { model: Model::MatrixTone, ..Default::default() }).unwrap();
        assert!(t.mean_after < 0.3 && t.mean_after < 0.3 * m.mean_after, "tone {} vs matrix {}", t.mean_after, m.mean_after);
    }

    /// A cyan underwater-like cast in DWG (red barely recorded), as XYZ → XYZ.
    fn cast() -> Mat3 {
        let c = Mat3::new(0.5, 0.05, 0.0, 0.0, 0.8, 0.02, 0.0, 0.03, 1.0);
        davinci::dwg_to_xyz() * c * davinci::xyz_to_dwg()
    }

    fn row_sums_dwg(f: &ChartFit) -> Vec3 {
        f.m_dwg * Vec3::repeat(1.0)
    }

    #[test]
    fn white_balance_split_and_preserve_neutrals() {
        // A look that keeps D65 neutral: (almost) no white balance, preserving costs next
        // to nothing (the chart's grays are slightly tinted, so the look moves them a bit).
        let c = cam();
        let p = patches(|t| c * t);
        let s = FitSettings { preserve_neutrals: true, ..Default::default() };
        let f = fit_chart(&p, &s).unwrap();
        assert!(f.mean_after < 0.1, "{}", f.mean_after);
        assert!(f.wb_gains.iter().all(|g| (g - 1.0).abs() < 0.01), "{:?}", f.wb_gains);
        let r = f.m_dwg_after_wb * Vec3::repeat(1.0);
        assert!((r.x - r.y).abs() < 1e-9 && (r.z - r.y).abs() < 1e-9, "{r}");
        // A cast: the free fit turns equal RGB red. Split into white balance + matrix,
        // the matrix keeps (nearly) neutral, exactly so when preserving, and preserving
        // fits as well because the white balance does the balancing.
        let c = cast();
        let p = patches(|t| c * t);
        let free = fit_chart(&p, &FitSettings::default()).unwrap();
        let w = row_sums_dwg(&free);
        assert!(w.x > 1.5 * w.y, "free fit keeps white? {w}");
        assert!(free.notes.iter().any(|n| n.contains("clipped white")), "{:?}", free.notes);
        // Gray = row sums of the cast: R 0.55 : G 0.82 : B 1.03; gains undo it.
        assert!((free.gray_dwg[0] - 0.55 / 0.82).abs() < 0.01 && (free.gray_dwg[2] - 1.03 / 0.82).abs() < 0.01, "{:?}", free.gray_dwg);
        // (to the chart's gray, within a couple of percent of equal RGB)
        assert!((free.wb_gains[0] * free.gray_dwg[0] - 1.0).abs() < 0.03 && (free.wb_gains[2] * free.gray_dwg[2] - 1.0).abs() < 0.03, "{:?}", free.wb_gains);
        let n = free.m_dwg_after_wb * Vec3::repeat(1.0);
        assert!((n.x / n.y - 1.0).abs() < 0.02 && (n.z / n.y - 1.0).abs() < 0.02, "{n}");
        let f = fit_chart(&p, &s).unwrap();
        let r = f.m_dwg_after_wb * Vec3::repeat(1.0);
        assert!((r.x - r.y).abs() < 1e-9 && (r.z - r.y).abs() < 1e-9, "{r}");
        assert!(f.mean_after < free.mean_after + 0.05 && f.mean_after < 0.05, "{} vs {}", f.mean_after, free.mean_after);
        // The pieces multiply back to the whole correction; white balance off keeps
        // equal RGB equal.
        let x = Vec3::new(0.3, 0.5, 0.7);
        let xyz = davinci::dwg_to_xyz() * x;
        let whole = davinci::xyz_to_dwg() * f.apply(&xyz);
        let split = f.m_dwg_after_wb * x.component_mul(&Vec3::from(f.wb_gains));
        assert!((whole - split).abs().max() < 1e-9);
        let e = davinci::xyz_to_dwg() * f.apply_wb(&(davinci::dwg_to_xyz() * Vec3::repeat(0.7)), false);
        assert!((e.x - e.y).abs() < 1e-9 && (e.z - e.y).abs() < 1e-9, "{e}");
        // Neutral lock is ignored, the result the same.
        let g = fit_chart(&p, &FitSettings { lock_neutral: false, ..s }).unwrap();
        assert!((g.m_xyz - f.m_xyz).abs().max() < 1e-6);
        // Tone model: one curve for all channels, still neutral-preserving after the WB.
        let t = fit_chart(&p, &FitSettings { model: Model::MatrixTone, ..s }).unwrap();
        let tone = t.tone.unwrap();
        assert!(tone.power[0] == tone.power[1] && tone.power[1] == tone.power[2] && tone.black[0] == tone.black[2]);
        let y = davinci::xyz_to_dwg() * t.apply_wb(&(davinci::dwg_to_xyz() * Vec3::repeat(0.7)), false);
        assert!((y.x - y.y).abs() < 1e-9 * y.y.abs().max(1.0) && (y.z - y.y).abs() < 1e-9 * y.y.abs().max(1.0), "{y}");
        assert!(t.mean_after < f.mean_after + 0.3, "{} vs {}", t.mean_after, f.mean_after);
    }

    #[test]
    fn highlight_protection_turns_clipped_white_white() {
        use crate::chart::highlights::{ClipSource, Highlights};
        let c = cast();
        let p = patches(|t| c * t);
        let f = fit_chart(&p, &FitSettings::default()).unwrap();
        let hl = Highlights {
            enabled: true,
            clip_di: 0.68,
            source: ClipSource::Set,
            measured_di: 0.68,
            measured_source: ClipSource::Set,
            softness: 1.0,
            strength: 1.0,
        };
        let lc = davinci::di_decode(0.68);
        let chroma = |v: &Vec3| (v.x / (v.x + v.y + v.z), v.y / (v.x + v.y + v.z));
        let d65 = chroma(&(davinci::dwg_to_xyz() * Vec3::repeat(1.0)));
        // Clipped in every channel: rebuilt to the camera's white, which the correction
        // makes neutral; unprotected it is far from neutral. Both with the white balance
        // on and (camera white = equal RGB) off.
        for wb in [true, false] {
            let px = Vec3::repeat(lc);
            let out = chroma(&hl.apply(&f, &px, wb));
            assert!((out.0 - d65.0).abs() < 2e-3 && (out.1 - d65.1).abs() < 2e-3, "wb {wb}: {out:?} vs {d65:?}");
        }
        let raw = chroma(&f.apply(&(davinci::dwg_to_xyz() * Vec3::repeat(lc))));
        assert!((raw.0 - d65.0).abs() > 0.02, "unprotected {raw:?}");
        // Well below the clip: untouched. A channel far below the clip next to a clipped
        // one: untouched too.
        let px = Vec3::new(0.05, 0.1, 0.12);
        assert!((hl.apply(&f, &px, true) - f.apply(&(davinci::dwg_to_xyz() * px))).abs().max() < 1e-12);
        let px = Vec3::new(0.05 * lc, lc, 0.04 * lc);
        let rb = hl.rebuild(&px, &Highlights::camera_white(&f, true));
        assert!((rb - px).abs().max() < 1e-12, "{rb}");
        assert_eq!(hl.weight(lc * 0.5), 0.0);
        assert!((hl.weight(lc * 0.5f64.sqrt()) - 0.5).abs() < 1e-9);
        // Off: the plain correction.
        let off = Highlights { enabled: false, ..hl };
        let px = Vec3::repeat(lc);
        assert!((off.apply(&f, &px, true) - f.apply(&(davinci::dwg_to_xyz() * px))).abs().max() < 1e-12);
    }

    /// A camera whose saturated colours bend smoothly (in DI): no matrix undoes it.
    fn bent(t: &Vec3) -> Vec3 {
        let d = (davinci::xyz_to_dwg() * (cam() * t)).map(di_encode);
        let c = d - Vec3::repeat((d.x + d.y + d.z) / 3.0);
        let e = d + Vec3::new(0.6 * c.y * c.z, -0.5 * c.x * c.z, 0.4 * c.x * c.y) * 10.0 + c * (0.8 * c.norm());
        davinci::dwg_to_xyz() * e.map(crate::spaces::curves::di_decode)
    }

    #[test]
    fn tps3d_changes_colour_only() {
        let p = patches(bent);
        let s = fit_chart(&p, &FitSettings { model: Model::Tps, ..Default::default() }).unwrap();
        let t = s.tps.as_ref().unwrap();
        // No matrix, no white balance, exposure kept.
        assert_eq!(s.m_xyz, Mat3::identity());
        assert_eq!(s.wb_gains, [1.0; 3]);
        assert_eq!(s.settings.exposure, Exposure::Keep);
        assert!(t.curve.is_some());
        // Every pixel keeps its level (mean of its DI channels), anywhere.
        let level = |v: &Vec3| (v.x + v.y + v.z) / 3.0;
        for k in 0..200 {
            let f = k as f64;
            let d = Vec3::new((f * 0.137).fract() * 0.9 - 0.05, (f * 0.291).fract() * 0.9 - 0.05, (f * 0.533).fract() * 0.9 - 0.05);
            let o = t.apply_di(&d);
            assert!((level(&o) - level(&d)).abs() < 1e-9, "{d}: {o}");
        }
        // The patches get the target's colour (chroma in DI) at their own level, the grays
        // become neutral, and the spline leaves the neutral axis alone.
        let enc = |x: &Vec3| (davinci::xyz_to_dwg() * x).map(di_encode);
        for (i, q) in p.iter().enumerate() {
            let o = enc(&s.apply(&q.xyz));
            let t = enc(&(q.target * s.exposure_ratio));
            let chroma = |v: &Vec3| v - Vec3::repeat(level(v));
            let want = if q.neutral { Vec3::zeros() } else { chroma(&t) };
            assert!((chroma(&o) - want).norm() < 1e-6, "{i}: {o} vs {t}");
            assert!((level(&o) - level(&enc(&q.xyz))).abs() < 1e-9);
        }
        for l in [0.05, 0.4, 0.9] {
            let d = Vec3::repeat(l);
            assert!((t.spline_di(&d) - d).norm() < 1e-12);
        }
        assert!(s.tps_check.is_some() && s.matrix_check.is_some());
        // Six primaries: still exact (in colour) on those.
        let q = fit_chart(&p, &FitSettings { model: Model::Tps, tps_patches: TpsPatches::Primaries, ..Default::default() }).unwrap();
        let o = enc(&q.apply(&p[14].xyz));
        let t = enc(&(p[14].target * q.exposure_ratio));
        assert!(((o - Vec3::repeat(level(&o))) - (t - Vec3::repeat(level(&t)))).norm() < 1e-6);
    }

    #[test]
    fn matrix_then_tps3d() {
        let p = patches(bent);
        let m = fit_chart(&p, &FitSettings::default()).unwrap();
        let s = fit_chart(&p, &FitSettings { model: Model::MatrixTps, ..Default::default() }).unwrap();
        assert!(s.tps.is_some() && m.tps.is_none());
        // The same matrix as the matrix model, then the spline on what it leaves.
        assert!((s.m_xyz - m.m_xyz).abs().max() < 1e-9);
        assert!((s.mean_matrix - m.mean_after).abs() < 1e-9);
        assert!(s.mean_after < 0.6 * m.mean_after, "{} vs {}", s.mean_after, m.mean_after);
        // The spline keeps the level the matrix gave.
        let enc = |x: &Vec3| (davinci::xyz_to_dwg() * x).map(di_encode);
        let level = |v: &Vec3| (v.x + v.y + v.z) / 3.0;
        for q in &p {
            let a = enc(&m.apply(&q.xyz));
            let b = enc(&s.apply(&q.xyz));
            assert!((level(&a) - level(&b)).abs() < 1e-9);
        }
    }

    #[test]
    fn rgb_mixer_recovers_a_mixer_look() {
        use crate::chart::mixer::{Mixer, MixerSpace};
        // A camera whose DI values went through a mixer (rows sum to 1): the fit finds its
        // inverse, with Preserve Luminance, exactly.
        let look = Mixer::from_params(&[0.12, -0.05, 0.08, 0.04, -0.03, 0.1], MixerSpace::Di, true);
        let p = patches(|t| look.apply_xyz(t));
        let f = fit_chart(&p, &FitSettings { model: Model::Mixer, ..Default::default() }).unwrap();
        let m = f.mixer.unwrap();
        assert!(m.preserve_luminance && m.space == MixerSpace::Di);
        for r in &m.rows {
            assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        assert!((m.matrix() * look.matrix() - Mat3::identity()).abs().max() < 1e-3, "{}", m.matrix() * look.matrix());
        assert!(f.mean_after < 0.01, "{}", f.mean_after);
        assert_eq!(f.m_xyz, Mat3::identity());
        // Free rows can also white-balance a cast (in log); preserving ones can't fully.
        let p = patches(|t| cast() * t);
        let free = fit_chart(&p, &FitSettings { model: Model::Mixer, mixer_preserve: false, ..Default::default() }).unwrap();
        let pres = fit_chart(&p, &FitSettings { model: Model::Mixer, ..Default::default() }).unwrap();
        assert!(free.neutral_after < pres.neutral_after, "{} vs {}", free.neutral_after, pres.neutral_after);
        // Linear: a mixer on linear values is a matrix in DWG.
        let lin = fit_chart(&p, &FitSettings { model: Model::Mixer, mixer_preserve: false, mixer_space: MixerSpace::Linear, ..Default::default() }).unwrap();
        assert!(lin.mean_after < free.mean_after + 3.0);
    }

    #[test]
    fn noise_aware_fit_trades_accuracy_for_less_noise() {
        // An underwater-like cast with a weak, noisy red (as in the file: red noise
        // relative to its signal far above green's and blue's).
        let mut p = patches(|t| cast() * t);
        let gray = davinci::xyz_to_dwg() * p[21].xyz;
        let noise = Mat3::from_diagonal(&Vec3::new(gray.x * 4e-4, gray.y * 1e-4, gray.z * 1e-4));
        for q in p.iter_mut() {
            q.noise = Some(noise);
        }
        for model in [Model::Matrix, Model::Nodes] {
            let base = fit_chart(&p, &FitSettings { model, ..Default::default() }).unwrap();
            let n0 = base.noise.unwrap();
            assert!(n0.measured && n0.patch == 21);
            // Off: exactly the plain fit.
            let same = fit_chart(&p, &FitSettings { model, noise: 0.0, noise_colour: 0.1, ..Default::default() }).unwrap();
            assert_eq!(same.de_after, base.de_after);
            let mut last = (base.mean_after, n0.brightness, n0.colour);
            for strength in [0.5, 1.5] {
                let f = fit_chart(&p, &FitSettings { model, noise: strength, ..Default::default() }).unwrap();
                let n = f.noise.unwrap();
                // Less noise (weighted, as the fit sees it), a little more chart error.
                assert!(n.brightness.powi(2) + 0.25 * n.colour.powi(2) < last.1.powi(2) + 0.25 * last.2.powi(2), "{model:?} {strength}: {n:?} vs {last:?}");
                assert!(f.mean_after >= last.0 - 1e-9, "{model:?} {strength}");
                last = (f.mean_after, n.brightness, n.colour);
            }
            // Colour noise counting less: less brightness noise.
            let f = fit_chart(&p, &FitSettings { model, noise: 1.5, noise_colour: 0.1, ..Default::default() }).unwrap();
            assert!(f.noise.unwrap().brightness < last.1, "{model:?}: {:?} vs {last:?}", f.noise);
        }
        // Without a measurement: assumed (variance ∝ level), still reported.
        let f = fit_chart(&patches(|t| cast() * t), &FitSettings::default()).unwrap();
        assert!(!f.noise.unwrap().measured);
    }

    #[test]
    fn node_chain_recovers_gain_saturation_and_mixer() {
        use crate::chart::mixer::{Mixer, MixerSpace, NodeChain, RESOLVE_SAT_WEIGHTS};
        // A camera look made of the inverse chain: the fit finds a chain that undoes it.
        let look = |t: &Vec3| -> Vec3 {
            let m = Mixer::from_params(&[0.05, -0.03, 0.04, 0.02, -0.02, 0.06], MixerSpace::Di, true);
            let c = NodeChain { gains: [0.5, 0.9, 1.1], saturation: 0.8, luma: RESOLVE_SAT_WEIGHTS, mixer: m };
            c.apply_xyz(t)
        };
        let p = patches(look);
        let f = fit_chart(&p, &FitSettings { model: Model::Nodes, ..Default::default() }).unwrap();
        let c = f.chain.unwrap();
        assert!(f.mean_after < 1.0, "{}", f.mean_after);
        assert!(c.gains[0] > c.gains[1] && c.saturation > 1.0, "{c:?}");
        assert_eq!(f.m_xyz, Mat3::identity());
        for r in &c.mixer.rows {
            assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        }
        assert!(c.text().contains("Saturation"));
        // Better than the mixer alone on an underwater-like cast.
        let p = patches(|t| cast() * t);
        let n = fit_chart(&p, &FitSettings { model: Model::Nodes, ..Default::default() }).unwrap();
        let m = fit_chart(&p, &FitSettings { model: Model::Mixer, ..Default::default() }).unwrap();
        assert!(n.mean_after < m.mean_after, "{} vs {}", n.mean_after, m.mean_after);
    }

    #[test]
    fn tone_curve_is_monotonic_and_continuous() {
        for p in [0.5, 0.8, 1.0, 1.4, 2.0] {
            let mut prev = f64::NEG_INFINITY;
            for k in -200..400 {
                let x = k as f64 * 0.0005 - 0.02;
                let y = tone_channel(x, p, 0.01);
                assert!(y > prev, "p {p} x {x}");
                prev = y;
            }
            let a = tone_channel(0.01 + TONE_TOE - 1e-12, p, 0.01);
            let b = tone_channel(0.01 + TONE_TOE + 1e-12, p, 0.01);
            assert!((a - b).abs() < 1e-9);
        }
    }
}
