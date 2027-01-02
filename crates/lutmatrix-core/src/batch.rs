//! Batch OpenDRT matching of every negative × every print (DECISIONS.md D36).
//!
//! Each pair is stacked ([`Stack`]: negative, then print, as two LUT nodes), checked for a
//! plausible pairing, and matched with [`match_opendrt`] using the shared settings. The
//! pair is named `negative_print` from film stocks only ([`crate::film`]). Full LUTs
//! (camera log → display) are matched on their own, not stacked (D37), and so are prints when
//! there are no negatives (D63). Result names
//! that would repeat get a, b, c….

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::film::{dedupe, pair_name, Feed, FeedPrint, Stack, Stage};
use crate::lut::{Interpolation, Lut, Transform};
use crate::math::whites;
use crate::opendrt_match::{match_opendrt, MatchSettings, OpenDrtMatch};
use crate::refit::{PresetSource, SourceLut};
use crate::spaces::{InputSpace, OutputSpace};

/// A negative LUT: camera log in, film negative out.
#[derive(Debug, Clone)]
pub struct Negative {
    pub name: String,
    pub file: String,
    /// The whole path, remembered in presets saved from the batch (D74).
    pub path: String,
    pub lut: Lut,
    /// The camera space the negative LUT expects (the stack's input).
    pub input: InputSpace,
}

/// A print LUT: film negative in, display out.
#[derive(Debug, Clone)]
pub struct Print {
    pub name: String,
    pub file: String,
    pub path: String,
    pub lut: Lut,
    /// The display the print LUT renders to (the stack's output).
    pub output: OutputSpace,
    /// The film log it takes, used when it is matched on its own.
    pub feed: Feed,
}

/// A full LUT: camera log in, display out; matched on its own.
#[derive(Debug, Clone)]
pub struct Full {
    pub name: String,
    pub file: String,
    pub path: String,
    pub lut: Lut,
    pub input: InputSpace,
    pub output: OutputSpace,
}

/// 18% gray through the stack lands far from a normal display level: 3–40% of the
/// display's peak (SDR) or 3–60 nits (PQ). Typical film pairs land near 10%.
const GRAY_MIN_FRACTION: f64 = 0.03;
const GRAY_MAX_FRACTION: f64 = 0.40;
/// Darker than the normal range but above this is a look made dark on purpose, such as day
/// for night, whose 18% gray sits at 0.2–0.8% of the peak: fitted, with a note (D75). Below,
/// gray is black, and nothing in the LUT's mid-tones can be matched.
const GRAY_DARK_FRACTION: f64 = 0.0005;

/// Is this negative/print pairing plausible?
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairCheck {
    /// 18% scene gray through negative then print, cd/m².
    pub gray_nits: f64,
    /// The negative's output range over realistic scene colours (gray −8…+8 stops, hues
    /// inside both the camera and the display gamut at −4…+6 stops) and the print's input
    /// range. Colours beyond the display gamut are left out: negatives often push those
    /// below 0, which the print clips, as Resolve does.
    pub negative_out: (f64, f64),
    pub print_in: (f64, f64),
    /// Share of those colours (%) that leave the print's input range (and get clipped).
    pub outside_percent: f64,
    pub ok: bool,
    pub problems: Vec<String>,
    /// 18% gray is far darker than normal, which is fine for a day-for-night LUT (D75).
    #[serde(default)]
    pub dark: Option<String>,
}

/// One pair's outcome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairResult {
    pub name: String,
    pub negative: String,
    pub print: String,
    pub negative_file: String,
    pub print_file: String,
    pub check: PairCheck,
    /// The fit, unless skipped or failed.
    pub result: Option<OpenDrtMatch>,
    /// Why there is no fit.
    pub error: Option<String>,
    /// A full LUT matched on its own (`negative` is empty, `print` is its name).
    #[serde(default)]
    pub full: bool,
    /// A print matched on its own: what it was fed.
    #[serde(default)]
    pub print_input: Option<String>,
    /// The LUT files and spaces (D74); absent in older runs.
    #[serde(default)]
    pub luts: Option<PresetSource>,
}

/// Run each LUT of a pair in order.
pub fn stack(negative: &Negative, print: &Print) -> Stack {
    Stack { stages: vec![negative.lut.clone(), print.lut.clone()] }
}

/// Checks a pairing before fitting it.
pub fn check_pair(negative: &Negative, print: &Print, interp: Interpolation) -> PairCheck {
    let s = stack(negative, print);
    let gray = whites::D65.to_xyz() * 0.18;
    let code = negative.input.encode(&(negative.input.xyz_d65_to_rgb() * gray));
    let gray_nits = (print.output.rgb_to_xyz() * print.output.decode(&s.apply_rgb(&code, interp))).y;
    let (mut problems, dark) = check_gray(gray_nits, &print.output, &print.file);
    let (lo, hi) = print.lut.input_domain();
    let print_in = (lo.iter().cloned().fold(f64::INFINITY, f64::min), hi.iter().cloned().fold(f64::NEG_INFINITY, f64::max));
    // Realistic scene colours, not the table's corners (out-of-gamut codes no camera makes).
    let wn = whites::D65.to_xyz();
    let mut scene: Vec<crate::math::Vec3> = (0..=32).map(|k| wn * (0.18 * 2f64.powf(-8.0 + 0.5 * k as f64))).collect();
    let rings = crate::sample::Settings {
        hues: 24,
        saturations: vec![0.5, 0.9],
        ring_limit: crate::sample::RingLimit::CameraAndDisplay,
        ..crate::sample::Settings::default()
    };
    for st in -4..=6 {
        scene.extend(crate::sample::hue_ring(&rings, &negative.input, &print.output, 0.18 * 2f64.powi(st)).into_iter().map(|(_, x)| x));
    }
    let to_cam = negative.input.xyz_d65_to_rgb();
    let mut negative_out = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut used, mut outside) = (0usize, 0usize);
    for x in &scene {
        let cam_code = negative.input.encode(&(to_cam * x));
        if !negative.lut.in_domain(&cam_code) {
            continue;
        }
        let o = negative.lut.apply(&cam_code, interp);
        used += 1;
        negative_out = (negative_out.0.min(o.min()), negative_out.1.max(o.max()));
        if (0..3).any(|c| o[c] < lo[c] - 0.01 || o[c] > hi[c] + 0.01) {
            outside += 1;
        }
    }
    let outside_percent = 100.0 * outside as f64 / used.max(1) as f64;
    if outside_percent > 5.0 {
        problems.push(format!(
            "{outside_percent:.0}% of realistic colours leave the print's input range ({:.3}–{:.3}; the negative \
             gives {:.3}–{:.3}) and get clipped",
            print_in.0, print_in.1, negative_out.0, negative_out.1
        ));
    }
    PairCheck { gray_nits, negative_out, print_in, outside_percent, ok: problems.is_empty(), problems, dark }
}

/// Does the file's name say the LUT makes night out of day?
fn night_name(file: &str) -> bool {
    let f = file.to_lowercase().replace([' ', '_', '-'], "");
    ["d4n", "day4night", "dayfornight", "day2night", "daytonight"].iter().any(|w| f.contains(w))
}

/// What is wrong if 18% gray lands far from a normal display level, and a note if it is only dark.
fn check_gray(gray_nits: f64, output: &OutputSpace, file: &str) -> (Vec<String>, Option<String>) {
    let peak = match output.transfer {
        crate::spaces::DisplayTransfer::Pq { .. } => 150.0,
        _ => output.peak_nits(),
    };
    if (GRAY_DARK_FRACTION * peak..GRAY_MIN_FRACTION * peak).contains(&gray_nits) {
        let why = if night_name(file) {
            "as a day-for-night LUT should"
        } else {
            "fine for a day-for-night LUT; if this isn't one, check the spaces and that the stages belong together"
        };
        return (Vec::new(), Some(format!("dark: 18% gray comes out at {gray_nits:.2} nits, {why}")));
    }
    let bad = (!(GRAY_MIN_FRACTION * peak..=GRAY_MAX_FRACTION * peak).contains(&gray_nits)).then(|| {
        format!(
            "18% gray comes out at {gray_nits:.2} nits (expected about {:.0}–{:.0}); the stages may not share \
             the same in-between encoding, or the input space is wrong",
            GRAY_MIN_FRACTION * peak,
            GRAY_MAX_FRACTION * peak
        )
    });
    (bad.into_iter().collect(), None)
}

/// The same check for a full LUT on its own (where its 18% gray lands).
pub fn check_full(full: &Full, interp: Interpolation) -> PairCheck {
    check_alone(&full.lut, &full.input, &full.output, &full.file, interp)
}

fn check_alone(t: &dyn Transform, input: &InputSpace, output: &OutputSpace, file: &str, interp: Interpolation) -> PairCheck {
    let gray = whites::D65.to_xyz() * 0.18;
    let code = input.encode(&(input.xyz_d65_to_rgb() * gray));
    let gray_nits = (output.rgb_to_xyz() * output.decode(&t.apply_rgb(&code, interp))).y;
    let (problems, dark) = check_gray(gray_nits, output, file);
    PairCheck { gray_nits, negative_out: (0.0, 0.0), print_in: (0.0, 0.0), outside_percent: 0.0, ok: problems.is_empty(), problems, dark }
}

/// The same check for a print on its own.
pub fn check_print(print: &Print, interp: Interpolation) -> PairCheck {
    check_alone(&FeedPrint { print: &print.lut, kind: print.feed.kind }, &print.feed.input(), &print.output, &print.file, interp)
}

/// Options for [`run`].
#[derive(Debug, Clone, Default)]
pub struct BatchOptions {
    pub settings: MatchSettings,
    /// Fit pairs whose check failed anyway (default: skip them).
    pub fit_mismatched: bool,
    /// Only check the pairs; no fitting.
    pub check_only: bool,
}

/// The result names of a batch, in run order: every negative × every print (or the prints on
/// their own if there are no negatives), then the full LUTs; repeats get a, b, c….
pub fn job_names(negatives: &[Negative], prints: &[Print], fulls: &[Full]) -> Vec<String> {
    let mut names: Vec<String> = jobs(negatives, prints, fulls)
        .iter()
        .map(|j| match j {
            Job::Pair(n, p) => pair_name(&n.name, &p.name),
            Job::PrintAlone(p) => p.name.clone(),
            Job::Full(f) => f.name.clone(),
        })
        .collect();
    dedupe(&mut names);
    names
}

/// One thing to match: a pair, a print on its own, or a full LUT.
enum Job<'a> {
    Pair(&'a Negative, &'a Print),
    PrintAlone(&'a Print),
    Full(&'a Full),
}

fn jobs<'a>(negatives: &'a [Negative], prints: &'a [Print], fulls: &'a [Full]) -> Vec<Job<'a>> {
    let mut jobs: Vec<Job> = negatives.iter().flat_map(|n| prints.iter().map(move |p| Job::Pair(n, p))).collect();
    if negatives.is_empty() {
        jobs.extend(prints.iter().map(Job::PrintAlone));
    }
    jobs.extend(fulls.iter().map(Job::Full));
    jobs
}

/// Every negative × every print, in that order (all prints for the first negative,
/// then the next), then every full LUT on its own. Without negatives each print is matched
/// on its own, fed its [`Feed`]. `on_pair(done, total, result)` is called as each finishes;
/// setting `cancel` stops before the next.
pub fn run(
    negatives: &[Negative],
    prints: &[Print],
    fulls: &[Full],
    options: &BatchOptions,
    cancel: &AtomicBool,
    mut on_pair: impl FnMut(usize, usize, &PairResult),
) -> Vec<PairResult> {
    let names = job_names(negatives, prints, fulls);
    let jobs = jobs(negatives, prints, fulls);
    let total = jobs.len();
    let interp = options.settings.interpolation;
    let mut out = Vec::with_capacity(total);
    for (job, name) in jobs.into_iter().zip(names) {
        if cancel.load(Ordering::Relaxed) {
            return out;
        }
        let check = match job {
            Job::Pair(n, p) => check_pair(n, p, interp),
            Job::PrintAlone(p) => check_print(p, interp),
            Job::Full(f) => check_full(f, interp),
        };
        let fit = |t: &dyn Transform, input, output| {
            if options.check_only {
                (None, None)
            } else if !check.ok && !options.fit_mismatched {
                (None, Some(format!("skipped: {}", check.problems.join("; "))))
            } else {
                match match_opendrt(t, Some(name.clone()), input, output, &options.settings) {
                    Ok(m) => (Some(m), None),
                    Err(e) => (None, Some(e.to_string())),
                }
            }
        };
        let (mut result, error) = match job {
            Job::Pair(n, p) => fit(&stack(n, p), n.input, p.output),
            Job::PrintAlone(p) => fit(&FeedPrint { print: &p.lut, kind: p.feed.kind }, p.feed.input(), p.output),
            Job::Full(f) => fit(&f.lut, f.input, f.output),
        };
        let print_input = match job {
            Job::PrintAlone(p) => Some(p.feed.label()),
            _ => None,
        };
        if let Some(m) = &mut result {
            m.notes.extend(m.white.as_ref().and_then(|w| w.0.against_name(&name)));
        }
        if let (Some(m), Some(d)) = (&mut result, &check.dark) {
            m.notes.push(d.clone());
        }
        if let (Some(m), Some(l)) = (&mut result, &print_input) {
            m.notes.push(format!("print matched on its own, fed {l}"));
        }
        let (negative, print, negative_file, print_file) = match job {
            Job::Pair(n, p) => (n.name.clone(), p.name.clone(), n.file.clone(), p.file.clone()),
            Job::PrintAlone(p) => (String::new(), p.name.clone(), String::new(), p.file.clone()),
            Job::Full(f) => (String::new(), f.name.clone(), String::new(), f.file.clone()),
        };
        let full = matches!(job, Job::Full(_));
        let lut = |path: &str, stage| SourceLut { path: path.into(), stage };
        let luts = Some(match job {
            Job::Pair(n, p) => {
                PresetSource { luts: vec![lut(&n.path, Stage::Negative), lut(&p.path, Stage::Print)], feed: None, input: n.input, output: p.output }
            }
            Job::PrintAlone(p) => PresetSource { luts: vec![lut(&p.path, Stage::Print)], feed: Some(p.feed), input: p.feed.input(), output: p.output },
            Job::Full(f) => PresetSource::full(&f.path, f.input, f.output),
        });
        let r = PairResult { name, negative, print, negative_file, print_file, check, result, error, full, print_input, luts };
        on_pair(out.len() + 1, total, &r);
        out.push(r);
    }
    out
}

/// One CSV row per pair (header first): what a colorist sorts and compares.
pub fn csv(results: &[PairResult]) -> String {
    let mut s = String::from(
        "name,negative,print,gray_nits,check,stock_mean,best_preset_mean,fitted_mean,fitted_p95,fitted_gray,\
         grey_nits,start,safety_ok,tone_tint,hue_shape,noise_typical,noise_p95,noise_worst,error,print_input\n",
    );
    let q = |t: &str| format!("\"{}\"", t.replace('"', "\"\""));
    for r in results {
        let m = r.result.as_ref();
        let noise = m.and_then(|m| m.noise.as_ref());
        let f = |v: Option<f64>| v.map_or(String::new(), |v| format!("{v:.3}"));
        s.push_str(&format!(
            "{},{},{},{:.2},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            q(&r.name),
            q(&r.negative),
            q(&r.print),
            r.check.gray_nits,
            if !r.check.ok { "mismatch" } else if r.check.dark.is_some() { "dark" } else { "ok" },
            f(m.map(|m| m.stock.mean)),
            f(m.map(|m| m.best_preset.mean)),
            f(m.map(|m| m.fitted.mean)),
            f(m.map(|m| m.fitted.p95)),
            f(m.map(|m| m.fitted.gray_mean)),
            f(m.map(|m| m.config.grey_nits as f64)),
            q(m.map_or("", |m| m.start.description.as_str())),
            m.map_or(String::new(), |m| m.safety.ok().to_string()),
            m.map_or(String::new(), |m| if m.config.tone_tint.is_some() { "on" } else { "off" }.to_string()),
            m.map_or(String::new(), |m| if m.config.hue_shape.is_some() { "on" } else { "off" }.to_string()),
            f(noise.and_then(|n| n.brightness_median)),
            f(noise.map(|n| n.brightness_p95)),
            f(noise.map(|n| n.brightness_max)),
            q(r.error.as_deref().unwrap_or("")),
            q(r.print_input.as_deref().unwrap_or("")),
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lut::Lut3D;
    use crate::spaces::curves::di_decode;
    use crate::spaces::{CameraSpaceId, DisplayGamut, DisplayTransfer};

    /// A toy negative (DI in → "density" = DI code) and print (density → Rec.709 2.4
    /// with a filmic curve): together a plausible pair; a print fed a dark negative is
    /// not.
    fn pair(neg_scale: f64) -> (Negative, Print) {
        let input = InputSpace::new(CameraSpaceId::DaVinciIntermediateDwg);
        let out = OutputSpace::new(DisplayGamut::Rec709, DisplayTransfer::Gamma { gamma: 2.4 });
        let neg = Lut::from_3d(Lut3D::from_fn(17, move |c| c * neg_scale));
        let print = Lut::from_3d(Lut3D::from_fn(17, move |c| {
            c.map(|v| {
                let lin = di_decode(v).max(0.0);
                let y = lin / (lin + 0.6);
                (y.min(1.0)).powf(1.0 / 2.4)
            })
        }));
        (
            Negative { name: "5219".into(), file: "neg.cube".into(), path: "/luts/neg.cube".into(), lut: neg, input },
            Print { name: "2383v1_Native".into(), file: "print.dat".into(), path: "/luts/print.dat".into(), lut: print, output: out, feed: Feed::default() },
        )
    }

    /// Day for night is dark, not mismatched (D75).
    #[test]
    fn dark_luts_are_noted_not_skipped() {
        let out = OutputSpace::new(DisplayGamut::P3D65, DisplayTransfer::Gamma { gamma: 2.6 });
        for nits in [0.2, 0.45, 2.9] {
            let (problems, dark) = check_gray(nits, &out, "Look_D4N1_P3D65.cube");
            assert!(problems.is_empty() && dark.unwrap().contains("as a day-for-night"), "{nits}");
            assert!(check_gray(nits, &out, "Look_P3D65.cube").1.unwrap().contains("if this isn't one"), "{nits}");
        }
        for nits in [0.01, 60.0] {
            let (problems, dark) = check_gray(nits, &out, "Look_D4N1_P3D65.cube");
            assert!(problems.len() == 1 && dark.is_none(), "{nits}");
        }
        assert_eq!(check_gray(10.0, &out, "Look_D4N1_P3D65.cube"), (vec![], None));
        assert!(night_name("My Day For Night.cube") && !night_name("DLook4-N_gn.cube"));
    }

    #[test]
    fn checks_and_names_pairs() {
        let (n, p) = pair(1.0);
        let c = check_pair(&n, &p, Interpolation::Tetrahedral);
        assert!(c.ok, "{c:?}");
        let (dark, p2) = pair(0.0);
        let c2 = check_pair(&dark, &p2, Interpolation::Tetrahedral);
        assert!(!c2.ok && c2.problems[0].contains("18% gray"), "{c2:?}");

        let cancel = AtomicBool::new(false);
        let opts = BatchOptions { check_only: true, ..BatchOptions::default() };
        let mut seen = Vec::new();
        let r = run(&[n.clone(), dark], std::slice::from_ref(&p), &[], &opts, &cancel, |d, t, r| seen.push((d, t, r.name.clone())));
        assert_eq!(
            seen,
            vec![(1, 2, "5219_2383v1_Nativea".to_string()), (2, 2, "5219_2383v1_Nativeb".to_string())],
            "same name twice → a, b"
        );
        assert!(r.iter().all(|r| r.result.is_none() && r.error.is_none()));
        assert!(csv(&r).lines().count() == 3);
        let head = csv(&r).lines().next().unwrap().split(',').count();
        assert_eq!(head, 20);
        assert_eq!(csv(&r).lines().nth(1).unwrap().split(',').count(), 20);

        // Mismatched pairs are skipped (not fitted) unless asked.
        let opts = BatchOptions::default();
        let (dark, _) = pair(0.0);
        let r = run(&[dark], std::slice::from_ref(&p), &[], &opts, &cancel, |_, _, _| {});
        assert!(r[0].error.as_deref().unwrap().starts_with("skipped"));

        cancel.store(true, Ordering::Relaxed);
        // A full LUT runs on its own, after the pairs, named as given.
        cancel.store(false, Ordering::Relaxed);
        let full = Full {
            name: "FilmLog_2383v1_Native".into(),
            file: "LogC34_x.dat".into(), path: "/luts/full.cube".into(),
            lut: p.lut.clone(),
            input: n.input,
            output: p.output,
        };
        let co = BatchOptions { check_only: true, ..BatchOptions::default() };
        let r = run(std::slice::from_ref(&n), std::slice::from_ref(&p), std::slice::from_ref(&full), &co, &cancel, |_, _, _| {});
        assert_eq!(r.len(), 2);
        assert!(r[1].full && r[1].name == "FilmLog_2383v1_Native" && r[1].negative.is_empty());
        cancel.store(true, Ordering::Relaxed);
        assert!(run(&[n], &[p2], &[], &opts, &cancel, |_, _, _| {}).is_empty(), "cancelled before the first pair");
    }

    #[test]
    fn prints_run_alone_without_negatives() {
        // A film-like print on Cineon codes.
        let mut p = pair(1.0).1;
        p.lut = Lut::from_3d(Lut3D::from_fn(33, |c| {
            c.map(|v| {
                let lin = crate::spaces::curves::LogCurve::Cineon.decode(v).max(0.0);
                (lin / (lin + 0.9)).min(1.0).powf(1.0 / 2.4)
            })
        }));
        let cancel = AtomicBool::new(false);
        let co = BatchOptions { check_only: true, ..BatchOptions::default() };
        let r = run(&[], &[p.clone(), p.clone()], &[], &co, &cancel, |_, _, _| {});
        assert_eq!(r.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["2383v1_Nativea", "2383v1_Nativeb"]);
        assert!(!r[0].full && r[0].negative.is_empty());
        assert_eq!(r[0].print_input.as_deref(), Some("Cineon Film Log / Rec.709"));
        // 0.18 / 1.08 of 100 nits.
        assert!((r[0].check.gray_nits - 16.7).abs() < 0.2, "{:?}", r[0].check);

        // With a negative, only the pairs run.
        let (n, _) = pair(1.0);
        let r = run(&[n], &[p], &[], &co, &cancel, |_, _, _| {});
        assert_eq!(r.len(), 1);
        assert!(r[0].print_input.is_none() && !r[0].negative.is_empty());
    }
}
