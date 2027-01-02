//! Fit OpenDRT's look parameters so that OpenDRT reproduces a LUT ("LUT Match" presets).
//!
//! OpenDRT is fed DaVinci Wide Gamut / DaVinci Intermediate and renders to the LUT's own
//! display space; the LUT is fed the same scene colours in its camera encoding. The fit
//! minimises the perceptual difference (ΔE2000 for SDR, ΔE ITP for PQ) between the two
//! over a gray ramp and CIELAB hue rings across exposures (DECISIONS.md D24, D28):
//!
//! 1. Search every look × tonescale preset × creative white (D65/D75/D60) with the
//!    Display Grey Luminance matched to the LUT's middle gray.
//! 2. Fit the tonescale to the LUT's grays (D70), then refine the look from a fixed start
//!    (D71), held lightly to it, with bounded Levenberg–Marquardt over every look
//!    parameter (slider ranges as bounds) plus the grey level. Modules a preset has off
//!    are switched on at zero strength so the optimiser can use them.
//!    With Tone Tint on (default, D50) the LUT's gray-axis tint is carried by a Tone Tint
//!    recomputed for every candidate (creative white then stays D65); the LUT is always
//!    matched as it is.
//! 3. Safety checks on the result: finite in-range output, luminance that never falls as
//!    exposure rises (else the fit is redone with brilliance frozen), and smoothness
//!    compared with the stock presets.

use std::time::Instant;

use lutmatrix_opendrt::tables::{CWP_LABELS, LOOK_PRESET_LABELS, TONESCALE_PRESET_LABELS};
use lutmatrix_opendrt::{
    Config, HueShape, DisplayGamut as DrtGamut, Eotf, Kind, LookParams, OpenDrt, Presets, ToneParams, ToneTint, TONE_TINT_LO,
};
use nalgebra::{DMatrix, DVector};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::difference::{Metric, Scorer};
use crate::hue_layers::{self, with_tone, LayerFit, Tones};
use crate::hue_spline::{self, SplineFit};
use crate::gray_axis::{GrayAxis, GrayPoint, WhiteReading, VISIBLE_DUV};
use crate::lut::{Interpolation, Transform};
use crate::math::{whites, Mat3, Vec3};
use crate::sample::{hue_ring, RingLimit, Settings};
use crate::spaces::curves::{di_decode, di_encode};
use crate::tone_first::{self, First};
use crate::tone_swap::{self, ToneCurve};
use crate::work::{parallel_map, remember, render, with_threads, Key};
use crate::spaces::{davinci, CameraSpaceId, DisplayGamut, DisplayTransfer, InputSpace, OutputSpace};

#[derive(Debug, Error)]
pub enum MatchError {
    #[error("OpenDRT has no output matching {0}")]
    UnsupportedOutput(String),
    #[error("only {0} samples are inside the LUT's input range; is the input space right?")]
    TooFewSamples(usize),
}

/// Knobs of the fit. Defaults reproduce the earlier Python tool's method (D24).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchSettings {
    pub interpolation: Interpolation,
    pub metric: Metric,
    /// Gamut that bounds the sample hue rings. `None`: the LUT's input gamut, except
    /// ACES AP0 (mostly imaginary colours), which uses ARRI Wide Gamut 3 as a realistic
    /// camera gamut.
    pub ring_gamut: Option<CameraSpaceId>,
    /// Look parameters kept at the start preset's values, by name prefix ("brl" keeps
    /// brilliance and post brilliance). "grey" keeps the start grey level.
    pub freeze: Vec<String>,
    /// Pull towards the start preset (per parameter, in slider-range units).
    pub regularization: f64,
    /// Levenberg–Marquardt iterations per start.
    pub max_iterations: usize,
    /// Distinct (look, tonescale) starts to refine, when the fixed start isn't used (D71).
    pub starts: usize,
    /// Creative whites tried in the search (OpenDRT index: 0 D93 … 2 D65 … 5 D50).
    pub creative_whites: Vec<usize>,
    /// If the exposure sweep finds luminance falling with exposure, refit with
    /// brilliance frozen.
    pub auto_freeze_brilliance: bool,
    /// Carry the LUT's gray-axis tint as a Tone Tint (D50). Creative white is then D65
    /// (the tint holds the LUT's white too) and `creative_whites` is not searched.
    pub tone_tint: bool,
    /// Add Hue Shaping (D52): per-hue chroma, hue and brightness on OpenDRT's RGB ratios,
    /// fitted after the look parameters, together with them, on a denser sample set.
    pub hue_shape: bool,
    /// Add Hue Shaping's film layers and polynomials (D57), for hue warping that changes
    /// with exposure and saturation: fitted with the look values and the curves, folds
    /// ruled out by proof. Needs `hue_shape`.
    pub hue_layers: bool,
    /// Add Hue Shaping's TPS3D part on top (D56): a thin-plate spline, heavy to render.
    /// Off by default since 0.19 (named `hue_spline`, and on, in 0.18). Needs `hue_shape`.
    pub tps3d: bool,
    /// Keep Hue Shaping from adding noise (D53): 0 off; 1 (default) holds the fit's
    /// brightness and colour noise near the LUT's on low-chroma colours from −6 to +3 stops.
    pub hue_shape_noise: f64,
    /// Cap on brightness noise (D55): no colour of the noise report's grid may render the
    /// camera's noise brighter-noisier than this many times the LUT does (1.2, 1.1, 1.0).
    /// None: no cap. Works with Hue Shaping on or off; fits take a few minutes.
    #[serde(default)]
    pub noise_cap: Option<f64>,
    /// Refit away any fold the fit leaves (D51).
    pub fold_guard: bool,
    /// Worker threads (0 = all cores).
    pub threads: usize,
}

impl Default for MatchSettings {
    fn default() -> Self {
        MatchSettings {
            interpolation: Interpolation::Tetrahedral,
            metric: Metric::Auto,
            ring_gamut: None,
            freeze: Vec::new(),
            regularization: 0.0,
            max_iterations: 150,
            starts: 3,
            creative_whites: vec![2, 1, 3],
            auto_freeze_brilliance: true,
            tone_tint: true,
            hue_shape: true,
            hue_layers: true,
            tps3d: false,
            hue_shape_noise: 1.0,
            noise_cap: None,
            fold_guard: true,
            threads: 0,
        }
    }
}

/// The stock preset closest to the LUT.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Start {
    pub look: usize,
    pub tonescale: usize,
    /// OpenDRT creative white index (0 D93 … 5 D50).
    pub creative_white: usize,
    pub description: String,
    /// Weighted mean error of the unmodified preset (grey matched).
    pub score: f64,
}

/// Mean errors (ΔE2000 or ΔE ITP) over the training samples.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Score {
    pub mean: f64,
    /// Gray samples count 4×.
    pub weighted_mean: f64,
    pub p95: f64,
    pub max: f64,
    /// Mean over the gray ramp only (how well the gray axis is matched).
    #[serde(default)]
    pub gray_mean: f64,
}

/// A luminance reversal found by the exposure sweep.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reversal {
    /// "gray" or "hue 120°, 0.95 of camera gamut limit".
    pub colour: String,
    /// Exposure (stops relative to 18% gray) where luminance starts to fall.
    pub at_stops: f64,
    /// Fall in luminance, percent of the level before.
    pub drop_percent: f64,
}

/// Where folds are looked for: hues × chroma (fractions of the camera gamut's limit,
/// weighted to the gamut edge and near neutral, where they happen) × exposures.
pub fn fold_grid(ring_space: &InputSpace, output: &OutputSpace, hues: usize, sats: &[f64], stops: &[f64]) -> Vec<[f32; 3]> {
    let mut out = Vec::new();
    for s in stops {
        let st = Settings { hues, saturations: sats.to_vec(), ring_limit: RingLimit::Camera, ..Settings::default() };
        out.extend(hue_ring(&st, ring_space, output, 0.18 * 2f64.powf(*s)).into_iter().map(|(_, x)| to_di(&x)));
    }
    out
}

/// Step of [`fold_measure`] in DI code (≈ 1/18 stop): local, and large enough that f32
/// rounding stays well below the differences.
const FOLD_STEP: f32 = 4e-3;
/// The longer step, and the code change below which a channel gets it (f32 codes near 1 are
/// 6e-8 apart, and OpenDRT's stages add to that).
const LONG_STEP: f32 = 3e-2;
const WEAK: f64 = 1e-3;

/// Normalised Jacobian determinant of OpenDRT at input `p` (DI): det(J) / (‖J‖²_F/3)^{3/2},
/// 1 for a uniform scale, ≤ 0 where neighbouring colours fold over (swap order). Central
/// differences, taken without OpenDRT's final clamp: with it, a step that reaches the clip
/// limit bends the slopes of colours just inside it, and folds are seen where there are none.
/// None where a channel is within 0.2 % of a clip limit (flat there by design, and f32
/// rounding decides the sign of a near-zero determinant) or not finite.
pub fn fold_measure(drt: &OpenDrt, p: [f32; 3]) -> Option<f64> {
    fold_measures(drt, &[p])[0]
}

/// `c` without the final clamp to 0–1. "Rec.2020 (P3 Limited)" also clips to P3 before it goes to
/// Rec.2020, where the codes don't show it; as P3 they do, and the colours are the same (D73).
pub(crate) fn open_ended(c: &Config) -> Config {
    let display_gamut = match c.display_gamut {
        DrtGamut::Rec2020P3Limited => DrtGamut::P3D65,
        g => g,
    };
    Config { clamp: false, display_gamut, ..*c }
}

/// `c` on the other displays a preset is shown on, with their names: HDR (1000 nits, the most
/// OpenDRT's slider gives; P3-D65 PQ, whose colours Rec.2020 (P3 Limited) shares) and Rec.709.
/// Whatever display the LUT is for, folds are looked for on these too: in HDR there may be none,
/// for Rec.709 the fit does what it can (D73).
pub(crate) fn other_displays(c: &Config) -> Vec<(&'static str, Config)> {
    let p3 = matches!(c.display_gamut, DrtGamut::P3D65 | DrtGamut::Rec2020P3Limited);
    let mut v = Vec::new();
    if !(p3 && c.peak_nits == 1000.0) {
        v.push(("HDR, 1000 nits", Config { display_gamut: DrtGamut::P3D65, eotf: Eotf::Pq, peak_nits: 1000.0, ..*c }));
    }
    if !(c.display_gamut == DrtGamut::Rec709 && c.peak_nits == 100.0) {
        v.push(("Rec.709", Config { display_gamut: DrtGamut::Rec709, eotf: Eotf::Power24, peak_nits: 100.0, ..*c }));
    }
    v
}

/// `c` on its own display, then in HDR: where it must not fold.
fn required_displays(c: &Config) -> Vec<Config> {
    let hdr = other_displays(c).into_iter().map(|d| d.1).filter(|c| c.eotf == Eotf::Pq);
    std::iter::once(*c).chain(hdr).collect()
}

/// Folds of `c` over [`required_displays`].
fn required_folds(c: &Config, grid: &[[f32; 3]]) -> usize {
    required_displays(c).iter().map(|c| fold_scan(c, grid, 0.0).len()).sum()
}

/// [`fold_measure`] at many inputs.
fn fold_measures(drt: &OpenDrt, pts: &[[f32; 3]]) -> Vec<Option<f64>> {
    let mut out = vec![None; pts.len()];
    let drt = &OpenDrt::new(&open_ended(drt.config()));
    // Code 1 in SDR; in PQ the display's peak is lower (1 is 10,000 nits).
    let top = 0.998
        * match drt.config().eotf {
            Eotf::Pq => crate::spaces::display::pq_inverse_eotf(drt.config().peak_nits as f64) as f32,
            _ => 1.0,
        };
    let open: Vec<usize> = drt
        .apply_all(pts)
        .iter()
        .enumerate()
        .filter(|(_, o)| !o.iter().any(|v| !v.is_finite() || *v <= 0.002 || *v >= top))
        .map(|(i, _)| i)
        .collect();
    let around: Vec<[f32; 3]> = open
        .iter()
        .flat_map(|&i| {
            (0..6).map(move |k| {
                let mut q = pts[i];
                q[k / 2] += if k % 2 == 0 { FOLD_STEP } else { -FOLD_STEP };
                q
            })
        })
        .collect();
    let slopes = |o: &[[f32; 3]], k: usize, step: f32| -> [f64; 3] {
        std::array::from_fn(|c| ((o[2 * k][c] - o[2 * k + 1][c]) / (2.0 * step)) as f64)
    };
    // Rows of the transposed Jacobian (one per input channel); the determinant and the Frobenius
    // norm are the same.
    let mut rows: Vec<[[f64; 3]; 3]> = drt.apply_all(&around).chunks(6).map(|o| std::array::from_fn(|k| slopes(o, k, FOLD_STEP))).collect();
    // A dark channel of a bright pure colour moves the codes so little that f32 rounding can decide
    // the sign. Where there seems to be a fold, such a channel is measured again with a longer step.
    let weak: Vec<(usize, usize)> = (0..open.len())
        .filter(|&n| volume(&rows[n]).is_some_and(|v| v < FOLD_MARGIN))
        .flat_map(|n| (0..3).map(move |k| (n, k)))
        .filter(|&(n, k)| rows[n][k].iter().all(|v| v.abs() * 2.0 * (FOLD_STEP as f64) < WEAK))
        .collect();
    let longer: Vec<[f32; 3]> = weak
        .iter()
        .flat_map(|&(n, k)| {
            [LONG_STEP, -LONG_STEP].map(|h| {
                let mut q = pts[open[n]];
                q[k] += h;
                q
            })
        })
        .collect();
    for (&(n, k), o) in weak.iter().zip(drt.apply_all(&longer).chunks(2)) {
        rows[n][k] = slopes(o, 0, LONG_STEP);
    }
    for (&i, j) in open.iter().zip(&rows) {
        out[i] = volume(j);
    }
    out
}

/// det / (‖J‖²_F/3)^{3/2}; None if it isn't a number.
fn volume(j: &[[f64; 3]; 3]) -> Option<f64> {
    let det = j[0][0] * (j[1][1] * j[2][2] - j[1][2] * j[2][1]) - j[0][1] * (j[1][0] * j[2][2] - j[1][2] * j[2][0])
        + j[0][2] * (j[1][0] * j[2][1] - j[1][1] * j[2][0]);
    let f2: f64 = j.iter().flatten().map(|v| v * v).sum();
    (f2 > 0.0 && det.is_finite()).then(|| det / (f2 / 3.0).powf(1.5))
}

/// The fold scan grid (safety check and fold guard): 180 hues × 50 chroma steps to the
/// camera gamut's edge × −6…+6 stops.
const FOLD_HUES: usize = 180;
const FOLD_SATS: usize = 50;
fn fold_scan_grid(ring_space: &InputSpace, output: &OutputSpace) -> Vec<[f32; 3]> {
    fold_grid(
        ring_space,
        output,
        FOLD_HUES,
        &(1..=FOLD_SATS).map(|k| k as f64 / FOLD_SATS as f64).collect::<Vec<_>>(),
        &(-6..=6).map(|s| s as f64).collect::<Vec<_>>(),
    )
}

/// Indices of `grid` whose normalised determinant is below `margin` (at most
/// [`FOLD_MARGIN`]). The grid is rendered once per configuration: asking again, or for
/// another margin, reads the first answer.
pub(crate) fn fold_scan(cfg: &Config, grid: &[[f32; 3]], margin: f64) -> Vec<usize> {
    debug_assert!(margin <= FOLD_MARGIN);
    let some = grid.iter().step_by(97).flatten().map(|v| *v as f64);
    let key = Key::new("folds").of(cfg).numbers(some.chain([grid.len() as f64]));
    let (low, _) = remember(key, || {
        let d = OpenDrt::new(cfg);
        let blocks: Vec<(usize, &[[f32; 3]])> = grid.chunks(512).enumerate().map(|(k, b)| (512 * k, b)).collect();
        let found = parallel_map(&blocks, |(first, b)| {
            let v = fold_measures(&d, b);
            v.iter().enumerate().filter_map(|(i, v)| v.filter(|v| *v < FOLD_MARGIN).map(|v| (first + i, v))).collect::<Vec<_>>()
        });
        found.concat()
    });
    low.into_iter().filter(|(_, v)| *v < margin).map(|(i, _)| i).collect()
}

/// The fold guard pushes the determinant at least this far above 0.
pub(crate) const FOLD_MARGIN: f64 = 2e-3;
/// Penalty per unit of normalised determinant below the margin (ΔE units), first rounds.
const FOLD_WEIGHT: f64 = 400.0;
/// Fold guard rounds (scan, add folds to the penalty set, refit); the weight is doubled
/// every round after the fourth.
const FOLD_ROUNDS: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Safety {
    /// Every output over a 17³ input cube (−0.05…1.05) is finite and within 0–1.
    pub finite_in_range: bool,
    pub reversals: Vec<Reversal>,
    /// Largest second difference of output code along the lines of a 33³ DaVinci
    /// Intermediate cube: inside the camera gamut, ≤ +6 stops, unclipped channels only.
    pub roughness: f64,
    /// The same, largest over the stock looks.
    pub stock_roughness: f64,
    /// Folds (normalised Jacobian determinant ≤ 0) on a 180 hues × 50 chroma × 13
    /// exposures grid inside the camera gamut, outside clipped areas.
    #[serde(default)]
    pub folds: usize,
    /// The same, fewest over the stock looks (with the same display).
    #[serde(default)]
    pub stock_folds: usize,
    /// Folds on other displays (HDR at 1000 nits, Rec.709), by name. Empty in older reports.
    #[serde(default)]
    pub other_displays: Vec<(String, usize)>,
}

impl Safety {
    pub fn ok(&self) -> bool {
        self.finite_in_range && self.reversals.is_empty() && self.roughness <= 1.5 * self.stock_roughness && self.folds <= self.stock_folds
            && self.other_displays.iter().all(|d| d.1 == 0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenDrtMatch {
    pub lut_name: Option<String>,
    pub input: InputSpace,
    pub output: OutputSpace,
    pub metric: Metric,
    /// The fitted OpenDRT settings; `config.grey_nits` is the fitted Display Grey
    /// Luminance at 100 nits peak.
    pub config: Config,
    pub start: Start,
    /// Standard look + ACES-2.0 tonescale at 10 nits grey (a stock baseline).
    pub stock: Score,
    /// The best unmodified preset (grey matched).
    pub best_preset: Score,
    pub fitted: Score,
    pub samples_used: usize,
    pub samples_total: usize,
    pub frozen: Vec<String>,
    /// The LUT's gray axis, at whole stops.
    #[serde(default)]
    pub gray_axis: Vec<GrayPoint>,
    /// The fitted OpenDRT's gray axis at the same exposures (Tone Tint included).
    #[serde(default)]
    pub gray_axis_fitted: Vec<GrayPoint>,
    /// The colour of the brightest scene gray through the LUT, and through the fitted
    /// OpenDRT (D67); absent in older reports.
    #[serde(default)]
    pub white: Option<(WhiteReading, WhiteReading)>,
    pub safety: Safety,
    /// The fit's noise against the LUT's (D53); absent in older reports.
    #[serde(default)]
    pub noise: Option<NoiseReport>,
    pub notes: Vec<String>,
    pub seconds: f64,
    /// The colour's mean error under each stock tonescale, against what the LUT shows at the
    /// brightness it gives (D69): (its name, mean). Empty in older reports.
    #[serde(default)]
    pub tonescales: Vec<(String, f64)>,
    /// Stages taken from an earlier match of this LUT (D65); none in older reports.
    #[serde(default)]
    pub reused: Vec<String>,
}

/// How noisy the fitted OpenDRT renders camera noise compared with the LUT (D53): the
/// ratio of the CIELAB response to the same camera noise, over 72 hues × 0–50 % chroma ×
/// −6…+2 stops. Below 1: quieter than the LUT.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NoiseReport {
    /// Brightness (L*) noise ratio: 95th percentile and largest.
    pub brightness_p95: f64,
    pub brightness_max: f64,
    /// Colour (a*, b*) noise ratio: 95th percentile and largest.
    pub colour_p95: f64,
    pub colour_max: f64,
    /// Medians (0.20; None in older reports, as everything below).
    #[serde(default)]
    pub brightness_median: Option<f64>,
    #[serde(default)]
    pub colour_median: Option<f64>,
    /// The colour with the largest brightness noise ratio.
    #[serde(default)]
    pub worst: Option<NoiseSpot>,
    /// The ratios at each exposure, darkest first.
    #[serde(default)]
    pub by_stop: Vec<NoiseStop>,
    /// Stock OpenDRT's brightness noise against the LUT's: 95th percentile and largest.
    #[serde(default)]
    pub stock_brightness: Option<(f64, f64)>,
}

/// Where a noise ratio occurs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoiseSpot {
    /// Stops from middle gray.
    pub stops: f64,
    /// Hue name and CIELAB of the colour as the LUT shows it.
    pub colour: String,
    pub lab: [f64; 3],
}

/// Noise ratios at one exposure: median and largest over its colours.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NoiseStop {
    pub stops: f64,
    pub brightness_median: f64,
    pub brightness_max: f64,
    pub colour_median: f64,
    pub colour_max: f64,
}

/// Median, 95th percentile and largest of the finite values.
fn spread(v: impl Iterator<Item = f64>) -> Option<(f64, f64, f64)> {
    let mut v: Vec<f64> = v.filter(|x| x.is_finite()).collect();
    v.sort_by(|a, b| a.total_cmp(b));
    let at = |q: f64| v.get(((v.len().max(1) - 1) as f64 * q) as usize).copied();
    Some((at(0.5)?, at(0.95)?, at(1.0)?))
}

/// The noise report from each grid colour's (stops, CIELAB through the LUT, fit's ratios,
/// stock OpenDRT's brightness ratio); ratios are (brightness, colour).
fn noise_report(p: &[(f64, Vec3, (f64, f64), f64)]) -> Option<NoiseReport> {
    let (bm, bp, bx) = spread(p.iter().map(|p| p.2 .0))?;
    let (cm, cp, cx) = spread(p.iter().map(|p| p.2 .1))?;
    let worst = p.iter().filter(|p| p.2 .0.is_finite()).max_by(|a, b| a.2 .0.total_cmp(&b.2 .0)).map(|(stops, lab, ..)| {
        let c = lab.y.hypot(lab.z);
        let hue = lab.z.atan2(lab.y).to_degrees().rem_euclid(360.0);
        let colour = if c < 2.0 { "gray" } else { crate::analysis::hue_name(hue) };
        NoiseSpot { stops: *stops, colour: colour.into(), lab: (*lab).into() }
    });
    let mut stops: Vec<f64> = p.iter().map(|p| p.0).collect();
    stops.sort_by(|a, b| a.total_cmp(b));
    stops.dedup();
    let by_stop = stops
        .into_iter()
        .filter_map(|s| {
            let at = || p.iter().filter(move |p| p.0 == s);
            let (b, _, bx) = spread(at().map(|p| p.2 .0))?;
            let (c, _, cx) = spread(at().map(|p| p.2 .1))?;
            Some(NoiseStop { stops: s, brightness_median: b, brightness_max: bx, colour_median: c, colour_max: cx })
        })
        .collect();
    Some(NoiseReport {
        brightness_p95: bp,
        brightness_max: bx,
        colour_p95: cp,
        colour_max: cx,
        brightness_median: Some(bm),
        colour_median: Some(cm),
        worst,
        by_stop,
        stock_brightness: spread(p.iter().map(|p| p.3)).map(|(_, a, b)| (a, b)),
    })
}

/// Camera noise for the noise checks (D53), one sigma per channel in camera-linear light:
/// photon noise growing with √level (0.00036 at 18 % gray) plus a floor of 0.0004. Only
/// ratios to the LUT's response are used, and those hardly depend on the scale.
pub(crate) fn camera_noise(x: f64) -> f64 {
    0.002 * 0.18 * (x.max(0.0) / 0.18).sqrt() + 0.0004
}

/// Camera noise at `cam`: ± one sigma per channel (+r, −r, +g, −g, +b, −b).
pub(crate) fn noise_six(cam: &Vec3) -> [Vec3; 6] {
    std::array::from_fn(|k| {
        let mut p = *cam;
        p[k / 2] += camera_noise(cam[k / 2]) * if k % 2 == 0 { 1.0 } else { -1.0 };
        p
    })
}

/// The (brightness, colour) noise in CIELAB at the six points of [`noise_six`]: central
/// differences, summed in quadrature.
pub(crate) fn noise_of(lab: &[Vec3]) -> (f64, f64) {
    let (mut vl, mut vc) = (0.0, 0.0);
    for p in lab.chunks(2) {
        let d = (p[0] - p[1]) * 0.5;
        vl += d.x * d.x;
        vc += d.y * d.y + d.z * d.z;
    }
    (vl.sqrt(), vc.sqrt())
}

/// Camera-linear colours (inside the camera gamut) at the given chroma fractions of the
/// camera limit, `hues` hues, and neutral, at each exposure.
fn noise_points(ring_space: &InputSpace, output: &OutputSpace, to_cam: &Mat3, hues: usize, sats: &[f64], stops: &[i32]) -> Vec<Vec3> {
    let mut v = Vec::new();
    for s in stops {
        let level = 0.18 * 2f64.powi(*s);
        v.push(*to_cam * (whites::D65.to_xyz() * level));
        let st = Settings { hues, saturations: sats.to_vec(), ring_limit: RingLimit::Camera, ..Settings::default() };
        v.extend(hue_ring(&st, ring_space, output, level).into_iter().map(|(_, x)| *to_cam * x));
    }
    v.retain(|c| c.min() >= 0.0);
    v
}

/// The noise report's (and noise cap's) grid: 72 hues × these chroma fractions of the
/// camera limit (and neutral) × −6…+2 stops, inside the LUT's input range.
const NOISE_GRID_HUES: usize = 72;
const NOISE_GRID_SATS: [f64; 5] = [0.05, 0.1, 0.2, 0.35, 0.5];
/// Noise cap rounds; the penalty weight doubles every round after the fourth.
const NOISE_CAP_ROUNDS: usize = 14;
/// Noise cap penalty per unit of ratio above (cap − margin), first rounds.
const NOISE_CAP_WEIGHT: f64 = 20.0;
const NOISE_CAP_MARGIN: f64 = 0.01;

/// The noise limit's weight per unit of excess ratio, at `hue_shape_noise` = 1.
const NOISE_WEIGHT: f64 = 20.0;
/// Noise allowed above the LUT's before the limit pushes back.
const NOISE_MARGIN: f64 = 1.05;

struct Sample {
    target: Vec3,
    weight: f64,
    gray: bool,
}

/// The fitting problem: samples plus how to score an OpenDRT config on them.
struct Problem {
    samples: Vec<Sample>,
    /// The samples as OpenDRT's input.
    di: Vec<[f32; 3]>,
    /// The targets as the scorer compares them ([`Scorer::prepare`]).
    prepared: Vec<Vec3>,
    output: OutputSpace,
    scorer: Scorer,
}

/// OpenDRT display settings for a LUT output space.
pub(crate) fn drt_display(output: &OutputSpace) -> Result<(DrtGamut, Eotf, f32), MatchError> {
    let gamut = match output.gamut {
        DisplayGamut::Rec709 => DrtGamut::Rec709,
        DisplayGamut::P3D65 => DrtGamut::P3D65,
        DisplayGamut::P3D60 => DrtGamut::P3D60,
        DisplayGamut::P3Dci => DrtGamut::P3Dci,
        DisplayGamut::Rec2020 => DrtGamut::Rec2020P3Limited,
    };
    let (eotf, peak) = match output.transfer {
        DisplayTransfer::Gamma { gamma } if (gamma - 2.2).abs() < 1e-6 => (Eotf::Power22, 100.0),
        DisplayTransfer::Gamma { gamma } if (gamma - 2.4).abs() < 1e-6 => (Eotf::Power24, 100.0),
        DisplayTransfer::Gamma { gamma } if (gamma - 2.6).abs() < 1e-6 => (Eotf::Power26, 100.0),
        DisplayTransfer::Pq { peak_nits } => (Eotf::Pq, peak_nits as f32),
        _ => return Err(MatchError::UnsupportedOutput(output.name())),
    };
    Ok((gamut, eotf, peak))
}

/// Scene XYZ (D65, Y = 1 white) → OpenDRT input (DaVinci Intermediate, DWG).
pub(crate) fn to_di(xyz: &Vec3) -> [f32; 3] {
    let dwg = davinci::xyz_to_dwg() * xyz;
    [di_encode(dwg.x) as f32, di_encode(dwg.y) as f32, di_encode(dwg.z) as f32]
}

impl Problem {
    fn new(samples: Vec<([f32; 3], Sample)>, output: OutputSpace, scorer: Scorer) -> Problem {
        let (di, samples): (Vec<_>, Vec<_>) = samples.into_iter().unzip();
        let prepared = samples.iter().map(|s| scorer.prepare(&s.target)).collect();
        Problem { samples, di, prepared, output, scorer }
    }

    /// Everything a fit to these samples depends on.
    fn key(&self, step: &str) -> Key {
        let v = self.samples.iter().zip(&self.di).flat_map(|(s, d)| {
            [d[0] as f64, d[1] as f64, d[2] as f64, s.target.x, s.target.y, s.target.z, s.weight]
        });
        Key::new(step).of(&(self.output, self.scorer)).numbers(v)
    }

    fn display_xyz(&self, code: [f32; 3]) -> Vec3 {
        let c = Vec3::new(code[0] as f64, code[1] as f64, code[2] as f64);
        self.output.rgb_to_xyz() * self.output.decode(&c)
    }

    /// Per-sample error of `cfg`.
    fn errors(&self, cfg: &Config) -> Vec<f64> {
        let drt = OpenDrt::new(cfg);
        let to_xyz = self.output.rgb_to_xyz();
        drt.apply_all(&self.di)
            .iter()
            .zip(&self.prepared)
            .map(|(o, t)| {
                let xyz = to_xyz * self.output.decode(&Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64));
                let d = self.scorer.delta_prepared(&self.scorer.prepare(&xyz), t);
                if d.is_finite() {
                    d
                } else {
                    1e3
                }
            })
            .collect()
    }

    fn score(&self, cfg: &Config) -> Score {
        summarize(&self.errors(cfg), &self.samples)
    }

    fn weighted(&self, cfg: &Config) -> f64 {
        let e = self.errors(cfg);
        let wsum: f64 = self.samples.iter().map(|s| s.weight).sum();
        e.iter().zip(&self.samples).map(|(e, s)| e * s.weight).sum::<f64>() / wsum
    }
}

fn summarize(e: &[f64], samples: &[Sample]) -> Score {
    let n = e.len().max(1) as f64;
    let gray: Vec<f64> = e.iter().zip(samples).filter(|(_, s)| s.gray).map(|(e, _)| *e).collect();
    let wsum: f64 = samples.iter().map(|s| s.weight).sum();
    let mut sorted = e.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p95 = sorted.get(((sorted.len() as f64 * 0.95) as usize).min(sorted.len().saturating_sub(1))).copied();
    Score {
        mean: e.iter().sum::<f64>() / n,
        weighted_mean: e.iter().zip(samples).map(|(e, s)| e * s.weight).sum::<f64>() / wsum,
        p95: p95.unwrap_or(0.0),
        max: sorted.last().copied().unwrap_or(0.0),
        gray_mean: gray.iter().sum::<f64>() / gray.len().max(1) as f64,
    }
}

/// Training colours (XYZ, weight, is gray): gray ramp −7…+6 stops (weight 4); hue rings (24 hues × 0.3/0.6/0.9
/// of the camera ∩ display chroma limit) at −3…+2 stops; beyond-display rings (12 hues ×
/// 0.6/0.9 of the camera limit) at −1…+1 stops.
fn training_colours(ring_space: &InputSpace, output: &OutputSpace) -> Vec<(Vec3, f64, bool)> {
    let wn = whites::D65.to_xyz();
    let mut out = Vec::new();
    for k in 0..=26 {
        let s = -7.0 + 0.5 * k as f64;
        out.push((wn * (0.18 * 2f64.powf(s)), 4.0, true));
    }
    let ring = |hues: usize, sats: &[f64], limit: RingLimit, stops: f64| {
        let st = Settings { hues, saturations: sats.to_vec(), ring_limit: limit, ..Settings::default() };
        hue_ring(&st, ring_space, output, 0.18 * 2f64.powf(stops)).into_iter().map(|(_, x)| (x, 1.0, false))
    };
    for s in -3..=2 {
        out.extend(ring(24, &[0.3, 0.6, 0.9], RingLimit::CameraAndDisplay, s as f64));
    }
    for s in -1..=1 {
        out.extend(ring(12, &[0.6, 0.9], RingLimit::Camera, s as f64));
    }
    out
}

/// The denser set Hue Shaping is fitted on (D52): the gray ramp; 36 hues × 0.2…0.95 of the
/// camera ∩ display limit at −4…+3 stops; 24 hues × 0.6…0.95 of the camera limit at −2…+2
/// stops. The grays weigh 14 each (4 in the training set), so they keep the same share of
/// the total (about 18 %) among 3.6× as many colours.
fn dense_colours(ring_space: &InputSpace, output: &OutputSpace) -> Vec<(Vec3, f64, bool)> {
    let wn = whites::D65.to_xyz();
    let mut out: Vec<(Vec3, f64, bool)> = (0..=26).map(|k| (wn * (0.18 * 2f64.powf(-7.0 + 0.5 * k as f64)), 14.0, true)).collect();
    let ring = |hues: usize, sats: &[f64], limit: RingLimit, stops: f64| {
        let st = Settings { hues, saturations: sats.to_vec(), ring_limit: limit, ..Settings::default() };
        hue_ring(&st, ring_space, output, 0.18 * 2f64.powf(stops)).into_iter().map(|(_, x)| (x, 1.0, false))
    };
    for s in -4..=3 {
        out.extend(ring(36, &[0.2, 0.4, 0.6, 0.8, 0.95], RingLimit::CameraAndDisplay, s as f64));
    }
    for s in -2..=2 {
        out.extend(ring(24, &[0.6, 0.8, 0.95], RingLimit::Camera, s as f64));
    }
    out
}

/// Modules a preset may have off, with the parameters that make them a no-op at 0.
pub(crate) const NEUTRAL: [(&str, &[&str]); 9] = [
    ("tn_hcon_enable", &["tn_hcon"]),
    ("tn_lcon_enable", &["tn_lcon"]),
    ("ptl_enable", &["ptl_c", "ptl_m", "ptl_y"]),
    ("ptm_enable", &["ptm_low", "ptm_high"]),
    ("brl_enable", &["brl", "brl_r", "brl_g", "brl_b"]),
    ("brlp_enable", &["brlp", "brlp_r", "brlp_g", "brlp_b"]),
    ("hc_enable", &["hc_r"]),
    ("hs_rgb_enable", &["hs_r", "hs_g", "hs_b"]),
    ("hs_cmy_enable", &["hs_c", "hs_m", "hs_y"]),
];

/// Bradford cone response matrix (Lam 1985; CIE 160:2004), the same as OpenDRT's Tone
/// Tint uses (in f32 there).
fn bradford() -> Mat3 {
    Mat3::new(0.8951, 0.2664, -0.1614, -0.7502, 1.7135, 0.0367, 0.0389, -0.0685, 1.0296)
}

/// The Tone Tint that gives `cfg` the LUT's gray-axis colour (D50): at every measured gray
/// (`grays`: stops, the LUT's absolute XYZ), log2 of the Bradford gains from D65 to the
/// LUT's gray chromaticity, placed at the level OpenDRT's tonescale gives that gray
/// (`tsn_const`), then sampled at the tint's one-stop points (linear in log level, ends
/// held). None if fewer than two grays are usable.
pub fn fit_tone_tint(cfg: &Config, grays: &[(f64, Vec3)]) -> Option<ToneTint> {
    let mut plain = *cfg;
    plain.tone_tint = None;
    let drt = OpenDrt::new(&plain);
    let m = bradford();
    let d65 = whites::D65.to_xyz();
    let lms65 = m * (d65 / d65.y);
    let mut data: Vec<(f64, [f64; 3])> = Vec::new();
    for (stops, xyz) in grays {
        let key = drt.tone_key(to_di(&(d65 * (0.18 * 2f64.powf(*stops))))) as f64;
        let lms = m * (xyz / xyz.y);
        let lg = [0, 1, 2].map(|k| (lms[k] / lms65[k]).log2());
        if key > 0.0 && key.is_finite() && lg.iter().all(|v| v.is_finite()) && data.last().is_none_or(|d| key.log2() > d.0 + 1e-9) {
            data.push((key.log2(), lg));
        }
    }
    if data.len() < 2 {
        return None;
    }
    let at = |x: f64| -> [f64; 3] {
        if x <= data[0].0 {
            return data[0].1;
        }
        let last = data[data.len() - 1];
        if x >= last.0 {
            return last.1;
        }
        let i = data.partition_point(|d| d.0 <= x);
        let (a, b) = (data[i - 1], data[i]);
        let t = (x - a.0) / (b.0 - a.0);
        [0, 1, 2].map(|k| a.1[k] + t * (b.1[k] - a.1[k]))
    };
    Some(ToneTint { lg: std::array::from_fn(|j| at(TONE_TINT_LO as f64 + j as f64).map(|v| v as f32)) })
}

/// The DCTL's Display Grey Luminance slider, nits: the fit's limits for a normal LUT.
pub(crate) const GREY: (f64, f64) = (3.0, 25.0);
/// The fit's limits for Display Grey Luminance. A LUT made dark on purpose (day for night: 18%
/// gray at 0.2 nits) is under the slider, and gets limits around its own gray (D75); a
/// preset's gray is a factor on the slider, so the slider still works from there.
fn grey_limits(measured: f64) -> (f64, f64) {
    if measured >= GREY.0 {
        return GREY;
    }
    let g = measured.max(GREY_FLOOR);
    (g / 3.0, (g * 3.0).max(GREY.0))
}
/// Below this, 18% gray is black: nothing to fit.
const GREY_FLOOR: f64 = 0.05;
/// Weight of the look fits' hold on the look values, per slider range (D71).
const LOOK_HOLD: f64 = 10.0;
/// A LUT this close (weighted mean error) to a stock preset is that preset.
const STOCK_LIKE: f64 = 0.3;

/// (look, tonescale, creative white) of a stock preset.
type PresetId = (usize, usize, usize);

/// The optimisation variables: indices of free look parameters (+ grey) in [0, 1] units.
pub(crate) struct Vars {
    pub(crate) look_idx: Vec<usize>,
    /// Display Grey Luminance too, within these limits.
    pub(crate) grey: Option<(f64, f64)>,
    /// The Hue Shaping coefficients too (when the config has one).
    pub(crate) hue_shape: bool,
}

/// The softest Purity Compress Low (`ptl_c/m/y`) of the stock looks. Below it the softplus
/// turns into a hard clip at zero: a colour leaving the display gamut gets a kink (a visible
/// edge in gradients of saturated colour), so fits keep at least this much (D51).
pub const PTL_FLOOR: f32 = 0.05;

/// A look parameter's lower bound in the fit.
fn fit_min(i: usize) -> f32 {
    let p = &LookParams::info()[i];
    if matches!(p.name, "ptl_c" | "ptl_m" | "ptl_y") { p.min.max(PTL_FLOOR) } else { p.min }
}

impl Vars {
    pub(crate) fn new(freeze: &[String], grey: (f64, f64)) -> Vars {
        let frozen = |name: &str| freeze.iter().any(|f| name.starts_with(f.as_str()));
        let look_idx = LookParams::info()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind == Kind::Float && !frozen(p.name))
            .map(|(i, _)| i)
            .collect();
        Vars { look_idx, grey: (!freeze.iter().any(|f| f == "grey")).then_some(grey), hue_shape: false }
    }

    pub(crate) fn with_hue_shape(mut self) -> Vars {
        self.hue_shape = true;
        self
    }

    pub(crate) fn to_unit(&self, cfg: &Config) -> Vec<f64> {
        let a = cfg.look.to_array();
        let info = LookParams::info();
        let mut u: Vec<f64> = self
            .look_idx
            .iter()
            .map(|&i| ((a[i] - fit_min(i)) as f64 / (info[i].max - fit_min(i)) as f64).clamp(0.0, 1.0))
            .collect();
        if let Some((lo, hi)) = self.grey {
            u.push(((cfg.grey_nits as f64 - lo) / (hi - lo)).clamp(0.0, 1.0));
        }
        if let (true, Some(hs)) = (self.hue_shape, cfg.hue_shape.as_ref()) {
            for (v, (lo, hi)) in hs.to_vec().iter().zip(HueShape::bounds()) {
                u.push((((v - lo) / (hi - lo)) as f64).clamp(0.0, 1.0));
            }
        }
        u
    }

    pub(crate) fn apply(&self, base: &Config, u: &[f64]) -> Config {
        let mut cfg = *base;
        let mut a = cfg.look.to_array();
        let info = LookParams::info();
        for (k, &i) in self.look_idx.iter().enumerate() {
            a[i] = (fit_min(i) as f64 + u[k] * (info[i].max - fit_min(i)) as f64) as f32;
        }
        cfg.look = LookParams::from_array(&a);
        let mut k = self.look_idx.len();
        if let Some((lo, hi)) = self.grey {
            cfg.grey_nits = (lo + u[k] * (hi - lo)) as f32;
            k += 1;
        }
        if let (true, Some(hs)) = (self.hue_shape, cfg.hue_shape.as_mut()) {
            let v: Vec<f32> = HueShape::bounds().iter().zip(&u[k..]).map(|((lo, hi), t)| lo + (*t as f32) * (hi - lo)).collect();
            *hs = HueShape::from_vec(&v);
        }
        cfg
    }
}

/// The damped step of the unknowns `free` inside the box [0, 1]: what would leave it stops at
/// its limit, and the rest is solved again with that taken into account. None if the damping
/// is too small to solve. `damp`: the factor, and what it is added to the diagonal with.
pub(crate) fn boxed_step(h: &DMatrix<f64>, g: &DVector<f64>, damp: (f64, f64), u: &[f64], free: &[usize]) -> Option<Vec<f64>> {
    let mut step = vec![0.0; u.len()];
    let mut open = free.to_vec();
    let mut held: Vec<usize> = Vec::new();
    while !open.is_empty() {
        let a = DMatrix::from_fn(open.len(), open.len(), |x, y| {
            h[(open[x], open[y])] + if x == y { damp.0 * (h[(open[x], open[x])] + damp.1) } else { 0.0 }
        });
        let b = DVector::from_iterator(open.len(), open.iter().map(|&k| -g[k] - held.iter().map(|&i| h[(k, i)] * step[i]).sum::<f64>()));
        let s = a.cholesky()?.solve(&b);
        let out = |k: usize, s: f64| u[k] + s < 0.0 || u[k] + s > 1.0;
        let stop: Vec<usize> = (0..open.len()).filter(|&x| out(open[x], s[x])).collect();
        for (x, &k) in open.iter().enumerate() {
            step[k] = s[x].clamp(-u[k], 1.0 - u[k]);
        }
        if stop.is_empty() {
            break;
        }
        held.extend(stop.iter().map(|&x| open[x]));
        open.retain(|k| !held.contains(k));
    }
    Some(step)
}

/// Bounded Levenberg–Marquardt on u ∈ [0,1]ⁿ: forward-difference Jacobian (columns in
/// parallel), variables pinned at a bound by the gradient left out of the step, the
/// others solved inside the box ([`boxed_step`]).
pub(crate) fn bounded_lm(u0: Vec<f64>, resid: &(dyn Fn(&[f64]) -> Vec<f64> + Sync), max_iter: usize) -> Vec<f64> {
    bounded_lm_h(u0, resid, max_iter, 2e-3)
}

/// [`bounded_lm`] with Jacobian step `step` (in [0, 1] units).
pub(crate) fn bounded_lm_h(u0: Vec<f64>, resid: &(dyn Fn(&[f64]) -> Vec<f64> + Sync), max_iter: usize, step: f64) -> Vec<f64> {
    let n = u0.len();
    let mut u = u0;
    let mut r = resid(&u);
    let cost = |r: &[f64]| r.iter().map(|v| v * v).sum::<f64>();
    let mut c = cost(&r);
    let mut lambda = 1e-2;
    for _ in 0..max_iter {
        let m = r.len();
        let cols: Vec<Vec<f64>> = parallel_map(&(0..n).collect::<Vec<_>>(), |&k| {
            let h = if u[k] + step > 1.0 { -step } else { step };
            let mut up = u.clone();
            up[k] += h;
            resid(&up).iter().zip(&r).map(|(a, b)| (a - b) / h).collect()
        });
        let j = DMatrix::from_fn(m, n, |i, k| cols[k][i]);
        let rv = DVector::from_column_slice(&r);
        let jtj = j.transpose() * &j;
        let g = j.transpose() * &rv;
        let free: Vec<usize> = (0..n).filter(|&k| !((u[k] <= 0.0 && g[k] > 0.0) || (u[k] >= 1.0 && g[k] < 0.0))).collect();
        if free.is_empty() || free.iter().all(|&k| g[k].abs() < 1e-10) {
            break;
        }
        let mut improved = false;
        for _ in 0..12 {
            let Some(step) = boxed_step(&jtj, &g, (lambda, 1e-9), &u, &free) else {
                lambda *= 10.0;
                continue;
            };
            let un: Vec<f64> = u.iter().zip(&step).map(|(u, s)| (u + s).clamp(0.0, 1.0)).collect();
            let rn = resid(&un);
            let cn = cost(&rn);
            if cn < c {
                let rel = (c - cn) / c.max(1e-300);
                u = un;
                r = rn;
                c = cn;
                lambda = (lambda * 0.3).max(1e-9);
                improved = true;
                if rel < 1e-7 {
                    return u;
                }
                break;
            }
            lambda *= 10.0;
        }
        if !improved {
            break;
        }
    }
    u
}

/// A stock preset as a stickshift config with creative white `cwp` and grey `grey`.
fn preset_config(base: &Config, look: usize, tonescale: usize, cwp: usize, grey: f32) -> Config {
    let p = Config::from_presets(&Presets { look, tonescale, ..Presets::default() }).expect("preset exists");
    let mut cfg = *base;
    cfg.look = p.look;
    cfg.look.cwp = cwp as f32;
    // On a P3-D60 display OpenDRT lets grays below the Creative White Range fall back to the
    // display's own D60; with the range off they keep the preset's white at every level.
    cfg.look.cwp_lm = if base.display_gamut == DrtGamut::P3D60 { 0.0 } else { 0.25 };
    cfg.grey_nits = grey;
    cfg
}

/// Modules a preset has off, switched on at zero strength so a fit can use them.
fn neutral_modules(mut c: Config) -> Config {
    for (en, strengths) in NEUTRAL {
        if c.look.get(en) == Some(0.0) {
            c.look.set(en, 1.0);
            for s in strengths {
                c.look.set(s, 0.0);
            }
        }
    }
    c
}

/// `like` with every look value (not the tonescale or creative white) the mean of the stock
/// looks', modules a look has off counting as zero strength (D71).
fn average_look(like: &LookParams) -> LookParams {
    let stock: Vec<_> = (0..LOOK_PRESET_LABELS.len())
        .filter_map(LookParams::preset)
        .map(|look| neutral_modules(Config { look, ..Config::default() }).look.to_array())
        .collect();
    let mut a = like.to_array();
    for (i, p) in LookParams::info().iter().enumerate().filter(|(_, p)| !p.name.starts_with("tn_") && !p.name.starts_with("cwp")) {
        a[i] = match p.kind {
            Kind::Float => stock.iter().map(|s| s[i]).sum::<f32>() / stock.len() as f32,
            _ => 1.0,
        };
    }
    LookParams::from_array(&a)
}

fn describe(look: usize, tonescale: usize, cwp: usize) -> String {
    let tone = if tonescale == 0 { "its own".to_string() } else { TONESCALE_PRESET_LABELS[tonescale].to_string() };
    format!("{} look + {} tonescale, creative white {}", LOOK_PRESET_LABELS[look], tone, CWP_LABELS[cwp + 1])
}

/// Fit OpenDRT to `lut` (camera `input` → display `output`).
///
/// Each stage of the fit is remembered while the app is open, by everything it depends on:
/// matching the same LUT again with other settings only redoes the stages those settings
/// touch (D65).
pub fn match_opendrt(
    lut: &dyn Transform,
    lut_name: Option<String>,
    input: InputSpace,
    output: OutputSpace,
    settings: &MatchSettings,
) -> Result<OpenDrtMatch, MatchError> {
    with_threads(settings.threads, || match_on_pool(lut, lut_name, input, output, settings))
}

/// A look as a preset keeps it, scored against a LUT like a new fit: the same training colours,
/// metric and safety checks. `grey_nits` is the preset's, gray scale included.
#[allow(clippy::too_many_arguments)]
pub fn score_look(
    lut: &dyn Transform,
    input: InputSpace,
    output: OutputSpace,
    settings: &MatchSettings,
    look: LookParams,
    grey_nits: f32,
    tone_tint: Option<ToneTint>,
    hue_shape: Option<HueShape>,
) -> Result<(Score, Safety), MatchError> {
    with_threads(settings.threads, || {
        let (display_gamut, eotf, peak_nits) = drt_display(&output)?;
        let cfg = Config { display_gamut, eotf, peak_nits, surround: 0, clamp: true, look, grey_nits, tone_tint, hue_shape, ..Config::default() };
        let ring_space = ring_space(&input, settings);
        let to_cam = input.xyz_d65_to_rgb();
        let disp = output.rgb_to_xyz();
        let samples: Vec<_> = training_colours(&ring_space, &output)
            .into_iter()
            .filter_map(|(x, weight, gray)| {
                let cam = to_cam * x;
                let code = input.encode(&cam);
                let target = || disp * output.decode(&lut.apply_rgb(&code, settings.interpolation));
                (cam.min() >= -1e-9 && lut.in_domain_rgb(&code)).then(|| (to_di(&x), Sample { target: target(), weight, gray }))
            })
            .collect();
        if samples.len() < 40 {
            return Err(MatchError::TooFewSamples(samples.len()));
        }
        let metric = settings.metric.resolve(output.transfer.is_hdr());
        let scorer = Scorer { metric, lab_white: whites::D65.to_xyz() * output.peak_nits() };
        Ok((Problem::new(samples, output, scorer).score(&cfg), safety_checks(&cfg, &ring_space, &output)))
    })
}

/// The camera gamut fits are trained and checked in.
fn ring_space(input: &InputSpace, settings: &MatchSettings) -> InputSpace {
    let id = settings.ring_gamut.unwrap_or(match input.id {
        CameraSpaceId::Aces2065Ap0 => CameraSpaceId::ArriLogC3Awg3,
        id => id,
    });
    InputSpace { id, ..*input }
}

fn match_on_pool(
    lut: &dyn Transform,
    lut_name: Option<String>,
    input: InputSpace,
    output: OutputSpace,
    settings: &MatchSettings,
) -> Result<OpenDrtMatch, MatchError> {
    let t0 = Instant::now();
    let (dgamut, eotf, peak) = drt_display(&output)?;
    let base = Config { display_gamut: dgamut, eotf, peak_nits: peak, surround: 0, clamp: true, ..Config::default() };

    // Samples inside the camera gamut and the LUT's input domain.
    let ring_space = ring_space(&input, settings);
    let colours = training_colours(&ring_space, &output);
    let to_cam = input.xyz_d65_to_rgb();
    let metric = settings.metric.resolve(output.transfer.is_hdr());
    let scorer = Scorer { metric, lab_white: whites::D65.to_xyz() * output.peak_nits() };
    let disp = output.rgb_to_xyz();
    let axis = GrayAxis::measure(lut, &input, &output, settings.interpolation);
    let target = |code: &Vec3| disp * output.decode(&lut.apply_rgb(code, settings.interpolation));
    // With Tone Tint on, every candidate gets the tint that matches the LUT's grays.
    let grays = axis.tint_points().to_vec();
    let tint_on = settings.tone_tint && grays.len() >= 2;
    let tinted = |mut cfg: Config| -> Config {
        cfg.tone_tint = if tint_on { fit_tone_tint(&cfg, &grays) } else { None };
        cfg
    };
    let samples_total = colours.len();
    let make_samples = |colours: Vec<(Vec3, f64, bool)>| -> Vec<([f32; 3], Sample)> {
        colours
            .into_iter()
            .filter_map(|(x, w, gray)| {
                let cam = to_cam * x;
                let lut_in = input.encode(&cam);
                (cam.min() >= -1e-9 && lut.in_domain_rgb(&lut_in)).then(|| (to_di(&x), Sample { target: target(&lut_in), weight: w, gray }))
            })
            .collect()
    };
    // The LUT's colours under the stock tonescales (D69): what a scene colour should show.
    let seen = |x: &Vec3| {
        let code = input.encode(&(to_cam * x));
        lut.in_domain_rgb(&code).then(|| target(&code))
    };
    let own_tone = ToneCurve::new(|x| seen(x).map(|v| v.y));
    let tones: Vec<ToneCurve> =
        (1..TONESCALE_PRESET_LABELS.len()).map(|t| ToneCurve::of(&preset_config(&base, 0, t, 2, 10.0), &output)).collect();
    let shown_under = |tone: usize, x: &Vec3| tone_swap::carried(seen, &own_tone, &tones[tone - 1], x);
    let samples = make_samples(colours);
    if samples.len() < 40 {
        return Err(MatchError::TooFewSamples(samples.len()));
    }
    let samples_used = samples.len();

    // The LUT's 18% gray, as OpenDRT's Display Grey Luminance (defined at 100 nits).
    let gray = whites::D65.to_xyz() * 0.18;
    let gray_nits = target(&input.encode(&(to_cam * gray))).y;
    let grey_lut = match output.transfer {
        DisplayTransfer::Pq { peak_nits } => gray_nits / (1.0 + 0.13 * (peak_nits / 100.0).log2()),
        _ => 100.0 * gray_nits / output.peak_nits(),
    };
    let grey = grey_limits(grey_lut);
    let grey0 = grey_lut.clamp(grey.0, grey.1) as f32;

    let mut notes = Vec::new();
    if let Some(w) = axis.worst().filter(|w| w.duv > VISIBLE_DUV) {
        let at = format!("{:+} stops", w.stops);
        notes.push(if tint_on {
            format!(
                "the LUT's gray axis is tinted (largest Δu′v′ {:.4}, {}, at {at}); carried by the preset's Tone Tint, \
                 with creative white D65",
                w.duv,
                w.cast()
            )
        } else {
            format!(
                "the LUT's gray axis is not neutral (largest cast Δu′v′ {:.4}, {}, at {at}); without Tone Tint OpenDRT's \
                 gray can only take a creative white, so the fit trades other colours to get closer",
                w.duv,
                w.cast()
            )
        });
    }

    let prob = Problem::new(samples, output, scorer);
    let mut reused: Vec<String> = Vec::new();
    let fold_grid_pts = fold_scan_grid(&ring_space, &output);

    // 1. Preset search.
    let whites = if tint_on { vec![2] } else { settings.creative_whites.clone() };
    let plain_key = prob.key("look values").of(&(input, &whites, settings.starts, tint_on, grey0)).numbers(grays.iter().flat_map(|(s, x)| [*s, x.x, x.y, x.z]));
    let (starts, _) = remember(plain_key.clone().of(&"starts"), || {
        let mut grid = Vec::new();
        for look in 0..LOOK_PRESET_LABELS.len() {
            for tone in 0..TONESCALE_PRESET_LABELS.len() {
                for &cwp in &whites {
                    grid.push((look, tone, cwp));
                }
            }
        }
        let scored = parallel_map(&grid, |&(l, t, c)| prob.weighted(&tinted(preset_config(&base, l, t, c, grey0))));
        let mut ranked: Vec<(f64, PresetId)> = scored.into_iter().zip(grid).collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut starts: Vec<(f64, PresetId)> = Vec::new();
        for c in &ranked {
            if !starts.iter().any(|s| s.1 .0 == c.1 .0 && s.1 .1 == c.1 .1) {
                starts.push(*c);
            }
            if starts.len() == settings.starts.max(1) {
                break;
            }
        }
        starts
    });

    // The tonescale first, from the grays alone (D70); then the look on top. Not
    // for a LUT that is a stock preset, or with the tonescale frozen.
    let stock_like = starts.first().is_some_and(|s| s.0 < STOCK_LIKE);
    let first: Option<First> = (!stock_like && !settings.freeze.iter().any(|f| f.starts_with("tn") || f == "grey"))
        .then(|| tone_first::fit(&base, &own_tone.quarters(7.0), (grey0 as f64, grey), &output, &scorer));
    // Every look starts from the same place, and is held lightly to it (D71).
    let home: Option<Config> = first.as_ref().map(|f| {
        let mut c = preset_config(&base, 0, 0, starts[0].1 .2, f.cfg.grey_nits);
        c.look = average_look(&c.look);
        ToneParams::from_look(&f.cfg.look).apply_to(&mut c.look);
        c
    });
    // Smoothing holds the look tighter: Light three times, Strong seven.
    let firm = 1.0 + 20.0 * settings.regularization.max(0.0);
    let hold = |c: &Config, r: &mut Vec<f64>| {
        let (Some(f), Some(h)) = (&first, &home) else { return };
        tone_first::hold(c, f, grey, r);
        let w = LOOK_HOLD * firm;
        let (a, b) = (c.look.to_array(), h.look.to_array());
        for (i, p) in LookParams::info().iter().enumerate().filter(|(_, p)| p.kind == Kind::Float && !p.name.starts_with("tn_")) {
            r.push(w * ((a[i] - b[i]) / (p.max - p.min)) as f64);
        }
        if let Some(hs) = &c.hue_shape {
            r.extend(hs.to_vec().iter().zip(HueShape::bounds()).map(|(v, (lo, hi))| w * (v / (hi - lo)) as f64));
        }
    };
    // Where the refinement starts: there, or from the closest presets.
    let plain_starts: Vec<Config> = match &home {
        Some(h) => vec![*h],
        None => starts.iter().map(|&(_, (l, t, c))| neutral_modules(preset_config(&base, l, t, c, grey0))).collect(),
    };
    let plain_fit = |freeze: &[String]| -> Config {
        let vars = Vars::new(freeze, grey);
        let mut best: Option<(f64, Config)> = None;
        for &cfg0 in &plain_starts {
            let mut cfg0 = cfg0;
            if home.is_some() {
                // Frozen values are the closest stock preset's.
                let (l, t, c) = starts[0].1;
                let stock = preset_config(&base, l, t, c, grey0).look;
                for p in LookParams::info().iter().filter(|p| !p.name.starts_with("cwp") && freeze.iter().any(|f| p.name.starts_with(f.as_str()))) {
                    cfg0.look.set(p.name, stock.get(p.name).unwrap_or(0.0));
                }
            }
            let u0 = vars.to_unit(&cfg0);
            let sqrt_w: Vec<f64> = prob.samples.iter().map(|s| s.weight.sqrt()).collect();
            let reg = settings.regularization;
            let resid = |u: &[f64]| -> Vec<f64> {
                let c = tinted(vars.apply(&cfg0, u));
                let mut r: Vec<f64> = prob.errors(&c).iter().zip(&sqrt_w).map(|(e, w)| e * w).collect();
                hold(&c, &mut r);
                if reg > 0.0 {
                    r.extend(u.iter().zip(&u0).map(|(a, b)| reg * (a - b)));
                }
                r
            };
            let u = bounded_lm(u0.clone(), &resid, settings.max_iterations);
            let cfg = tinted(vars.apply(&cfg0, &u));
            let s = prob.weighted(&cfg);
            if best.as_ref().is_none_or(|b| s < b.0) {
                best = Some((s, cfg));
            }
        }
        best.expect("at least one start").1
    };
    let solver = (settings.regularization, settings.max_iterations);
    let fit = |freeze: &[String], reused: &mut Vec<String>| {
        let (r, again) = remember(plain_key.clone().of(&(freeze, solver, &first)), || plain_fit(freeze));
        if again {
            reused.push("look values".into());
        }
        r
    };

    // Noise (D53): the LUT's response to camera noise on low-chroma colours (where Hue
    // Shaping's fade towards neutral can turn hue and chroma jitter into brightness and
    // colour noise), and the same for a candidate.
    let cam_to_xyz = input.rgb_to_xyz_d65();
    let lab = |xyz: &Vec3| crate::difference::xyz_to_lab(xyz, &scorer.lab_white);
    let lut_lab = |c: &Vec3| lab(&target(&input.encode(c)));
    let code_lab = |o: &[f32; 3]| lab(&(disp * output.decode(&Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64))));
    // OpenDRT's input for the camera noise around each colour, six points apiece; the LUT's
    // noise there; and a candidate's.
    let six_di = |pts: &[Vec3]| -> Vec<[f32; 3]> { pts.iter().flat_map(noise_six).map(|c| to_di(&(cam_to_xyz * c))).collect() };
    let lut_noise = |pts: &[Vec3]| -> Vec<(f64, f64)> { parallel_map(pts, |c| noise_of(&noise_six(c).map(|p| lut_lab(&p)))) };
    let drt_noise = |d: &OpenDrt, six: &[[f32; 3]]| -> Vec<(f64, f64)> {
        let blocks: Vec<&[[f32; 3]]> = six.chunks(6 * 64).collect();
        parallel_map(&blocks, |b| {
            let v: Vec<Vec3> = d.apply_all(b).iter().map(code_lab).collect();
            v.chunks(6).map(noise_of).collect::<Vec<_>>()
        })
        .concat()
    };
    let in_lut = |c: &Vec3| lut.in_domain_rgb(&input.encode(c));
    let noise_on = settings.hue_shape && settings.hue_shape_noise > 0.0;
    let (noise_pts, noise_ref): (Vec<Vec3>, Vec<(f64, f64)>) = if noise_on {
        let pts: Vec<Vec3> = noise_points(&ring_space, &output, &to_cam, 18, &[0.05, 0.1, 0.2, 0.35], &(-6..=3).collect::<Vec<_>>())
            .into_iter()
            .filter(|c| in_lut(c))
            .collect();
        let refs = lut_noise(&pts);
        (pts, refs)
    } else {
        (Vec::new(), Vec::new())
    };
    let noise_w = NOISE_WEIGHT * settings.hue_shape_noise;
    let noise_di = six_di(&noise_pts);
    // Residuals: brightness noise above the margin, and colour noise at half weight.
    let noise_resid = |c: &Config, r: &mut Vec<f64>| {
        if c.hue_shape.is_none() || noise_pts.is_empty() {
            return;
        }
        let d = OpenDrt::new(c);
        for ((l, ch), (rl, rc)) in drt_noise(&d, &noise_di).into_iter().zip(&noise_ref) {
            r.push(noise_w * (l / rl.max(1e-9) - NOISE_MARGIN).max(0.0));
            r.push(0.5 * noise_w * (ch / rc.max(1e-9) - NOISE_MARGIN).max(0.0));
        }
    };

    // Hue Shaping (D52): from the plain fit, every look value and the shaping together, on
    // the denser set. Starts at no shaping, so it can only improve on the plain fit there.
    let dense = settings
        .hue_shape
        .then(|| Problem::new(make_samples(dense_colours(&ring_space, &output)), output, scorer));
    let fit_shape = |cfg0: Config, freeze: &[String], dp: &Problem| -> Config {
        let mut c0 = cfg0;
        c0.hue_shape = Some(HueShape::default());
        let vars = Vars::new(freeze, grey).with_hue_shape();
        let u0 = vars.to_unit(&c0);
        let sqrt_w: Vec<f64> = dp.samples.iter().map(|s| s.weight.sqrt()).collect();
        let reg = settings.regularization;
        let resid = |u: &[f64]| -> Vec<f64> {
            let c = tinted(vars.apply(&c0, u));
            let mut r: Vec<f64> = dp.errors(&c).iter().zip(&sqrt_w).map(|(e, w)| e * w).collect();
            hold(&c, &mut r);
            if reg > 0.0 {
                r.extend(u.iter().zip(&u0).map(|(a, b)| reg * (a - b)));
            }
            noise_resid(&c, &mut r);
            r
        };
        let u = bounded_lm(u0.clone(), &resid, settings.max_iterations);
        tinted(vars.apply(&c0, &u))
    };
    // The samples, grays and noise limit of the stages from here on.
    let shape_key = dense.as_ref().map(|d| {
        d.key("Hue Shaping")
            .of(&(input, solver, tint_on, noise_w))
            .numbers(grays.iter().flat_map(|(s, x)| [*s, x.x, x.y, x.z]))
            .numbers(noise_pts.iter().zip(&noise_ref).flat_map(|(p, r)| [p.x, p.y, p.z, r.0, r.1]))
    });
    let shape_fit = |cfg0: Config, freeze: &[String], reused: &mut Vec<String>| -> Config {
        let (Some(dp), Some(key)) = (&dense, &shape_key) else { return cfg0 };
        let (c, again) = remember(key.clone().of(&(cfg0, freeze, &first)), || fit_shape(cfg0, freeze, dp));
        if again {
            reused.push("Hue Shaping".into());
        }
        c
    };

    // Noise cap (D55): the noise report's grid, the LUT's response on it, and the scan for
    // colours whose brightness noise is above the cap.
    let cap = settings.noise_cap.filter(|c| c.is_finite() && *c > 0.0);
    let grid_pts: Vec<Vec3> = noise_points(&ring_space, &output, &to_cam, NOISE_GRID_HUES, &NOISE_GRID_SATS, &(-6..=2).collect::<Vec<_>>())
        .into_iter()
        .filter(|c| in_lut(c))
        .collect();
    let grid_ref = lut_noise(&grid_pts);
    let grid_di = six_di(&grid_pts);
    // (brightness, colour) ratio of the fit's noise to the LUT's at the grid points `at` (NaN
    // where the LUT's is ~0).
    let ratio = |(l, ch): (f64, f64), (rl, rc): (f64, f64)| -> (f64, f64) {
        (if rl > 1e-6 { l / rl } else { f64::NAN }, if rc > 1e-6 { ch / rc } else { f64::NAN })
    };
    let grid_ratios = |d: &OpenDrt| -> Vec<(f64, f64)> { drt_noise(d, &grid_di).into_iter().zip(&grid_ref).map(|(n, r)| ratio(n, *r)).collect() };
    // Grid points with brightness ratio above `limit`, and the largest ratio.
    let cap_scan = |c: &Config, limit: f64| -> (Vec<usize>, f64) {
        let r = grid_ratios(&OpenDrt::new(c));
        let over = (0..r.len()).filter(|&i| r[i].0 > limit).collect();
        (over, r.iter().map(|r| r.0).filter(|v| v.is_finite()).fold(0.0, f64::max))
    };

    // Fold guard (D51): when the fold scan finds a fold, every point below the margin,
    // with its hue and chroma neighbours, joins a penalty set and everything is refitted
    // with the penalty; repeat until the scan is clean.
    // With a noise cap (D55) the same loop holds brightness noise under the cap: grid points
    // above it (less a margin) join a second penalty set.
    let guard = |cfg0: Config, freeze: &[String]| -> Config {
        let (p, vars) = match (&dense, cfg0.hue_shape) {
            (Some(dp), Some(_)) => (dp, Vars::new(freeze, grey).with_hue_shape()),
            _ => (&prob, Vars::new(freeze, grey)),
        };
        let sqrt_w: Vec<f64> = p.samples.iter().map(|s| s.weight.sqrt()).collect();
        // By display (0: the LUT's own), then point.
        let mut set: std::collections::BTreeSet<(usize, usize)> = std::collections::BTreeSet::new();
        let mut nset: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
        let mut cfg = cfg0;
        let per_exposure = FOLD_HUES * FOLD_SATS;
        // Folds counted only with the fold guard on; noise excess only with a cap.
        let count_folds = |c: &Config| if settings.fold_guard { required_folds(c, &fold_grid_pts) } else { 0 };
        let excess = |c: &Config| cap.map_or(0.0, |t| (cap_scan(c, t).1 - t).max(0.0));
        // One refit from `c0` with penalties at the fold points `set` and noise points `nset`.
        type Points = std::collections::BTreeSet<usize>;
        let refit = |c0: Config, set: &std::collections::BTreeSet<(usize, usize)>, nset: &Points, weight: f64, nweight: f64, step: f64| -> Config {
            let pts: Vec<(usize, Vec<[f32; 3]>)> = (0..required_displays(&c0).len())
                .map(|k| (k, set.iter().filter(|p| p.0 == k).map(|p| fold_grid_pts[p.1]).collect::<Vec<_>>()))
                .filter(|p| !p.1.is_empty())
                .collect();
            let nref: Vec<(f64, f64)> = nset.iter().map(|&i| grid_ref[i]).collect();
            let ndi: Vec<[f32; 3]> = nset.iter().flat_map(|&i| grid_di[6 * i..6 * i + 6].iter().copied()).collect();
            let resid = |u: &[f64]| -> Vec<f64> {
                let c = tinted(vars.apply(&c0, u));
                let mut r: Vec<f64> = p.errors(&c).iter().zip(&sqrt_w).map(|(e, w)| e * w).collect();
                hold(&c, &mut r);
                noise_resid(&c, &mut r);
                let d = OpenDrt::new(&c);
                let on = required_displays(&c);
                for (k, pts) in &pts {
                    let d = OpenDrt::new(&on[*k]);
                    let blocks: Vec<&[[f32; 3]]> = pts.chunks(256).collect();
                    let folds = parallel_map(&blocks, |b| fold_measures(&d, b)).concat();
                    r.extend(folds.iter().map(|v| v.map_or(0.0, |v| weight * (FOLD_MARGIN - v).max(0.0))));
                }
                if let Some(t) = cap {
                    r.extend(drt_noise(&d, &ndi).into_iter().zip(&nref).map(|(n, rf)| {
                        let b = ratio(n, *rf).0;
                        if b.is_finite() { nweight * (b - (t - NOISE_CAP_MARGIN)).max(0.0) } else { 0.0 }
                    }));
                }
                r
            };
            let u = bounded_lm_h(vars.to_unit(&c0), &resid, settings.max_iterations.min(60), step);
            tinted(vars.apply(&c0, &u))
        };
        // The result with the fewest folds (then the least noise above the cap, then the
        // lowest error) so far.
        let mut best: Option<(usize, f64, f64, Config)> = None;
        let rounds = if cap.is_some() { NOISE_CAP_ROUNDS } else { FOLD_ROUNDS };
        for round in 0..rounds {
            // Only a real fold (or noise above the cap) starts or continues the guard; the
            // margins then keep the refit from stopping right at the edge.
            let folds = count_folds(&cfg);
            let ex = excess(&cfg);
            let err = p.weighted(&cfg);
            if best.as_ref().is_none_or(|b| (folds, ex, err) < (b.0, b.1, b.2)) {
                best = Some((folds, ex, err, cfg));
            }
            if folds == 0 && ex == 0.0 {
                break;
            }

            if let Some(t) = cap {
                nset.extend(cap_scan(&cfg, t - NOISE_CAP_MARGIN).0);
            }
            let weight = FOLD_WEIGHT * 2f64.powi(round.saturating_sub(3) as i32);
            let nweight = NOISE_CAP_WEIGHT * 2f64.powi(round.saturating_sub(3) as i32);
            let bad: Vec<(usize, usize)> = if folds > 0 {
                let on = required_displays(&cfg);
                let near = on.iter().enumerate().filter(|(_, c)| !fold_scan(c, &fold_grid_pts, 0.0).is_empty());
                near.flat_map(|(k, c)| fold_scan(c, &fold_grid_pts, FOLD_MARGIN).into_iter().map(move |i| (k, i))).collect()
            } else {
                Vec::new()
            };
            for (k, i) in bad {
                let (e, rest) = (i / per_exposure, i % per_exposure);
                let (h, s) = ((rest / FOLD_SATS) as i64, (rest % FOLD_SATS) as i64);
                for dh in -2..=2i64 {
                    for ds in -2..=2i64 {
                        let (h2, s2) = ((h + dh).rem_euclid(FOLD_HUES as i64), s + ds);
                        if (0..FOLD_SATS as i64).contains(&s2) {
                            set.insert((k, e * per_exposure + h2 as usize * FOLD_SATS + s2 as usize));
                        }
                    }
                }
            }
            cfg = refit(cfg, &set, &nset, weight, nweight, 1e-2);
        }
        let (folds, ex, err) = (count_folds(&cfg), excess(&cfg), p.weighted(&cfg));
        match best {
            Some(b) if (b.0, b.1, b.2) < (folds, ex, err) => b.3,
            _ if set.is_empty() => cfg,
            _ => {
                // The refit's path depends on rounding, and about one in twenty stops well
                // short of the closest clean fit (D60). Two more routes with the same
                // points: a finer step from here, and once more from the start.
                let mut best = (folds, ex, err, cfg);
                for (from, step) in [(cfg, 3e-3), (cfg0, 5e-3)] {
                    let c = refit(from, &set, &nset, FOLD_WEIGHT, NOISE_CAP_WEIGHT, step);
                    let k = (count_folds(&c), excess(&c), p.weighted(&c));
                    if k < (best.0, best.1, best.2) {
                        best = (k.0, k.1, k.2, c);
                    }
                }
                best.3
            }
        }
    };

    let fold_fix = |cfg0: Config, freeze: &[String], reused: &mut Vec<String>| -> Config {
        if !settings.fold_guard && cap.is_none() {
            return cfg0;
        }
        let k = match (&shape_key, cfg0.hue_shape) {
            (Some(k), Some(_)) => k.clone().of(&"guard"),
            _ => plain_key.clone().of(&("guard", solver)),
        };
        let key = k
            .of(&(cfg0, freeze, &first, settings.fold_guard, cap, ring_space))
            .numbers(grid_ref.iter().filter(|_| cap.is_some()).flat_map(|r| [r.0, r.1]));
        let (c, again) = remember(key, || guard(cfg0, freeze));
        if again {
            reused.push("fold guard".into());
        }
        c
    };

    // Shaping and fold guard after the plain fit. Should the shaped fit keep a fold the guard
    // couldn't remove, the guarded plain fit is used when it has fewer.
    let finish = |plain: Config, freeze: &[String], notes: &mut Vec<String>, reused: &mut Vec<String>| -> Config {
        let cfg = shape_fit(plain, freeze, reused);
        let cfg = fold_fix(cfg, freeze, reused);
        if cfg.hue_shape.is_none() || !settings.fold_guard {
            return cfg;
        }
        let n = required_folds(&cfg, &fold_grid_pts);
        if n == 0 {
            return cfg;
        }
        let alt = fold_fix(plain, freeze, reused);
        if required_folds(&alt, &fold_grid_pts) < n {
            notes.push(format!("Hue Shaping left {n} fold(s) the fold guard couldn't remove; fitted without it"));
            alt
        } else {
            cfg
        }
    };

    let mut frozen = settings.freeze.clone();
    // Off for this display (see `preset_config`), and fitting it would switch it back on.
    if dgamut == DrtGamut::P3D60 {
        frozen.push("cwp_lm".into());
    }
    let mut cfg = fit(&frozen, &mut reused);
    cfg = finish(cfg, &frozen, &mut notes, &mut reused);
    let mut safety = safety_checks(&cfg, &ring_space, &output);
    if !safety.reversals.is_empty() && settings.auto_freeze_brilliance && !frozen.iter().any(|f| f == "brl") {
        notes.push(format!(
            "luminance fell with rising exposure for {} colour(s); refitted with brilliance frozen",
            safety.reversals.len()
        ));
        frozen.push("brl".into());
        cfg = fit(&frozen, &mut reused);
        cfg = finish(cfg, &frozen, &mut notes, &mut reused);
        safety = safety_checks(&cfg, &ring_space, &output);
    }
    let xyzs = |v: &[Vec3]| v.iter().flat_map(|x| [x.x, x.y, x.z]).collect::<Vec<_>>().into_iter();
    let layer_key = |step: &str| {
        Key::new(step)
            .of(&(input, ring_space, output, scorer))
            .numbers(noise_ref.iter().chain(&grid_ref).flat_map(|r| [r.0, r.1]))
            .numbers(xyzs(&noise_pts))
            .numbers(xyzs(&grid_pts))
    };
    // Hue Shaping's film layers and polynomials (D57), refitting the look values with them.
    if settings.hue_layers && cfg.hue_shape.is_some() {
        let cams: Vec<Vec3> = hue_layers::training(&input, &ring_space, &output).into_iter().filter(|c| in_lut(c)).collect();
        let targets: Vec<Vec3> = cams.iter().map(|c| target(&input.encode(c))).collect();
        let layers = |tones| LayerFit {
            tones,
            firm,
            cfg,
            frozen: &frozen,
            input,
            ring_space,
            output,
            scorer,
            cams: &cams,
            targets: &targets,
            noise_pts: &noise_pts,
            noise_ref: &noise_ref,
            cap_pts: &grid_pts,
            cap_ref: &grid_ref,
            noise_limit: settings.hue_shape_noise,
            noise_cap: cap,
            fold_grid: &fold_grid_pts,
            stock_roughness: safety.stock_roughness,
        };
        let key = layer_key("film layers").of(&(cfg, &frozen, settings.hue_shape_noise, cap, firm)).numbers(xyzs(&cams)).numbers(xyzs(&targets));
        // A look that folds under other tonescales is fitted again, against that; if that fails as
        // well, its own match counts, and the report says so.
        let ((r, held), again) = remember(key, || {
            let first = layers(Tones::Checked).fit();
            if !first.as_ref().is_err_and(|e| e.contains("tonescale preset")) {
                return (first, true);
            }
            let second = layers(Tones::Steered).fit();
            if second.is_ok() { (second, true) } else { (layers(Tones::Ignored).fit(), false) }
        });
        if again {
            reused.push("Film Layers".into());
        }
        match r {
            Ok(c) => {
                cfg = c;
                safety = safety_checks(&cfg, &ring_space, &output);
                let folded: Vec<&str> = (1..TONESCALE_PRESET_LABELS.len())
                    .filter(|t| !held && fold_scan(&with_tone(&cfg, *t), &fold_grid_pts, 0.0).len() > safety.stock_folds)
                    .map(|t| TONESCALE_PRESET_LABELS[t])
                    .collect();
                if !folded.is_empty() {
                    notes.push(format!("with these tonescales the look folds some colours; keep its own: {}", folded.join(", ")));
                }
            }
            Err(e) => notes.push(format!("Hue Shaping without film layers and polynomials: {e}")),
        }
    }
    // Hue Shaping's TPS3D part (D56), with everything else fixed.
    if settings.tps3d && cfg.hue_shape.is_some() {
        let cams: Vec<Vec3> = hue_spline::training(&input, &ring_space, &output).into_iter().filter(|c| in_lut(c)).collect();
        let targets: Vec<Vec3> = cams.iter().map(|c| target(&input.encode(c))).collect();
        let spline = SplineFit {
            cfg,
            input,
            ring_space,
            output,
            scorer,
            cams: &cams,
            targets: &targets,
            noise_pts: &grid_pts,
            noise_ref: &grid_ref,
            noise_limit: settings.hue_shape_noise,
            noise_cap: cap,
            fold_grid: &fold_grid_pts,
            stock_roughness: safety.stock_roughness,
        };
        let key = layer_key("TPS3D").of(&(cfg, settings.hue_shape_noise, cap)).numbers(xyzs(&cams)).numbers(xyzs(&targets));
        let (r, again) = remember(key, || spline.fit());
        if again {
            reused.push("TPS3D".into());
        }
        match r {
            Ok(s) => {
                if let Some(hs) = cfg.hue_shape.as_mut() {
                    hs.spline = Some(s);
                }
                safety = safety_checks(&cfg, &ring_space, &output);
            }
            Err(e) => notes.push(format!("Hue Shaping without TPS3D: {e}")),
        }
    }
    if !safety.reversals.is_empty() {
        notes.push(format!("luminance still falls with exposure for {} colour(s)", safety.reversals.len()));
    }
    if !safety.finite_in_range {
        notes.push("non-finite or out-of-range output found".into());
    }
    if safety.roughness > 1.5 * safety.stock_roughness {
        notes.push(format!(
            "sharper transitions than the stock looks (max second difference {:.3} vs {:.3}); \
             usually bright saturated colours beyond the LUT's data. Check in Resolve, or refit \
             with regularisation / frozen modules",
            safety.roughness, safety.stock_roughness
        ));
    }
    if safety.folds > safety.stock_folds {
        notes.push(format!(
            "{} fold(s): places where neighbouring colours swap order (a visible edge in \
             gradients), against {} for the stock looks",
            safety.folds, safety.stock_folds
        ));
    }
    for (name, n) in safety.other_displays.iter().filter(|d| d.1 > 0) {
        notes.push(format!("{n} fold(s) when shown on another display: {name}"));
    }

    let (score, (l, t, c)) = starts[0];
    let stock_cfg = preset_config(&base, 0, 11, 2, 10.0);
    let stock = prob.score(&stock_cfg);
    let best_preset = prob.score(&tinted(preset_config(&base, l, t, c, grey0)));
    let fitted = prob.score(&cfg);
    // Every training colour under every stock tonescale.
    let colours: Vec<Vec3> = training_colours(&ring_space, &output).into_iter().filter(|c| !c.2 && (to_cam * c.0).min() >= -1e-9).map(|c| c.0).collect();
    let tonescales = parallel_map(&(1..=tones.len()).collect::<Vec<_>>(), |&t| {
        let (di, want): (Vec<_>, Vec<_>) = colours.iter().filter_map(|x| Some((to_di(x), shown_under(t, x)?))).unzip();
        let e = OpenDrt::new(&with_tone(&cfg, t)).apply_all(&di).into_iter().zip(&want).map(|(o, w)| scorer.delta(&prob.display_xyz(o), w)).sum::<f64>();
        (TONESCALE_PRESET_LABELS[t].to_string(), e / di.len().max(1) as f64)
    });
    let drt = OpenDrt::new(&cfg);
    let white = axis.white().map(|(stops, xyz)| {
        let o = drt.apply(to_di(&(whites::D65.to_xyz() * (0.18 * 2f64.powf(stops)))));
        (WhiteReading::new(&xyz), WhiteReading::new(&prob.display_xyz(o)))
    });
    let gray_axis_fitted = axis
        .whole_stops()
        .iter()
        .map(|p| {
            let gray = whites::D65.to_xyz() * (0.18 * 2f64.powf(p.stops));
            let o = drt.apply(to_di(&gray));
            GrayPoint::new(p.stops, &prob.display_xyz(o), &prob.output)
        })
        .collect();
    // Noise report: every fit, on the cap's grid (finer than the limit's).
    let noise = {
        let (d, st) = (OpenDrt::new(&cfg), OpenDrt::new(&stock_cfg));
        let (ours, stock) = (grid_ratios(&d), grid_ratios(&st));
        let pts: Vec<(f64, Vec3, (f64, f64), f64)> = grid_pts
            .iter()
            .enumerate()
            .map(|(i, c)| {
                // Whole stops by construction: the grid's colours sit at 0.18·2ˢ luminance.
                let stops = ((cam_to_xyz * *c).y / 0.18).log2().round() + 0.0;
                (stops, lut_lab(c), ours[i], stock[i].0)
            })
            .collect();
        noise_report(&pts)
    };
    if let (Some(t), Some(n)) = (cap, &noise) {
        if n.brightness_max > t * 1.01 {
            notes.push(format!(
                "brightness noise could not be held under {t:.2}× the LUT's everywhere: worst {:.2}× (95th percentile {:.2}×)",
                n.brightness_max, n.brightness_p95
            ));
        }
    }
    if let Some(n) = noise.as_ref().filter(|n| n.brightness_p95 > 1.3) {
        notes.push(format!(
            "brightness noise up to {:.2}× the LUT's on low-chroma colours (95th percentile){}",
            n.brightness_p95,
            if cfg.hue_shape.is_some() { "; a higher Hue Shaping noise limit, or Hue Shaping off, lowers it" } else { "" }
        ));
    }
    Ok(OpenDrtMatch {
        lut_name,
        input,
        output,
        metric,
        config: cfg,
        start: Start { look: l, tonescale: t, creative_white: c, description: describe(l, t, c), score },
        stock,
        best_preset,
        fitted,
        tonescales,
        samples_used,
        samples_total,
        // Not the one the display decides.
        frozen: frozen.into_iter().filter(|f| f != "cwp_lm" || settings.freeze.contains(f)).collect(),
        gray_axis: axis.whole_stops(),
        gray_axis_fitted,
        white,
        safety,
        noise,
        notes,
        seconds: t0.elapsed().as_secs_f64(),
        reused: {
            let mut seen = std::collections::HashSet::new();
            reused.retain(|r| seen.insert(r.clone()));
            reused
        },
    })
}

/// Output luminance (cd/m²) of a display code.
pub(crate) fn code_nits(output: &OutputSpace, o: [f32; 3]) -> f64 {
    let c = Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64);
    (output.rgb_to_xyz() * output.decode(&c)).y
}

/// Luminance reversals over an exposure sweep (−8…+8 stops in ⅛ stops) of gray and of
/// 36 hues (0.5 and 0.95 of the camera ∩ display chroma limit; 0.8, 0.95 and 1 of the
/// camera limit) taken at 18% gray and scaled with exposure.
pub fn exposure_reversals(cfg: &Config, ring_space: &InputSpace, output: &OutputSpace) -> Vec<Reversal> {
    let drt = OpenDrt::new(cfg);
    let mut out = Vec::new();
    let sweeps = exposure_sweeps(ring_space, output);
    let codes = parallel_map(&sweeps, |(_, s)| drt.apply_all(s));
    for ((name, _), codes) in sweeps.into_iter().zip(codes) {
        let mut prev: Option<f64> = None;
        let mut worst: Option<(f64, f64)> = None;
        for (k, o) in codes.into_iter().enumerate() {
            let y = code_nits(output, o);
            if let Some(py) = prev {
                // Allow float noise and the flat top of a clipped output.
                if y < py * (1.0 - 2e-3) - 1e-4 {
                    let drop = 100.0 * (py - y) / py;
                    if worst.is_none_or(|w| drop > w.1) {
                        worst = Some((-8.0 + (k - 1) as f64 / 8.0, drop));
                    }
                }
            }
            prev = Some(y);
        }
        if let Some((at, drop)) = worst {
            out.push(Reversal { colour: name, at_stops: at, drop_percent: drop });
        }
    }
    out
}

/// The sweeps [`exposure_reversals`] looks at: a name, and the input (DI) at each ⅛ stop.
pub(crate) fn exposure_sweeps(ring_space: &InputSpace, output: &OutputSpace) -> Vec<(String, Vec<[f32; 3]>)> {
    remember(Key::new("sweeps").of(&(ring_space, output)), || make_sweeps(ring_space, output)).0
}

fn make_sweeps(ring_space: &InputSpace, output: &OutputSpace) -> Vec<(String, Vec<[f32; 3]>)> {
    let mut colours = vec![("gray".to_string(), whites::D65.to_xyz() * 0.18)];
    for (limit, sats, what) in [
        (RingLimit::CameraAndDisplay, vec![0.5, 0.95], "display"),
        (RingLimit::Camera, vec![0.8, 0.95, 1.0], "camera"),
    ] {
        let st = Settings { hues: 36, saturations: sats, ring_limit: limit, ..Settings::default() };
        for (k, x) in hue_ring(&st, ring_space, output, 0.18) {
            if let crate::sample::SampleKind::Hue { hue_deg, saturation } = k {
                colours.push((format!("hue {hue_deg:.0}°, {saturation} of {what} gamut limit"), x));
            }
        }
    }
    colours.into_iter().map(|(name, x)| (name, (0..=128).map(|k| to_di(&(x * 2f64.powf(-8.0 + k as f64 / 8.0)))).collect())).collect()
}

/// Largest second difference of output code along the lines of an n³ input cube (DaVinci
/// Intermediate), over inputs inside `ring_space`'s gamut and at most 6 stops over 18%
/// gray (the training range), ignoring channels that clip.
pub(crate) fn roughness(cfg: &Config, ring_space: &InputSpace, n: usize) -> f64 {
    remember(Key::new("roughness").of(&(cfg, ring_space, n)), || {
        let drt = OpenDrt::new(cfg);
        let lines = roughness_lines(ring_space, n);
        let blocks: Vec<&[[[f32; 3]; 3]]> = lines.chunks(256).collect();
        let worst = parallel_map(&blocks, |b| {
            let mut worst = 0f64;
            for o in drt.apply_all(b.as_flattened()).chunks(3) {
                for c in 0..3 {
                    // A channel clipping at 0 or 1 is a kink in every look; skip it.
                    if o.iter().any(|x| x[c] <= 1e-6 || x[c] >= 1.0 - 1e-6) {
                        continue;
                    }
                    worst = worst.max((o[0][c] - 2.0 * o[1][c] + o[2][c]).abs() as f64);
                }
            }
            worst
        });
        worst.into_iter().fold(0.0, f64::max)
    })
    .0
}

/// Every three neighbours along a line of the cube [`roughness`] looks at.
pub(crate) fn roughness_lines(ring_space: &InputSpace, n: usize) -> Vec<[[f32; 3]; 3]> {
    remember(Key::new("lines").of(&(ring_space, n)), || make_lines(ring_space, n)).0
}

fn make_lines(ring_space: &InputSpace, n: usize) -> Vec<[[f32; 3]; 3]> {
    let to_cam = ring_space.xyz_d65_to_rgb() * davinci::dwg_to_xyz();
    let v = |i: usize| i as f64 / (n - 1) as f64;
    let real: Vec<bool> = (0..n * n * n)
        .map(|i| {
            let lin = Vec3::new(v(i / n / n), v(i / n % n), v(i % n)).map(di_decode);
            (to_cam * lin).min() >= 0.0 && lin.max() <= 0.18 * 64.0
        })
        .collect();
    let mut out = Vec::new();
    for a in 0..n {
        for b in 0..n {
            for i in 1..n - 1 {
                for axis in 0..3 {
                    let l = [i - 1, i, i + 1].map(|i| match axis {
                        0 => [i, a, b],
                        1 => [a, i, b],
                        _ => [a, b, i],
                    });
                    if l.iter().all(|p| real[(p[0] * n + p[1]) * n + p[2]]) {
                        out.push(l.map(|p| p.map(|i| v(i) as f32)));
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn safety_checks(cfg: &Config, ring_space: &InputSpace, output: &OutputSpace) -> Safety {
    let drt = OpenDrt::new(cfg);
    let n = 17;
    let v = |i: usize| -0.05 + 1.1 * i as f32 / (n - 1) as f32;
    let cube: Vec<[f32; 3]> = (0..n * n * n).map(|i| [v(i / n / n), v(i / n % n), v(i % n)]).collect();
    let finite_in_range = render(&drt, &cube).iter().flatten().all(|x| x.is_finite() && (0.0..=1.0).contains(x));
    let stock_roughness = (0..LOOK_PRESET_LABELS.len())
        .map(|l| {
            let mut c = preset_config(cfg, l, 0, 2, cfg.grey_nits);
            c.hue_shape = None;
            roughness(&c, ring_space, 33)
        })
        .fold(0.0, f64::max);
    let grid = fold_scan_grid(ring_space, output);
    let folds = |c: &Config| fold_scan(c, &grid, 0.0).len();
    let stock_folds = (0..LOOK_PRESET_LABELS.len())
        .map(|l| {
            let mut c = preset_config(cfg, l, 0, 2, cfg.grey_nits);
            c.tone_tint = None;
            c.hue_shape = None;
            folds(&c)
        })
        .min()
        .unwrap_or(0);
    Safety {
        finite_in_range,
        reversals: exposure_reversals(cfg, ring_space, output),
        roughness: roughness(cfg, ring_space, 33),
        stock_roughness,
        folds: folds(cfg),
        stock_folds,
        other_displays: other_displays(cfg).iter().map(|(n, c)| (n.to_string(), folds(c))).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lutmatrix_opendrt::HueSpline;
    use crate::lut::FnTransform;
    use crate::spaces::DisplayTransfer;

    fn rec709() -> OutputSpace {
        OutputSpace::new(DisplayGamut::Rec709, DisplayTransfer::Gamma { gamma: 2.4 })
    }

    /// Stock looks pass the exposure-sweep check (so the check is not too strict).
    #[test]
    fn stock_looks_have_no_reversals() {
        let space = InputSpace::new(CameraSpaceId::ArriLogC3Awg3);
        for (look, name) in LOOK_PRESET_LABELS.iter().enumerate() {
            let cfg = Config::from_presets(&Presets { look, ..Presets::default() }).unwrap();
            let r = exposure_reversals(&cfg, &space, &rec709());
            assert!(r.is_empty(), "{name}: {r:?}");
        }
    }

    /// Day for night: 18% gray far under the slider's 3 nits is followed there (D75), and a
    /// normal LUT keeps the slider's limits.
    #[test]
    fn follows_a_day_for_night_gray() {
        assert_eq!((grey_limits(3.0), grey_limits(30.0)), (GREY, GREY));
        let mut want = Config::from_presets(&Presets { look: 2, tonescale: 1, ..Presets::default() }).unwrap();
        want.grey_nits = 0.25;
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let s = MatchSettings { max_iterations: 40, starts: 1, hue_layers: false, ..MatchSettings::default() };
        let m = match_opendrt(&lut, None, input, rec709(), &s).unwrap();
        assert!(m.fitted.mean < 0.5 && m.config.grey_nits < 0.5, "{:?}, grey {}", m.fitted, m.config.grey_nits);
        assert!(m.safety.ok(), "{:?}", m.safety);
    }

    /// A "LUT" that *is* an OpenDRT preset (Sylvan look, Umbra tonescale, 12 nits grey)
    /// fed DWG/DI: the search must find it and the fit must reproduce it.
    #[test]
    fn recovers_an_opendrt_preset() {
        let mut want = Config::from_presets(&Presets { look: 2, tonescale: 9, ..Presets::default() }).unwrap();
        want.grey_nits = 12.0;
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let s = MatchSettings { max_iterations: 20, starts: 1, hue_layers: false, ..MatchSettings::default() };
        let m = match_opendrt(&lut, None, input, rec709(), &s).unwrap();
        assert_eq!((m.start.look, m.start.tonescale, m.start.creative_white), (2, 9, 2), "{}", m.start.description);
        assert!(m.best_preset.mean < 0.05, "preset itself: {:?}", m.best_preset);
        // Nearly the preset itself: it folds a point or two in HDR at the edge of DaVinci Wide
        // Gamut, which the fit takes away (D73).
        assert!(m.fitted.mean < m.best_preset.mean + 0.05, "{:?}", m.fitted);
        assert!((m.config.grey_nits - 12.0).abs() < 0.05, "grey {}", m.config.grey_nits);
        assert!(m.safety.ok(), "{:?}", m.safety);
        // The same transform renders noise as the "LUT" does.
        let n = m.noise.expect("noise report");
        assert!((0.9..1.1).contains(&n.brightness_p95) && (0.9..1.1).contains(&n.colour_p95), "{n:?}");
        assert_eq!(n.by_stop.iter().map(|s| s.stops).collect::<Vec<_>>(), (-6..=2).map(f64::from).collect::<Vec<_>>());
        assert!(n.stock_brightness.is_some());
    }

    /// The same preset with a display tint that grows with level (a film-print-like
    /// cast): with Tone Tint the search finds the preset again and the grays match; without
    /// it, the fit is far worse.
    #[test]
    fn tone_tint_carries_a_level_dependent_cast() {
        let want = Config::from_presets(&Presets { look: 2, tonescale: 9, ..Presets::default() }).unwrap();
        let drt = OpenDrt::new(&want);
        let out = rec709();
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            let lin = out.decode(&Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)) / out.peak_nits();
            let t = 1.0 + 0.06 * lin.y.sqrt();
            out.encode(&(Vec3::new(lin.x * t, lin.y * 1.01, lin.z / t).map(|v| v.min(1.0)) * out.peak_nits()))
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        // Without the fold guard: it moves a match this close by 0.1 ΔE or so, by rounding, for a
        // point at the edge of DaVinci Wide Gamut in HDR.
        let on = MatchSettings { max_iterations: 20, starts: 1, hue_layers: false, fold_guard: false, ..MatchSettings::default() };
        let m = match_opendrt(&lut, None, input, rec709(), &on).unwrap();
        let off = match_opendrt(&lut, None, input, rec709(), &MatchSettings { tone_tint: false, ..on.clone() }).unwrap();
        assert!(m.config.tone_tint.is_some() && off.config.tone_tint.is_none());
        assert_eq!(m.config.look.cwp, 2.0, "creative white D65 with Tone Tint");
        assert!(m.notes.iter().any(|n| n.contains("Tone Tint")), "{:?}", m.notes);
        assert!(off.notes.iter().any(|n| n.contains("not neutral")), "{:?}", off.notes);
        assert_eq!((m.start.look, m.start.tonescale), (2, 9), "{}", m.start.description);
        assert!(m.fitted.mean < 0.75 * off.fitted.mean, "on {:?} off {:?}", m.fitted, off.fitted);
        assert!(m.fitted.gray_mean < 0.4 * off.fitted.gray_mean, "on {:?} off {:?}", m.fitted, off.fitted);
        // The fitted grays follow the LUT's.
        assert_eq!(m.gray_axis_fitted.len(), m.gray_axis.len());
        for (f, l) in m.gray_axis_fitted.iter().zip(&m.gray_axis) {
            if l.l > 10.0 && l.nits < 90.0 {
                assert!((f.duv - l.duv).abs() < 0.003, "{} stops: {} vs {}", l.stops, f.duv, l.duv);
            }
        }
    }

    /// An OpenDRT preset with a known Tone Tint as the "LUT": the fitted tint reproduces
    /// it (at the points the grays cover), and so does the whole fit.
    #[test]
    fn recovers_a_tone_tint() {
        let mut want = Config::from_presets(&Presets { look: 0, tonescale: 11, ..Presets::default() }).unwrap();
        // Cool shadows, neutral mids, warm highlights.
        want.tone_tint = Some(ToneTint {
            lg: std::array::from_fn(|j| {
                let t = (j as f32 - 6.0) / 3.0;
                [0.05 * t, 0.0, -0.08 * t]
            }),
        });
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let axis = GrayAxis::measure(&lut, &input, &rec709(), Interpolation::Tetrahedral);
        let t = fit_tone_tint(&want, axis.tint_points()).unwrap();
        // The fitted tint keeps gray luminance exactly, so compare the white each point
        // gives (chromaticity), not the gains themselves.
        let m = bradford();
        let d65 = whites::D65.to_xyz();
        let white = |lg: [f32; 3]| {
            let x = m.try_inverse().unwrap() * (m * d65).component_mul(&Vec3::from(lg.map(|v| 2f64.powf(v as f64))));
            (x.x / x.sum(), x.y / x.sum())
        };
        for (j, (got, known)) in t.lg.iter().zip(want.tone_tint.unwrap().lg).enumerate().skip(3) {
            let (a, b) = (white(*got), white(known));
            assert!((a.0 - b.0).hypot(a.1 - b.1) < 0.0015, "point {j}: {a:?} vs {b:?}");
        }
        let s = MatchSettings { max_iterations: 20, starts: 1, hue_layers: false, ..MatchSettings::default() };
        let m = match_opendrt(&lut, None, input, rec709(), &s).unwrap();
        assert!(m.fitted.mean < 0.3 && m.fitted.gray_mean < 0.2, "{:?}", m.fitted);
    }

    /// Fits never take Purity Compress Low below the softest stock value.
    #[test]
    fn fits_keep_purity_compress_low_soft() {
        let base = Config::from_presets(&Presets::default()).unwrap();
        let vars = Vars::new(&[], GREY);
        let cfg = vars.apply(&base, &vec![0.0; vars.to_unit(&base).len()]);
        assert!(cfg.look.ptl_c >= PTL_FLOOR && cfg.look.ptl_m >= PTL_FLOOR && cfg.look.ptl_y >= PTL_FLOOR);
        let stock_min = (0..LOOK_PRESET_LABELS.len())
            .map(|l| {
                let c = preset_config(&base, l, 0, 2, 10.0);
                c.look.ptl_c.min(c.look.ptl_m).min(c.look.ptl_y)
            })
            .fold(f32::MAX, f32::min);
        assert_eq!(stock_min, PTL_FLOOR, "the floor is the softest stock value");
        // Round trip through the unit box.
        let back = vars.apply(&base, &vars.to_unit(&base));
        assert!((back.look.ptl_m - base.look.ptl_m).abs() < 1e-6);
    }

    /// A Standard-look variant with strong, uneven brilliance: folds bright saturated
    /// colours (found in a real fit before the fold guard).
    fn folding_config(display: usize) -> Config {
        let mut c = Config::from_presets(&Presets { display_encoding: display, ..Presets::default() }).unwrap();
        let l = &mut c.look;
        (l.brl, l.brl_r, l.brl_g, l.brl_b) = (-3.15, 0.06, -3.2, 2.0);
        (l.brlp, l.brlp_r, l.brlp_g, l.brlp_b) = (-0.97, -3.0, 0.0, 0.0);
        c
    }

    /// The fold measure: 1 for a uniform scale, positive through the stock look, and it
    /// finds the folds of a folding config.
    #[test]
    fn fold_scan_finds_folds() {
        let space = InputSpace::new(CameraSpaceId::ArriLogC3Awg3);
        let grid = fold_scan_grid(&space, &rec709());
        let stock = Config::from_presets(&Presets::default()).unwrap();
        let mid = fold_measure(&OpenDrt::new(&stock), to_di(&(whites::D65.to_xyz() * 0.18))).unwrap();
        assert!(mid > 0.1 && mid <= 1.0 + 1e-9, "{mid}");
        assert_eq!(fold_scan(&stock, &grid, 0.0).len(), 0);
        assert!(fold_scan(&folding_config(0), &grid, 0.0).len() > 50);
    }

    /// A "LUT" that folds: the fit follows it, and the fold guard refits the folds away.
    #[test]
    fn fold_guard_removes_folds() {
        let drt = OpenDrt::new(&folding_config(0));
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        // Without TPS3D, whose own limits would clear the folds too.
        let on = MatchSettings { max_iterations: 20, starts: 1, auto_freeze_brilliance: false, hue_layers: false, ..MatchSettings::default() };
        let off = match_opendrt(&lut, None, input, rec709(), &MatchSettings { fold_guard: false, ..on.clone() }).unwrap();
        let m = match_opendrt(&lut, None, input, rec709(), &on).unwrap();
        eprintln!("off folds {} mean {:.3}; on folds {} mean {:.3}", off.safety.folds, off.fitted.mean, m.safety.folds, m.fitted.mean);
        assert!(off.safety.folds > m.safety.folds);
        assert!(m.safety.folds <= m.safety.stock_folds, "{:?}", m.safety);
        assert!(m.fitted.mean < off.fitted.mean + 0.5, "the guard costs little: {:?} vs {:?}", m.fitted, off.fitted);
    }

    /// The fixed start is inside every slider's range, with every module on.
    #[test]
    fn average_look_is_a_look() {
        let a = average_look(&LookParams::preset(0).unwrap()).to_array();
        for (p, v) in LookParams::info().iter().zip(a) {
            assert!(v >= p.min && v <= p.max, "{}: {v}", p.name);
            if p.kind == Kind::Toggle && !p.name.starts_with("tn_") {
                assert_eq!(v, 1.0, "{}", p.name);
            }
        }
    }

    /// LUTs that nearly match get settings that nearly match (D70, D71).
    #[test]
    fn near_twins_get_near_settings() {
        let mut want = Config::from_presets(&Presets { look: 5, tonescale: 9, ..Presets::default() }).unwrap();
        want.look.hc_r = 1.6;
        want.look.brl_g = 1.0;
        want.look.tn_con = 1.9;
        let run = |gain: f64| {
            let drt = OpenDrt::new(&want);
            // The twin: a few percent more saturation in the picture going in.
            let lut = FnTransform(move |c: &Vec3| {
                let m = (c.x + c.y + c.z) / 3.0;
                let o = drt.apply([c.x, c.y, c.z].map(|v| (m + gain * (v - m)) as f32));
                Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
            });
            let s = MatchSettings { max_iterations: 30, hue_layers: false, ..MatchSettings::default() };
            match_opendrt(&lut, None, InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg), rec709(), &s).unwrap().config.look.to_array()
        };
        let (a, b) = (run(1.05), run(1.09));
        let d: Vec<(f64, &str)> = LookParams::info()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind == Kind::Float)
            .map(|(i, p)| (((a[i] - b[i]).abs() / (p.max - p.min)) as f64, p.name))
            .collect();
        let mean = d.iter().map(|d| d.0).sum::<f64>() / d.len() as f64;
        eprintln!("mean {mean:.3}, most {:?}", d.iter().max_by(|a, b| a.0.total_cmp(&b.0)));
        assert!(mean < 0.08, "{mean} {d:?}");
    }

    /// Changing a later step's setting reuses the steps before it; asking again reuses all.
    #[test]
    fn matches_reuse_earlier_steps() {
        let drt = OpenDrt::new(&Config::from_presets(&Presets { look: 3, ..Presets::default() }).unwrap());
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, (o[1] * 0.97) as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let quiet = MatchSettings { max_iterations: 8, starts: 1, hue_layers: false, ..MatchSettings::default() };
        let run = |s: &MatchSettings| match_opendrt(&lut, None, input, rec709(), s).unwrap();
        let first = run(&quiet);
        assert!(first.reused.is_empty(), "{:?}", first.reused);
        let louder = run(&MatchSettings { hue_shape_noise: 0.0, ..quiet.clone() });
        assert!(louder.reused.contains(&"look values".to_string()), "{:?}", louder.reused);
        assert!(!louder.reused.contains(&"Hue Shaping".to_string()), "{:?}", louder.reused);
        let again = run(&quiet);
        assert!(again.reused.contains(&"Hue Shaping".to_string()), "{:?}", again.reused);
        assert_eq!(again.config, first.config);
        // Another output is another match.
        let p3 = OutputSpace::new(DisplayGamut::P3D65, rec709().transfer);
        assert!(match_opendrt(&lut, None, input, p3, &quiet).unwrap().reused.is_empty());
    }

    /// A look fitted with its own tonescale keeps its colour under every other (D72).
    #[test]
    fn looks_hold_under_other_tonescales() {
        let mut want = Config::from_presets(&Presets { look: 3, ..Presets::default() }).unwrap();
        // A tonescale far from the stock ones, on a shaped look.
        want.look.tn_con = 1.9;
        want.look.tn_toe = 0.06;
        want.look.tn_hcon_enable = 1.0;
        want.look.tn_hcon = -0.6;
        let mut hs = HueShape::default();
        hs.c[0][1] = [0.12, 0.05, 0.0];
        want.hue_shape = Some(hs);
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let s = MatchSettings { max_iterations: 30, starts: 1, hue_layers: false, ..MatchSettings::default() };
        let m = match_opendrt(&lut, None, input, rec709(), &s).unwrap();
        eprintln!("own {:.2}, others {:?}", m.fitted.mean, m.tonescales);
        assert_eq!(m.tonescales.len(), 13);
        let mean = m.tonescales.iter().map(|t| t.1).sum::<f64>() / 13.0;
        assert!(mean < m.fitted.mean + 0.5 && m.tonescales.iter().all(|t| t.1 < m.fitted.mean + 1.0));
        assert!(m.safety.ok(), "{:?}", m.safety);
    }

    /// A "LUT" that is a preset with a per-hue saturation and hue twist OpenDRT's own
    /// controls can't make: with Hue Shaping the fit follows it far better, without folds.
    #[test]
    fn hue_shaping_follows_a_hue_twist() {
        let mut want = Config::from_presets(&Presets::default()).unwrap();
        let mut hs = HueShape::default();
        for band in &mut hs.c {
            band[1] = [0.15, 0.05, 0.0]; // more chroma in reds, less in cyans; rotation
            band[4] = [0.0, -0.04, 0.03];
        }
        want.hue_shape = Some(hs);
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let on = MatchSettings { max_iterations: 30, starts: 1, hue_layers: false, ..MatchSettings::default() };
        let off = match_opendrt(&lut, None, input, rec709(), &MatchSettings { hue_shape: false, ..on.clone() }).unwrap();
        let m = match_opendrt(&lut, None, input, rec709(), &on).unwrap();
        eprintln!("off {:?}\non {:?}", off.fitted, m.fitted);
        assert!(off.config.hue_shape.is_none());
        let got = m.config.hue_shape.expect("shaped");
        assert!(got.in_bounds());
        assert!(m.fitted.mean < 0.5 * off.fitted.mean, "on {:?} off {:?}", m.fitted, off.fitted);
        assert!(m.safety.ok(), "{:?}", m.safety);
        let n = m.noise.expect("noise report");
        assert!(n.brightness_p95 < 1.3 && n.colour_p95 < 1.3, "{n:?}");
    }

    /// A noise cap lowers the worst colour's brightness noise, and either holds it under the
    /// cap or says it couldn't (folds come first: here, on a LUT OpenDRT can't follow without
    /// Hue Shaping, getting under 1.05× everywhere would fold colours).
    #[test]
    fn noise_cap_holds_the_worst_colour() {
        let mut want = Config::from_presets(&Presets::default()).unwrap();
        let mut hs = HueShape::default();
        for band in &mut hs.c {
            band[1] = [0.2, 0.06, 0.0];
            band[4] = [0.0, -0.05, 0.1];
        }
        want.hue_shape = Some(hs);
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let free = MatchSettings { max_iterations: 20, starts: 1, hue_shape: false, hue_layers: false, ..MatchSettings::default() };
        let capped = MatchSettings { noise_cap: Some(1.05), ..free.clone() };
        let a = match_opendrt(&lut, None, input, rec709(), &free).unwrap();
        let b = match_opendrt(&lut, None, input, rec709(), &capped).unwrap();
        let (na, nb) = (a.noise.unwrap(), b.noise.unwrap());
        eprintln!("free {na:?} {:.3}\ncapped {nb:?} {:.3}", a.fitted.mean, b.fitted.mean);
        assert!(na.brightness_max > 1.05, "the test needs a fit that is noisier somewhere: {na:?}");
        assert!(nb.brightness_max < na.brightness_max - 0.05, "{nb:?}");
        let held = nb.brightness_max <= 1.05 * 1.01;
        assert!(held || b.notes.iter().any(|n| n.contains("could not be held")), "{:?}", b.notes);
        assert!(b.safety.ok(), "{:?}", b.safety);
        // A cap the fit can reach is held.
        let c = match_opendrt(&lut, None, input, rec709(), &MatchSettings { noise_cap: Some(1.25), ..free.clone() }).unwrap();
        let n = c.noise.unwrap();
        assert!(n.brightness_max <= 1.25 * 1.02, "{n:?}");
    }

    /// A "LUT" whose hues turn one way in the shadows and the other in the highlights, by
    /// saturation: TPS3D follows it much better than the curves alone, adds no folds with
    /// any tonescale, and leaves grays alone.
    #[test]
    fn hue_spline_follows_warping_by_level_and_saturation() {
        let mut want = Config::from_presets(&Presets::default()).unwrap();
        let w = std::array::from_fn(|i| {
            let [x, y, s] = lutmatrix_opendrt::spline::HUE_SPLINE_CENTRES[i].map(|v| v as f64);
            [0.012 * (2.0 * s).sin() * y, -0.012 * (2.0 * s).sin() * x, 0.004 * (3.0 * x).sin()]
        });
        want.hue_shape = Some(HueShape { spline: Some(HueSpline::new(1.2, [[0.0; 3]; 2], &w)), ..HueShape::default() });
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let on = MatchSettings { max_iterations: 20, starts: 1, hue_layers: false, tps3d: true, ..MatchSettings::default() };
        let off = match_opendrt(&lut, None, input, rec709(), &MatchSettings { tps3d: false, ..on.clone() }).unwrap();
        let m = match_opendrt(&lut, None, input, rec709(), &on).unwrap();
        eprintln!("curves {:?}\nTPS3D {:?} {:?}", off.fitted, m.fitted, m.notes);
        assert!(off.config.hue_shape.unwrap().spline.is_none());
        let hs = m.config.hue_shape.unwrap();
        assert!(hs.spline.is_some(), "{:?}", m.notes);
        assert!(m.fitted.mean < 0.6 * off.fitted.mean, "{:?} vs {:?}", m.fitted, off.fitted);
        assert!((m.fitted.gray_mean - off.fitted.gray_mean).abs() < 1e-3);
        assert!(m.safety.ok(), "{:?}", m.safety);
        // Other tonescales: no more folds than without the spline.
        let grid = fold_scan_grid(&input, &rec709());
        for t in [1, 7, 11] {
            let c = with_tone(&m.config, t);
            let mut plain = c;
            plain.hue_shape.as_mut().unwrap().spline = None;
            let n = |c: &Config| fold_scan(c, &grid, 0.0).len();
            assert!(n(&c) <= n(&plain), "tonescale {t}: {} vs {}", n(&c), n(&plain));
        }
    }

    /// A "LUT" made by film layers and polynomials: with them the fit follows it much better
    /// than the curves alone, without folds at any amount or stock tonescale, and the DCTL
    /// writer's proof accepts it.
    #[test]
    fn hue_layers_follow_a_film_twist() {
        let mut want = Config::from_presets(&Presets::default()).unwrap();
        let mut l = lutmatrix_opendrt::HueLayers::default();
        l.film.m = [[0.2, 0.05, 0.02, 0.12, 0.02, 0.25], [0.05, 0.2, 0.15, 0.0, 0.1, 0.0]];
        for (k, c) in l.poly.c.iter_mut().enumerate() {
            let s = (k as f32 - 3.0) / 3.0;
            c[0] = [0.0, 0.15 * s, 0.05];
            c[1] = [-0.15 * s, 0.0, 0.0];
            c[3] = [0.1, -0.05 * s, 0.0];
        }
        assert!(l.film.is_valid() && l.poly.prove().is_ok());
        want.hue_shape = Some(HueShape { layers: Some(l), ..HueShape::default() });
        let drt = OpenDrt::new(&want);
        let lut = FnTransform(move |c: &Vec3| {
            let o = drt.apply([c.x as f32, c.y as f32, c.z as f32]);
            Vec3::new(o[0] as f64, o[1] as f64, o[2] as f64)
        });
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let on = MatchSettings { max_iterations: 20, starts: 1, ..MatchSettings::default() };
        assert!(on.hue_layers && !on.tps3d, "the defaults");
        let off = match_opendrt(&lut, None, input, rec709(), &MatchSettings { hue_layers: false, ..on.clone() }).unwrap();
        let m = match_opendrt(&lut, None, input, rec709(), &on).unwrap();
        eprintln!("curves {:?}\nlayers {:?} {:?} {:?}", off.fitted, m.fitted, m.notes, m.noise);
        assert!(off.config.hue_shape.unwrap().layers.is_none());
        let got = m.config.hue_shape.unwrap().layers.unwrap_or_else(|| panic!("{:?}", m.notes));
        assert!(got.film.is_valid() && got.poly.prove().is_ok());
        assert!(m.fitted.mean < 0.6 * off.fitted.mean, "{:?} vs {:?}", m.fitted, off.fitted);
        assert!((m.fitted.gray_mean - off.fitted.gray_mean).abs() < 0.02);
        assert!(m.safety.ok(), "{:?}", m.safety);
        // Same tonescale and gray as the fit it started from.
        assert_eq!((m.config.look.tn_con, m.config.grey_nits), (off.config.look.tn_con, off.config.grey_nits));
        let grid = fold_scan_grid(&input, &rec709());
        for amt in [0.0, 0.3, 0.6] {
            assert_eq!(fold_scan(&Config { hue_shape_amount: amt, ..m.config }, &grid, 0.0).len(), 0, "amount {amt}");
        }
    }

    /// The noise report finds the noisiest colour and its exposure, skips undefined ratios,
    /// and still reads reports written before it had them.
    #[test]
    fn noise_report_summarises() {
        let gray = Vec3::new(50.0, 0.0, 0.0);
        let mut p: Vec<_> = (0..100).map(|i| (if i < 50 { -1.0 } else { 0.0 }, gray, (1.0, 0.9), 2.0)).collect();
        p[60] = (0.0, Vec3::new(40.0, 50.0, 30.0), (1.4, 1.2), 2.5);
        p[3].2 = (f64::NAN, f64::NAN);
        let n = noise_report(&p).unwrap();
        assert_eq!((n.brightness_median, n.brightness_p95, n.brightness_max, n.colour_max), (Some(1.0), 1.0, 1.4, 1.2));
        let w = n.worst.clone().unwrap();
        assert_eq!((w.stops, w.colour.as_str(), w.lab), (0.0, crate::analysis::hue_name(30.96), [40.0, 50.0, 30.0]));
        assert_eq!(n.by_stop.iter().map(|s| (s.stops, s.brightness_max)).collect::<Vec<_>>(), [(-1.0, 1.0), (0.0, 1.4)]);
        assert_eq!(n.stock_brightness, Some((2.0, 2.5)));
        assert_eq!(serde_json::from_str::<NoiseReport>(&serde_json::to_string(&n).unwrap()).unwrap(), n);
        let old: NoiseReport = serde_json::from_str(r#"{"brightness_p95":1.1,"brightness_max":1.3,"colour_p95":1.0,"colour_max":1.1}"#).unwrap();
        assert!(old.by_stop.is_empty() && old.worst.is_none() && old.brightness_max == 1.3);
        assert!(noise_report(&[]).is_none());
    }

    /// Neither colours that Rec.2020 (P3 Limited) clips to P3 nor rounding near the peak are folds
    /// (D73): in HDR as in SDR no stock look has any in a camera's gamut, with its own tonescale or
    /// another kept to brightness.
    #[test]
    fn hdr_has_no_folds() {
        let ring = InputSpace::new(CameraSpaceId::ArriLogC3Awg3);
        for gamut in [DisplayGamut::P3D65, DisplayGamut::Rec2020] {
            for peak in [100.0, 1000.0] {
                let out = OutputSpace::new(gamut, DisplayTransfer::Pq { peak_nits: peak });
                let (display_gamut, eotf, peak_nits) = drt_display(&out).unwrap();
                let grid = fold_scan_grid(&ring, &out);
                for look in 0..9 {
                    let c = Config { display_gamut, eotf, peak_nits, ..Config::from_presets(&Presets { look, ..Presets::default() }).unwrap() };
                    for t in [0, 9] {
                        let n = fold_scan(&with_tone(&c, t), &grid, 0.0).len();
                        assert_eq!(n, 0, "look {look}, tonescale {t}, {}", out.name());
                    }
                }
            }
        }
    }
}
