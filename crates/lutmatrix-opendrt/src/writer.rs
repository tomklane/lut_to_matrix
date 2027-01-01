//! Write a copy of the bundled OpenDRT DCTL with extra "LUT Match" look presets.
//!
//! Each preset sets every look parameter, plus its own middle-gray level as part of its
//! tonescale: `lg_scale` multiplies the Display Grey Luminance slider, but only with
//! Tonescale Preset = USE LOOK PRESET. With any stock tonescale preset `lg_scale` is 1,
//! so every look shares the slider's exposure (user decision, DECISIONS.md D24).
//! Each preset's tonescale is also in the Tonescale Preset menu (after the stock ones):
//! its tonescale parameters and its `lg_scale`, on whichever look is chosen (D54). A LUT
//! Match look keeps its own tonescale throughout: another one only changes how bright each
//! pixel is shown ([`crate::swap`], D72).
//! A preset can carry a Tone Tint (DECISIONS.md D50): the written DCTL gets a Tone Tint
//! menu (USE LOOK PRESET, Off, then every preset's tint) and a Tone Tint Amount slider,
//! applied right after Creative White. A preset can also carry Hue Shaping (D52), which
//! belongs to its look: a Hue Shaping menu (USE LOOK PRESET, Off) and a Hue Shaping Amount
//! slider, applied to the RGB ratios. The stock presets are untouched.

use crate::params::{Config, Kind, LookParams, Presets, ToneParams, ToneTint, ADDED_DISPLAY_ENCODINGS, TONE_TINT_LO, TONE_TINT_POINTS};
use crate::film::{ASINH_SERIES, DWG_TO_P3D65, FILM_HOLD, FILM_LAYERS, P3D65_TO_DWG, SINH_SERIES};
use crate::poly::{Unproven, POLY_LEVELS, POLY_P, POLY_RADIUS, POLY_TERMS};
use crate::shape::{HueLayers, HueShape, HUE_SHAPE_BLEND_P, HUE_SHAPE_C0, HUE_SHAPE_MID, HUE_SHAPE_NC};
use crate::spline::{HueSpline, HUE_SPLINE_CENTRES, HUE_SPLINE_E2, HUE_SPLINE_N, HUE_SPLINE_PER_STOP, HUE_SPLINE_STEPS, HUE_SPLINE_STOPS};
use crate::transform::{MATRIX_BRADFORD, MATRIX_BRADFORD_INV};
use crate::swap::Tonescale;
use crate::writer_swap;
use crate::M3;
use crate::DCTL_SOURCE;

/// One preset to add.
#[derive(Debug, Clone, PartialEq)]
pub struct LutMatchPreset {
    /// Shown in the Look Preset menu (sanitised to DCTL-safe ASCII).
    pub name: String,
    pub look: LookParams,
    /// Display Grey Luminance the fit found, nits (at the DCTL's default slider of 10).
    pub grey_nits: f32,
    /// What it was fitted to (a comment in the DCTL).
    pub source: String,
    /// The preset's Tone Tint (None: neutral grays, as the stock looks).
    pub tone_tint: Option<ToneTint>,
    /// The preset's Hue Shaping (None: none, as the stock looks).
    pub hue_shape: Option<HueShape>,
}

impl LutMatchPreset {
    /// `lg_scale` as the DCTL computes it: the literal written for `grey_nits / 10`.
    pub fn lg_scale(&self) -> f32 {
        self.grey_nits / 10.0
    }

    /// The OpenDRT configuration Resolve runs for this preset with the other menus set
    /// as in `p` (its `look` is ignored) and the Display Grey Luminance slider at
    /// `grey_slider`.
    /// Tone Tint and Hue Shaping menus at USE LOOK PRESET, Amounts 1.
    pub fn config(&self, p: &Presets, grey_slider: f32) -> Option<Config> {
        let mut cfg = Config::from_look(self.look, &Presets { tonescale: 0, ..*p })?;
        cfg.grey_scale = self.lg_scale();
        // Its own tonescale and gray always; another one only changes the brightness (D72).
        if p.tonescale != 0 {
            cfg.tonescale = Some(Tonescale { tone: ToneParams::preset(p.tonescale)?, grey_nits: grey_slider });
        } else if grey_slider != 10.0 {
            cfg.tonescale = Some(Tonescale::of_look(&self.look, grey_slider * self.lg_scale()));
        }
        cfg.tone_tint = self.tone_tint;
        cfg.hue_shape = self.hue_shape;
        Some(cfg)
    }
}

/// The OpenDRT configuration Resolve runs for a DCTL written with `presets`, with the
/// menus as in `p` (look and tonescale indices past the stock ones are the presets, in
/// order), Tone Tint and Hue Shaping menus at USE LOOK PRESET, and the Display Grey
/// Luminance slider at `grey_slider`. None if an index is out of range.
pub fn lut_match_config(presets: &[LutMatchPreset], p: &Presets, grey_slider: f32) -> Option<Config> {
    let n_look = crate::tables::LOOK_PRESET_LABELS.len();
    let n_ts = crate::tables::TONESCALE_PRESET_LABELS.len();
    let lp = match p.look.checked_sub(n_look) {
        Some(i) => Some(presets.get(i)?),
        None => None,
    };
    let tp = match p.tonescale.checked_sub(n_ts) {
        Some(i) => Some(presets.get(i)?),
        None => None,
    };
    let stock_ts = if tp.is_some() { 0 } else { p.tonescale };
    if let Some(lp) = lp {
        let mut cfg = lp.config(&Presets { tonescale: stock_ts, ..*p }, grey_slider)?;
        // Its own entry in the Tonescale Preset menu is its own tonescale.
        if let Some(tp) = tp.filter(|_| p.tonescale - n_ts != p.look - n_look) {
            cfg.tonescale = Some(Tonescale::of_look(&tp.look, grey_slider * tp.lg_scale()));
        }
        return Some(cfg);
    }
    let mut cfg = Config::from_look(LookParams::preset(p.look)?, &Presets { tonescale: stock_ts, ..*p })?;
    cfg.grey_nits = grey_slider;
    cfg.grey_scale = tp.map_or(1.0, |tp| tp.lg_scale());
    if let Some(tp) = tp {
        // After the look, before creative white: tonescale fields only.
        ToneParams::from_look(&tp.look).apply_to(&mut cfg.look);
    }
    Some(cfg)
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("preset name '{0}' is empty after removing characters a DCTL menu cannot show")]
    BadName(String),
    #[error("the bundled DCTL no longer has the expected text: {0}")]
    Source(&'static str),
    #[error("{0} is not finite in preset '{1}'")]
    NotFinite(&'static str, String),
    #[error("these presets' Hue Shaping needs {} KB of tables, but one DCTL has room for {} KB; untick some, or build two DCTLs", .0.div_ceil(1000), MAX_TABLE_BYTES / 1000)]
    TooMuchShaping(usize),
    #[error("the Hue Shaping of preset '{0}' {1}, so it isn't written; fit that preset again")]
    Folds(String, Unproven),
}

/// Constant memory for Hue Shaping's tables: CUDA and OpenCL give a program 64 KB in all.
pub const MAX_TABLE_BYTES: usize = 61_000;
/// Floats of a film-and-polynomial table.
const LAYERS_N: usize = FILM_LAYERS * 7 + 3 * POLY_LEVELS * POLY_TERMS;

/// Bytes of constant memory the shapings take: 476 a preset for the film layers and
/// polynomials, 808 for a TPS3D spline, and 1.5 KB for the splines' shared points.
fn table_bytes(shapes: &[HueShape]) -> usize {
    let layers = shapes.iter().filter(|s| s.layers.is_some()).count();
    let splines = shapes.iter().filter(|s| s.spline.is_some()).count();
    4 * (LAYERS_N * layers + splines * (10 + 3 * HUE_SPLINE_N / 2) + if splines > 0 { 3 * HUE_SPLINE_N } else { 0 })
}

/// Menu-safe name: ASCII letters, digits, space and `_-.+/&#` only (commas and braces
/// would break `DEFINE_UI_PARAMS`).
pub fn sanitize_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || " _-.+/&#".contains(c) { c } else { ' ' })
        .collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A float as a C literal that reads back as exactly this `f32`.
pub(crate) fn lit(v: f32) -> String {
    let s = format!("{v:?}"); // shortest round-trip: "1.0", "0.1", "1e-10"
    format!("{s}f")
}

pub(crate) fn replace_once(src: &str, from: &str, to: &str, what: &'static str) -> Result<String, WriteError> {
    if src.matches(from).count() != 1 {
        return Err(WriteError::Source(what));
    }
    Ok(src.replacen(from, to, 1))
}

/// The bundled OpenDRT DCTL with `presets` appended to the Look Preset menu.
pub fn lut_match_dctl(presets: &[LutMatchPreset], note: &str) -> Result<String, WriteError> {
    let mut src = DCTL_SOURCE.to_string();
    let n0 = crate::tables::LOOK_PRESET_LABELS.len();

    // Look Preset menu.
    let ids: String = (0..n0).map(|i| format!("look{i}")).collect::<Vec<_>>().join(", ");
    let names = crate::tables::LOOK_PRESET_LABELS.join(", ");
    let combo = format!("DEFINE_UI_PARAMS(look_preset, Look Preset, DCTLUI_COMBO_BOX, 0, {{{ids}}}, {{{names}}})");
    let mut ids2 = ids.clone();
    let mut names2 = names.clone();
    let mut clean = Vec::new();
    for (i, p) in presets.iter().enumerate() {
        let name = sanitize_name(&p.name);
        if name.is_empty() {
            return Err(WriteError::BadName(p.name.clone()));
        }
        ids2.push_str(&format!(", look{}", n0 + i));
        names2.push_str(&format!(", {name}"));
        clean.push(name);
    }
    let combo2 = format!("DEFINE_UI_PARAMS(look_preset, Look Preset, DCTLUI_COMBO_BOX, 0, {{{ids2}}}, {{{names2}}})");
    src = replace_once(&src, &combo, &combo2, "look preset menu")?;

    // Tonescale Preset menu: every preset's tonescale after the stock ones.
    let nt0 = crate::tables::TONESCALE_PRESET_LABELS.len();
    let ts_ids: String = (0..nt0).map(|i| format!("tsprst{i}")).collect::<Vec<_>>().join(", ");
    let ts_combo = format!(
        "DEFINE_UI_PARAMS(tonescale_preset, Tonescale Preset, DCTLUI_COMBO_BOX, 0, {{{ts_ids}}}, {{{}}})",
        crate::tables::TONESCALE_PRESET_LABELS.join(", ")
    );
    let mut ts_ids2 = ts_ids.clone();
    let mut ts_names2 = crate::tables::TONESCALE_PRESET_LABELS.join(", ");
    for (i, name) in clean.iter().enumerate() {
        ts_ids2.push_str(&format!(", tsprst{}", nt0 + i));
        ts_names2.push_str(&format!(", {name}"));
    }
    src = replace_once(
        &src,
        &ts_combo,
        &format!("DEFINE_UI_PARAMS(tonescale_preset, Tonescale Preset, DCTLUI_COMBO_BOX, 0, {{{ts_ids2}}}, {{{ts_names2}}})"),
        "tonescale preset menu",
    )?;

    // Extra Display Encoding Presets, appended so the stock indices keep their meaning.
    src = add_display_encodings(src)?;

    // Tone Tint: menu and amount after the Creative White controls.
    let tinted: Vec<usize> = presets.iter().enumerate().filter(|(_, p)| p.tone_tint.is_some()).map(|(i, _)| i).collect();
    let mut tt_ids = String::from("_tt0, _tt1");
    let mut tt_names = String::from("USE LOOK PRESET, Off");
    for (k, &i) in tinted.iter().enumerate() {
        tt_ids.push_str(&format!(", _tt{}", k + 2));
        tt_names.push_str(&format!(", {}", clean[i]));
    }
    // Hue Shaping: on or off, and its amount, after Tone Tint. It is one part with its look
    // (they are fitted together), so the menu doesn't offer other presets' (D72).
    let shaped: Vec<usize> = presets.iter().enumerate().filter(|(_, p)| p.hue_shape.is_some()).map(|(i, _)| i).collect();
    let cwp_lm_ui = "\nDEFINE_UI_PARAMS(_cwp_lm, Creative White Limit, DCTLUI_SLIDER_FLOAT, 0.25, 0.0, 1.0, 0.0)\n";
    src = replace_once(
        &src,
        cwp_lm_ui,
        &format!(
            "{cwp_lm_ui}DEFINE_UI_PARAMS(_tt, Tone Tint, DCTLUI_COMBO_BOX, 0, {{{tt_ids}}}, {{{tt_names}}})\nDEFINE_UI_PARAMS(_tt_amt, Tone Tint Amount, DCTLUI_SLIDER_FLOAT, 1.0, 0.0, 1.0, 0.01)\nDEFINE_UI_PARAMS(_hs, Hue Shaping, DCTLUI_COMBO_BOX, 0, {{_hs0, _hs1}}, {{USE LOOK PRESET, Off}})\nDEFINE_UI_PARAMS(_hs_amt, Hue Shaping Amount, DCTLUI_SLIDER_FLOAT, 1.0, 0.0, 1.0, 0.01)\n"
        ),
        "creative white limit control",
    )?;
    src = replace_once(
        &src,
        "  else if (_cwp==6) cwp = 5; // D50\n",
        "  else if (_cwp==6) cwp = 5; // D50\n\n  /*----------- TONE TINT (added by LUT Matrix) -----------------*/\n  // USE LOOK PRESET keeps the look preset's tint (none for the stock looks).\n  if (_tt==1) tt = -1;\n  else if (_tt>=2) tt = _tt - 2;\n\n  /*----------- HUE SHAPING (added by LUT Matrix) ---------------*/\n  // USE LOOK PRESET keeps the look preset's shaping (none for the stock looks).\n  if (_hs==1) hs = -1;\n",
        "creative white presets",
    )?;
    src = add_tone_tint_functions(src, &presets.iter().filter_map(|p| p.tone_tint).collect::<Vec<_>>())?;
    prove_all(presets, &clean)?;
    src = add_hue_shape_functions(src, &presets.iter().filter_map(|p| p.hue_shape).collect::<Vec<_>>())?;
    // Before the film layers, so after them here: both go right after the input conversion.
    src = writer_swap::add(src, &tinted.iter().map(|&i| &presets[i]).collect::<Vec<_>>())?;

    // Modification notice (GPLv3 §5a).
    let note = sanitize_comment(note);
    src = replace_once(
        &src,
        "  License: GPLv3\n  -------------------------------------------------*/",
        &format!(
            "  License: GPLv3\n  -------------------------------------------------\n\n  MODIFIED by LUT Matrix {} (https://github.com/tomklane/lut_to_matrix): added\n  'LUT Match' look presets fitted to specific LUTs, a per-preset Display Grey\n  Luminance scale (lg_scale), applied only with Tonescale Preset = USE LOOK PRESET,\n  each preset's tonescale (with its lg_scale) in the Tonescale Preset menu,\n  a tonescale swap that keeps a LUT Match look's colour with any tonescale,\n  a Tone Tint (a level-dependent white balance after Creative White, with its own\n  menu and amount), Hue Shaping (film layers, and chroma, hue and brightness\n  by hue and exposure on the RGB ratios, with its own menu and amount) and a 'DCI - 2.6 Power / P3-D65' Display\n  Encoding Preset.\n  Original presets unchanged. Distributed under GPLv3.{}\n  -------------------------------------------------*/",
            env!("CARGO_PKG_VERSION"),
            if note.is_empty() { String::new() } else { format!("\n  {note}") }
        ),
        "license header",
    )?;

    // lg_scale variable after the look parameter declarations.
    let decl_end = "hs_y, hs_y_rng;";
    let start = src.find("// Init look preset variables").ok_or(WriteError::Source("parameter declarations"))?;
    let at = src[start..].find(decl_end).ok_or(WriteError::Source("parameter declarations"))? + start + decl_end.len();
    src.insert_str(
        at,
        &format!("\n  float lg_scale = 1.0f; // per-preset Display Grey Luminance scale (LUT Match presets)\n  int tt = -1; // Tone Tint table (-1: none)\n  int hs = -1; // Hue Shaping table (-1: none){}", writer_swap::DECLARATIONS),
    );

    // Preset branches after the last stock look.
    let last = format!("  else if (look_preset=={}) {{ // {}\n", n0 - 1, crate::tables::LOOK_PRESET_LABELS[n0 - 1]);
    let b0 = src.find(&last).ok_or(WriteError::Source("last stock look preset"))?;
    let b1 = src[b0..].find("\n  }\n").ok_or(WriteError::Source("last stock look preset"))? + b0 + "\n  }\n".len();
    let info = LookParams::info();
    let mut branches = String::new();
    for (i, (p, name)) in presets.iter().zip(&clean).enumerate() {
        if !p.grey_nits.is_finite() {
            return Err(WriteError::NotFinite("grey", name.clone()));
        }
        let vals: Vec<String> = info
            .iter()
            .zip(p.look.to_array())
            .map(|(pi, v)| {
                if !v.is_finite() {
                    return Err(WriteError::NotFinite(pi.name, name.clone()));
                }
                Ok(match pi.kind {
                    Kind::Float => format!("{} = {}", pi.name, lit(v)),
                    _ => format!("{} = {}", pi.name, v.round() as i32),
                })
            })
            .collect::<Result<_, _>>()?;
        let mut tt = match tinted.iter().position(|&k| k == i) {
            Some(k) => format!("\n    tt = {k}, tt_own = {k};"),
            None => String::new(),
        };
        if let Some(k) = shaped.iter().position(|&k| k == i) {
            tt.push_str(&format!("\n    hs = {k};"));
        }
        branches.push_str(&format!(
            "  else if (look_preset=={}) {{ // {name}: fitted to {}; grey {:.2} nits at slider 10\n    {};\n    lg_scale = {};{tt}\n  }}\n",
            n0 + i,
            sanitize_comment(&p.source),
            p.grey_nits,
            vals.join(", "),
            lit(p.lg_scale()),
        ));
    }
    src.insert_str(b1, &branches);

    // Tonescale branches after the last stock tonescale: the preset's tonescale fields and
    // its grey (the stock-tonescale reset of lg_scale below comes before them).
    let tn = ["tn_con", "tn_sh", "tn_toe", "tn_off", "tn_hcon_enable", "tn_hcon", "tn_hcon_pv", "tn_hcon_st", "tn_lcon_enable", "tn_lcon", "tn_lcon_w"];
    let last_ts = format!("  else if (tonescale_preset=={}) {{ //", nt0 - 1);
    let t0 = src.find(&last_ts).ok_or(WriteError::Source("last stock tonescale preset"))?;
    let t1 = src[t0..].find("\n  }\n").ok_or(WriteError::Source("last stock tonescale preset"))? + t0 + "\n  }\n".len();
    let mut ts_branches = String::new();
    for (i, (p, name)) in presets.iter().zip(&clean).enumerate() {
        let vals: Vec<String> = ToneParams::from_look(&p.look)
            .to_array()
            .iter()
            .zip(tn)
            .map(|(v, n)| if n.ends_with("_enable") { format!("{n} = {}", v.round() as i32) } else { format!("{n} = {}", lit(*v)) })
            .collect();
        ts_branches.push_str(&format!(
            "  else if (tonescale_preset=={}) {{ // {name}: the LUT Match preset's tonescale and grey\n    {};\n    lg_scale = {};\n  }}\n",
            nt0 + i,
            vals.join(", "),
            lit(p.lg_scale()),
        ));
    }
    ts_branches.push_str(&writer_swap::setup(n0, nt0));
    src.insert_str(t1, &ts_branches);

    // Stock tonescale presets revert to the slider's exposure.
    let ts = "  // if (tonescale_preset==0) // Do nothing and use tonescale settings from the look preset\n";
    src = replace_once(
        &src,
        ts,
        &format!("{}{ts}  // LUT Match presets carry their own grey (lg_scale) as part of their tonescale; a stock\n  // tonescale preset reverts exposure to the Display Grey Luminance slider for every look.\n  if (tonescale_preset!=0) lg_scale = 1.0f;\n", writer_swap::LOOK_TONESCALE),
        "tonescale presets",
    )?;
    src = replace_once(&src, "const float ts_y0 = tn_Lg/100.0f*", "const float ts_y0 = lg_nits/100.0f*", "ts_y0")?;
    src = replace_once(
        &src,
        "_powf((tn_Lg/100.0f), -1.0f/tn_con)",
        "_powf((lg_nits/100.0f), -1.0f/tn_con)",
        "s_Lp100",
    )?;
    debug_assert!(src.is_ascii());
    Ok(src)
}

/// Proves every preset's polynomials free of folds, in parallel (a fraction of a second each).
fn prove_all(presets: &[LutMatchPreset], names: &[String]) -> Result<(), WriteError> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<Result<(), WriteError>> = std::thread::scope(|s| {
        let work = || {
            while let Some(i) = Some(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)).filter(|i| *i < presets.len()) {
                if let Some(l) = presets[i].hue_shape.and_then(|h| h.layers) {
                    l.poly.prove_saved().map_err(|e| WriteError::Folds(names[i].clone(), e))?;
                }
            }
            Ok(())
        };
        let jobs: Vec<_> = (0..threads.min(presets.len())).map(|_| s.spawn(work)).collect();
        jobs.into_iter().map(|j| j.join().expect("the proof doesn't panic")).collect()
    });
    results.into_iter().collect()
}

fn matrix_define(name: &str, m: &M3) -> String {
    let row = |r: &[f32; 3]| format!("make_float3({}, {}, {})", lit(r[0]), lit(r[1]), lit(r[2]));
    format!("#define {name} make_float3x3({}, {}, {})\n", row(&m[0]), row(&m[1]), row(&m[2]))
}

/// The Tone Tint functions (mirroring `transform::tone_tint` / `tone_tint_norm` operation
/// for operation), the tint tables, and the calls in `display_gamut_whitepoint`.
fn add_tone_tint_functions(src: String, tints: &[ToneTint]) -> Result<String, WriteError> {
    let n = TONE_TINT_POINTS;
    let mut f = String::new();
    f.push_str("/* Tone Tint (added by LUT Matrix): a white balance that depends on the level, after Creative White.\n");
    f.push_str("   Each table holds log2 Bradford cone gains (D65 -> the tint's white) at one-stop steps of the level\n");
    f.push_str(&format!("   tsn_const, from 2^{} to 1; Catmull-Rom between points, ends held. Gray luminance is kept. */\n", TONE_TINT_LO));
    f.push_str(&matrix_define("matrix_bradford", &MATRIX_BRADFORD));
    f.push_str(&matrix_define("matrix_bradford_inv", &MATRIX_BRADFORD_INV));
    f.push_str("\n__DEVICE__ float3 tt_point(int tt, int i) {\n");
    for (k, t) in tints.iter().enumerate() {
        f.push_str(&format!("  if (tt=={k}) {{\n"));
        for (j, p) in t.lg.iter().enumerate() {
            if p.iter().any(|v| !v.is_finite()) {
                return Err(WriteError::NotFinite("tone tint", format!("tint {k}")));
            }
            let v = format!("make_float3({}, {}, {})", lit(p[0]), lit(p[1]), lit(p[2]));
            if j + 1 < n {
                f.push_str(&format!("    if (i=={j}) return {v};\n"));
            } else {
                f.push_str(&format!("    return {v};\n"));
            }
        }
        f.push_str("  }\n");
    }
    f.push_str("  return make_float3(0.0f, 0.0f, 0.0f);\n}\n\n");
    f.push_str("__DEVICE__ float tt_cr(float p0, float p1, float p2, float p3, float f) {\n  float f2 = f*f;\n  float f3 = f2*f;\n");
    f.push_str("  return 0.5f*(2.0f*p1 + (p2 - p0)*f + (2.0f*p0 - 5.0f*p1 + 4.0f*p2 - p3)*f2 + (3.0f*p1 - p0 - 3.0f*p2 + p3)*f3);\n}\n\n");
    f.push_str("__DEVICE__ float3 tone_tint(float3 xyz, float tsn, int tt, float amt) {\n");
    f.push_str(&format!("  float x = _log2f(_fmaxf(tsn, 1e-10f)) - ({});\n", lit(TONE_TINT_LO)));
    f.push_str(&format!("  x = _fminf(_fmaxf(x, 0.0f), {});\n", lit((n - 1) as f32)));
    f.push_str(&format!("  int i = (int)x;\n  if (i > {}) i = {};\n", n - 2, n - 2));
    f.push_str("  float f = x - (float)i;\n");
    f.push_str(&format!("  int i0 = i - 1;\n  if (i0 < 0) i0 = 0;\n  int i3 = i + 2;\n  if (i3 > {}) i3 = {};\n", n - 1, n - 1));
    f.push_str("  float3 p0 = tt_point(tt, i0);\n  float3 p1 = tt_point(tt, i);\n  float3 p2 = tt_point(tt, i + 1);\n  float3 p3 = tt_point(tt, i3);\n");
    f.push_str("  float3 lg = make_float3(tt_cr(p0.x, p1.x, p2.x, p3.x, f)*amt, tt_cr(p0.y, p1.y, p2.y, p3.y, f)*amt, tt_cr(p0.z, p1.z, p2.z, p3.z, f)*amt);\n");
    f.push_str("  float3 lms = vdot(matrix_bradford, xyz);\n");
    f.push_str("  lms = make_float3(lms.x*_powf(2.0f, lg.x), lms.y*_powf(2.0f, lg.y), lms.z*_powf(2.0f, lg.z));\n");
    f.push_str("  return vdot(matrix_bradford_inv, lms);\n}\n\n");
    f.push_str("// Peak normalisation: the tint's white at the top of the curve may not exceed 1 in the display gamut;\n// blended in by level like the creative white normalisation.\n");
    f.push_str("__DEVICE__ float tone_tint_norm(float tsn, int tt, float amt, int display_gamut) {\n");
    f.push_str("  float3 w = vdot(matrix_p3d65_to_xyz, make_float3(1.0f, 1.0f, 1.0f));\n  w = tone_tint(w, 1.0f, tt, amt);\n");
    f.push_str("  if (display_gamut == 0) w = vdot(matrix_xyz_to_rec709, w);\n  else if (display_gamut == 5) w = vdot(matrix_cat_d65_to_dci, w);\n  else w = vdot(matrix_xyz_to_p3d65, w);\n");
    f.push_str("  float m = _fmaxf(w.x, _fmaxf(w.y, w.z));\n  float n = m > 1.0f ? 1.0f/m : 1.0f;\n  float k = _fminf(_fmaxf(tsn, 0.0f), 1.0f);\n  return n*k + 1.0f - k;\n}\n\n");

    let sig = "__DEVICE__ float3 display_gamut_whitepoint(float3 rgb, float tsn, float cwp_lm, int display_gamut, int cwp) {";
    let mut src = replace_once(
        &src,
        sig,
        &format!("{f}__DEVICE__ float3 display_gamut_whitepoint(float3 rgb, float tsn, float cwp_lm, int display_gamut, int cwp, int tt, float tt_amt, float tt_level) {{"),
        "display_gamut_whitepoint",
    )?;
    src = replace_once(
        &src,
        "  rgb = rgb*cwp_f + cwp_neutral*(1.0f - cwp_f);\n",
        "  rgb = rgb*cwp_f + cwp_neutral*(1.0f - cwp_f);\n\n  // Tone Tint (added by LUT Matrix)\n  if (tt >= 0) rgb = tone_tint(rgb, tt_level, tt, tt_amt);\n",
        "creative white mix",
    )?;
    src = replace_once(
        &src,
        "  rgb *= cwp_norm*cwp_f + 1.0f - cwp_f;\n",
        "  rgb *= cwp_norm*cwp_f + 1.0f - cwp_f;\n  if (tt >= 0) rgb *= tone_tint_norm(tt_level, tt, tt_amt, display_gamut);\n",
        "creative white normalisation",
    )?;
    src = replace_once(
        &src,
        "rgb = display_gamut_whitepoint(rgb, tsn_const, cwp_lm, display_gamut, cwp);",
        &format!(
            "rgb = display_gamut_whitepoint(rgb, tsn_const, cwp_lm, display_gamut, cwp, tt, _tt_amt, {});",
            writer_swap::tint_level_arg("compress_toe_quadratic(tsn*ts_m2, tn_toe, 0)", "tsn_const")
        ),
        "display_gamut_whitepoint call",
    )?;
    replace_once(
        &src,
        "crv_rgb = display_gamut_whitepoint(crv_rgb, crv_tsn_const, cwp_lm, display_gamut, cwp);",
        &format!(
            "crv_rgb = display_gamut_whitepoint(crv_rgb, crv_tsn_const, cwp_lm, display_gamut, cwp, tt, _tt_amt, {});",
            writer_swap::tint_level_arg("crv_shown", "crv_tsn_const")
        ),
        "tonescale overlay call",
    )
}

/// The Hue Shaping functions (mirroring [`HueShape::apply`] operation for operation), the
/// coefficient tables, and the call right after the RGB ratios are taken.
fn add_hue_shape_functions(mut src: String, shapes: &[HueShape]) -> Result<String, WriteError> {
    let mut f = String::new();
    f.push_str("/* Hue Shaping (added by LUT Matrix): per-hue chroma, hue and brightness on the RGB ratios, faded out\n");
    f.push_str("   towards neutral. Each table holds (S, H, L) Fourier coefficients a0, a1, b1, a2, b2, a3, b3 for\n");
    f.push_str("   shadows (band 0) and highlights (band 1), blended by the scene level. */\n");
    f.push_str("__DEVICE__ float3 hs_coef(int hs, int band, int i) {\n");
    for (k, s) in shapes.iter().enumerate() {
        if !s.in_bounds() {
            return Err(WriteError::NotFinite("hue shaping (or out of its bounds)", format!("shaping {k}")));
        }
        f.push_str(&format!("  if (hs=={k}) {{\n"));
        for (band, coefs) in s.c.iter().enumerate() {
            f.push_str(&format!("    if (band=={band}) {{\n"));
            for (i, c) in coefs.iter().enumerate() {
                let v = format!("make_float3({}, {}, {})", lit(c[0]), lit(c[1]), lit(c[2]));
                if i + 1 < HUE_SHAPE_NC {
                    f.push_str(&format!("      if (i=={i}) return {v};\n"));
                } else {
                    f.push_str(&format!("      return {v};\n"));
                }
            }
            f.push_str("    }\n");
        }
        f.push_str("  }\n");
    }
    f.push_str("  return make_float3(0.0f, 0.0f, 0.0f);\n}\n\n");
    // Shared head: chroma, harmonics, band blend and the blended functions.
    let head = format!(
        "  float u = rgb.x - rgb.z;\n  float v = rgb.y - (rgb.x + rgb.z)/2.0f;\n  float c2 = u*u + v*v;\n  if (c2 <= 1e-20f) return {{RET}};\n\
         \x20 float c = _sqrtf(c2);\n  float c1 = u/c;\n  float s1 = v/c;\n\
         \x20 float c2h = c1*c1 - s1*s1;\n  float s2h = 2.0f*s1*c1;\n\
         \x20 float c3h = c2h*c1 - s2h*s1;\n  float s3h = s2h*c1 + c2h*s1;\n\
         \x20 float q = _powf(_fmaxf(tsn, 1e-10f)/{}, {});\n  float t = 1.0f - 1.0f/(1.0f + q);\n\
         \x20 float3 k0 = (hs_coef(hs, 0, 0)*(1.0f - t) + hs_coef(hs, 1, 0)*t)*amt;\n\
         \x20 float3 fs = k0*1.0f;\n\
         \x20 fs += ((hs_coef(hs, 0, 1)*(1.0f - t) + hs_coef(hs, 1, 1)*t)*amt)*c1;\n\
         \x20 fs += ((hs_coef(hs, 0, 2)*(1.0f - t) + hs_coef(hs, 1, 2)*t)*amt)*s1;\n\
         \x20 fs += ((hs_coef(hs, 0, 3)*(1.0f - t) + hs_coef(hs, 1, 3)*t)*amt)*c2h;\n\
         \x20 fs += ((hs_coef(hs, 0, 4)*(1.0f - t) + hs_coef(hs, 1, 4)*t)*amt)*s2h;\n\
         \x20 fs += ((hs_coef(hs, 0, 5)*(1.0f - t) + hs_coef(hs, 1, 5)*t)*amt)*c3h;\n\
         \x20 fs += ((hs_coef(hs, 0, 6)*(1.0f - t) + hs_coef(hs, 1, 6)*t)*amt)*s3h;\n\
         \x20 float w = c2/(c2 + {});\n",
        lit(HUE_SHAPE_MID),
        lit(HUE_SHAPE_BLEND_P),
        lit(HUE_SHAPE_C0 * HUE_SHAPE_C0),
    );
    f.push_str("// The shaped RGB ratios.\n__DEVICE__ float3 hue_shape(float3 rgb, float tsn, int hs, float amt) {\n");
    f.push_str(&head.replace("{RET}", "rgb"));
    f.push_str("  float gain = _exp2f(k0.x + w*(fs.x - k0.x));\n  float d = w*fs.y;\n  float cd = _cosf(d);\n  float sd = _sinf(d);\n");
    f.push_str("  float u2 = c*gain*(c1*cd - s1*sd);\n  float v2 = c*gain*(s1*cd + c1*sd);\n");
    f.push_str("  float m = (rgb.x + rgb.y + rgb.z)/3.0f;\n  float g = m + 2.0f*v2/3.0f;\n  float rb = 3.0f*m - g;\n");
    f.push_str("  return make_float3((rb + u2)/2.0f, g, (rb - u2)/2.0f);\n}\n\n");
    f.push_str("// The factor on the tonescale norm.\n__DEVICE__ float hue_shape_lum(float3 rgb, float tsn, int hs, float amt) {\n");
    f.push_str(&head.replace("{RET}", "1.0f"));
    f.push_str("  return _exp2f(w*w*fs.z);\n}\n\n");

    let splines: Vec<(usize, HueSpline)> = shapes.iter().enumerate().filter_map(|(k, s)| s.spline.map(|sp| (k, sp))).collect();
    let layers: Vec<(usize, HueLayers)> = shapes.iter().enumerate().filter_map(|(k, s)| s.layers.map(|l| (k, l))).collect();
    if table_bytes(shapes) > MAX_TABLE_BYTES {
        return Err(WriteError::TooMuchShaping(table_bytes(shapes)));
    }
    if !layers.is_empty() {
        f.push_str(&hue_layer_functions(&layers));
    }
    if !splines.is_empty() {
        f.push_str(&hue_spline_functions(&splines));
    }

    let film_call = "  rgb = vdot(in_to_xyz, rgb);\n  rgb = vdot(matrix_xyz_to_p3d65, rgb);\n";
    if !layers.is_empty() {
        src = replace_once(
            &src,
            film_call,
            &format!("{film_call}\n  // Hue Shaping's film layers (added by LUT Matrix)\n  int hsl = hue_layer_index(hs);\n  if (hsl >= 0) rgb = film_layers(rgb, hsl, _hs_amt);\n"),
            "rendering space conversion",
        )?;
    }
    let poly_call = if layers.is_empty() {
        ""
    } else {
        "    if (hsl >= 0) {\n      float3 hs_p = hue_poly(rgb, tsn, hsl, _hs_amt);\n      rgb = hue_move(rgb, hs_p.x, hs_p.y);\n      hs_l = hs_l*_exp2f(hs_p.z);\n      tsn = hs_tsn*hs_l;\n    }\n"
    };
    let move_fn = if layers.is_empty() && splines.is_empty() { "" } else { HUE_MOVE };
    f.push_str(move_fn);
    let spline_call = if splines.is_empty() {
        ""
    } else {
        "    int hsp = hue_spline_index(hs);\n    if (hsp >= 0) {\n      float3 hs_d = hue_spline(rgb, tsn, hsp, _hs_amt);\n      rgb = hue_move(rgb, hs_d.x, hs_d.y);\n      hs_l = hs_l*_exp2f(hs_d.z);\n      tsn = hs_tsn*hs_l;\n    }\n"
    };
    let at = "/* Tone Tint (added by LUT Matrix)";
    src = replace_once(&src, at, &format!("{f}{at}"), "tone tint functions")?;
    src = replace_once(
        &src,
        "  rgb = sdivf3f(rgb, tsn);\n",
        &format!("  rgb = sdivf3f(rgb, tsn);\n\n  // Hue Shaping (added by LUT Matrix)\n  if (hs >= 0) {{\n    float hs_tsn = tsn;\n    float hs_l = hue_shape_lum(rgb, tsn, hs, _hs_amt);\n    rgb = hue_shape(rgb, tsn, hs, _hs_amt);\n    tsn = hs_tsn*hs_l;\n{poly_call}{spline_call}  }}\n"),
        "rgb ratios",
    )?;
    Ok(src)
}

/// Mirrors `spline::move_ratios`.
const HUE_MOVE: &str = "// RGB ratios with the opponent coordinates moved, the mean kept.
__DEVICE__ float3 hue_move(float3 rgb, float du, float dv) {
  float u = rgb.x - rgb.z + du;
  float v = rgb.y - (rgb.x + rgb.z)/2.0f + dv;
  float m = (rgb.x + rgb.y + rgb.z)/3.0f;
  float g = m + 2.0f*v/3.0f;
  float rb = 3.0f*m - g;
  return make_float3((rb + u)/2.0f, g, (rb - u)/2.0f);
}

";

/// Hue Shaping's film layers and polynomials (mirroring [`crate::film::FilmLayers::apply`]
/// and [`crate::poly::HuePoly::shift`] operation for operation) and their table.
/// `layers`: (Hue Shaping table index, layers).
fn hue_layer_functions(layers: &[(usize, HueLayers)]) -> String {
    let mut f = String::new();
    f.push_str("/* Hue Shaping, film layers and polynomials (added by LUT Matrix). Film layers mix the DaVinci Wide\n");
    f.push_str("   Gamut channels in an asinh scale, as a print film's dyes do, before OpenDRT's own colour work;\n");
    f.push_str("   the polynomials move the shaped ratios and level by hue, saturation and exposure. Neutrals never\n");
    f.push_str("   move, and LUT Matrix proved that no colours change order. HSL_C, per preset: each layer's turning\n");
    f.push_str("   point and six mixing amounts, then the polynomials (level by level; x, y, x2, xy, y2; red-blue,\n   green, log2 level). */\n");
    let c: Vec<String> = layers
        .iter()
        .flat_map(|(_, l)| {
            let film = l.film.a.into_iter().zip(l.film.m).flat_map(|(a, m)| std::iter::once(a).chain(m));
            film.chain(l.poly.c.into_iter().flatten().flatten()).collect::<Vec<_>>()
        })
        .map(lit)
        .collect();
    let rows: Vec<String> = c.chunks(15).map(|c| format!("  {}", c.join(", "))).collect();
    f.push_str(&format!("__CONSTANT__ float HSL_C[{}] = {{\n{}\n}};\n", LAYERS_N * layers.len(), rows.join(",\n")));
    f.push_str(&matrix_define("matrix_p3d65_to_dwg", &P3D65_TO_DWG));
    f.push_str(&matrix_define("matrix_dwg_to_p3d65", &DWG_TO_P3D65));
    f.push_str("\n// Table of a Hue Shaping menu entry (-1: none).\n__DEVICE__ int hue_layer_index(int hs) {\n");
    for (i, (k, _)) in layers.iter().enumerate() {
        f.push_str(&format!("  if (hs=={k}) return {i};\n"));
    }
    f.push_str("  return -1;\n}\n\n");
    f.push_str("// asinh and sinh, by series near 0 where the closed forms lose digits.\n__DEVICE__ float film_asinh(float x) {\n  float u = _fmaxf(x, -x);\n");
    f.push_str(&format!("  if (u < {}) {{\n    float s = x*x;\n", lit(ASINH_SERIES)));
    f.push_str(&format!(
        "    return x*(1.0f + s*({} + s*(0.075f + s*({} + s*{}))));\n  }}\n",
        lit(-0.166_666_67),
        lit(-0.044_642_86),
        lit(0.030_381_944)
    ));
    f.push_str("  float r = _logf(u + _sqrtf(u*u + 1.0f));\n  return x < 0.0f ? -r : r;\n}\n\n");
    f.push_str("__DEVICE__ float film_sinh(float y) {\n  float u = _fmaxf(y, -y);\n");
    f.push_str(&format!("  if (u < {}) {{\n    float s = y*y;\n", lit(SINH_SERIES)));
    f.push_str(&format!("    return y*(1.0f + s*({} + s*({} + s*{})));\n  }}\n", lit(0.166_666_67), lit(0.008_333_334), lit(0.000_198_412_7)));
    f.push_str("  float e = _expf(y);\n  return 0.5f*(e - 1.0f/e);\n}\n\n");
    f.push_str("// One mixed channel back to linear.\n__DEVICE__ float film_back(float v, float a) {\n");
    f.push_str(&format!("  return a*film_sinh(_fminf(_fmaxf(v, {}), {}));\n}}\n\n", lit(-FILM_HOLD), lit(FILM_HOLD)));
    f.push_str("__DEVICE__ float3 film_layers(float3 rgb, int k, float amt) {\n  float3 d = vdot(matrix_p3d65_to_dwg, rgb);\n");
    f.push_str(&format!("  for (int i = 0; i < {FILM_LAYERS}; i++) {{\n    int o = {LAYERS_N}*k + 7*i;\n    float a = HSL_C[o];\n"));
    f.push_str("    float x = film_asinh(d.x/a);\n    float y = film_asinh(d.y/a);\n    float z = film_asinh(d.z/a);\n");
    f.push_str("    d.x = film_back(x + amt*(HSL_C[o + 1]*(y - x) + HSL_C[o + 2]*(z - x)), a);\n");
    f.push_str("    d.y = film_back(y + amt*(HSL_C[o + 3]*(x - y) + HSL_C[o + 4]*(z - y)), a);\n");
    f.push_str("    d.z = film_back(z + amt*(HSL_C[o + 5]*(x - z) + HSL_C[o + 6]*(y - z)), a);\n  }\n  return vdot(matrix_dwg_to_p3d65, d);\n}\n\n");
    f.push_str("// The polynomials' shift (red-blue, green, log2 level).\n__DEVICE__ float3 hue_poly(float3 rgb, float tsn, int k, float amt) {\n");
    f.push_str(&format!("  float x = (rgb.x - rgb.z)/{r};\n  float y = (rgb.y - (rgb.x + rgb.z)/2.0f)/{r};\n", r = lit(POLY_RADIUS)));
    f.push_str("  float q = 1.0f/_sqrtf(1.0f + x*x + y*y);\n  x = x*q;\n  y = y*q;\n");
    f.push_str(&format!("  float z = 5.0f - 4.0f/(1.0f + _powf(_fmaxf(tsn, 1e-10f)/{}, {}));\n", lit(HUE_SHAPE_MID), lit(POLY_P)));
    f.push_str("  int l = z < 2.0f ? 1 : (z < 3.0f ? 2 : (z < 4.0f ? 3 : 4));\n  float t = z - (float)l;\n  float s = 1.0f - t;\n  float w[4];\n");
    f.push_str("  w[0] = s*s*s/6.0f;\n  w[1] = 2.0f/3.0f - t*t + t*t*t/2.0f;\n  w[2] = 2.0f/3.0f - s*s + s*s*s/2.0f;\n  w[3] = t*t*t/6.0f;\n");
    f.push_str("  float xx = x*x;\n  float xy = x*y;\n  float yy = y*y;\n  float3 r = make_float3(0.0f, 0.0f, 0.0f);\n  for (int i = 0; i < 4; i++) {\n");
    f.push_str(&format!("    int o = {LAYERS_N}*k + {} + {}*(l - 1 + i);\n", 7 * FILM_LAYERS, 3 * POLY_TERMS));
    for (j, a) in ["x", "y", "z"].iter().enumerate() {
        let c = |i: usize| if 3 * i + j == 0 { "HSL_C[o]".to_string() } else { format!("HSL_C[o + {}]", 3 * i + j) };
        f.push_str(&format!("    r.{a} += w[i]*({}*x + {}*y + {}*xx + {}*xy + {}*yy);\n", c(0), c(1), c(2), c(3), c(4)));
    }
    f.push_str("  }\n  return r*amt;\n}\n\n");
    f
}

/// Hue Shaping's TPS3D part (mirroring [`HueSpline::shift`]): the shared control points,
/// each preset's weights packed two 15-bit steps to an int, and the evaluation. `splines`:
/// (Hue Shaping table index, spline).
fn hue_spline_functions(splines: &[(usize, HueSpline)]) -> String {
    let n = HUE_SPLINE_N;
    let wrap = |v: Vec<String>, per: usize| v.chunks(per).map(|c| format!("  {}", c.join(", "))).collect::<Vec<_>>().join(",\n");
    let mut f = String::new();
    f.push_str("/* Hue Shaping, TPS3D part (added by LUT Matrix): a thin-plate spline on the shaped ratios (opponent\n");
    f.push_str("   plane and scene level) that moves chroma, hue and brightness; neutrals never move. HSP_C: control\n");
    f.push_str("   points, shared. HSP_P: radius, shift per x, per y, and weight step (red-blue, green, level). HSP_W:\n");
    f.push_str("   weights, two per int. */\n");
    let c = HUE_SPLINE_CENTRES.iter().flatten().map(|v| lit(*v)).collect();
    f.push_str(&format!("__CONSTANT__ float HSP_C[{}] = {{\n{}\n}};\n", 3 * n, wrap(c, 12)));
    let p = splines
        .iter()
        .flat_map(|(_, s)| std::iter::once(s.radius).chain(s.affine[0]).chain(s.affine[1]).chain(s.step))
        .map(lit)
        .collect();
    f.push_str(&format!("__CONSTANT__ float HSP_P[{}] = {{\n{}\n}};\n", 10 * splines.len(), wrap(p, 10)));
    let bias = HUE_SPLINE_STEPS as i32 + 1;
    let w = splines
        .iter()
        .flat_map(|(_, s)| {
            let flat: Vec<i32> = s.w.iter().flatten().map(|v| *v as i32 + bias).collect();
            flat.chunks(2).map(|c| (c[0] | (c[1] << 15)).to_string()).collect::<Vec<_>>()
        })
        .collect();
    f.push_str(&format!("__CONSTANT__ int HSP_W[{}] = {{\n{}\n}};\n\n", 3 * n / 2 * splines.len(), wrap(w, 12)));
    f.push_str("// Spline table of a Hue Shaping table (-1: none).\n__DEVICE__ int hue_spline_index(int hs) {\n");
    for (i, (k, _)) in splines.iter().enumerate() {
        f.push_str(&format!("  if (hs=={k}) return {i};\n"));
    }
    f.push_str("  return -1;\n}\n\n");
    f.push_str("// Weight number i of the spline whose weights start at base.\n__DEVICE__ float hue_spline_w(int base, int i) {\n");
    f.push_str(&format!("  int p = HSP_W[base + i/2];\n  int v = (i%2==0) ? (p & 32767) : (p >> 15);\n  return (float)(v - {bias});\n}}\n\n"));
    f.push_str("// The shift (red-blue, green, log2 level).\n__DEVICE__ float3 hue_spline(float3 rgb, float tsn, int k, float amt) {\n");
    f.push_str("  int o = 10*k;\n  int base = ");
    f.push_str(&format!("{}*k;\n", 3 * n / 2));
    f.push_str("  float x = (rgb.x - rgb.z)/HSP_P[o];\n  float y = (rgb.y - (rgb.x + rgb.z)/2.0f)/HSP_P[o];\n");
    f.push_str(&format!(
        "  float s = {}*_fminf(_fmaxf(_log2f(_fmaxf(tsn, 1e-10f)/{}), {}), {});\n",
        lit(HUE_SPLINE_PER_STOP),
        lit(HUE_SHAPE_MID),
        lit(-HUE_SPLINE_STOPS),
        lit(HUE_SPLINE_STOPS)
    ));
    f.push_str("  float fx = 0.0f;\n  float fy = 0.0f;\n  float fz = 0.0f;\n");
    f.push_str(&format!("  for (int i = 0; i < {n}; i++) {{\n"));
    f.push_str("    float cx = HSP_C[3*i];\n    float cy = HSP_C[3*i + 1];\n    float dx = x - cx;\n    float dy = y - cy;\n    float ds = s - HSP_C[3*i + 2];\n");
    f.push_str(&format!("    float z = ds*ds + {};\n", lit(HUE_SPLINE_E2)));
    f.push_str("    float p = _sqrtf(dx*dx + dy*dy + z) - _sqrtf(cx*cx + cy*cy + z);\n");
    f.push_str("    fx += hue_spline_w(base, 3*i)*p;\n    fy += hue_spline_w(base, 3*i + 1)*p;\n    fz += hue_spline_w(base, 3*i + 2)*p;\n  }\n");
    f.push_str("  float3 r;\n");
    for (k, a) in ["x", "y", "z"].iter().enumerate() {
        f.push_str(&format!("  r.{a} = (HSP_P[o + {}]*x + HSP_P[o + {}]*y + HSP_P[o + {}]*f{a})*amt;\n", 1 + k, 4 + k, 7 + k));
    }
    f.push_str("  return r;\n}\n\n");
    f
}

/// Append [`ADDED_DISPLAY_ENCODINGS`] to the Display Encoding Preset menu, each with a
/// branch after the last stock one setting surround, display gamut and EOTF.
fn add_display_encodings(src: String) -> Result<String, WriteError> {
    let n0 = crate::tables::DISPLAY_ENCODING_PRESET_LABELS.len();
    let mut ids = String::new();
    let mut labels = String::new();
    let mut branches = String::new();
    for (k, (gamut, eotf, surround, label)) in ADDED_DISPLAY_ENCODINGS.iter().enumerate() {
        let i = n0 + k;
        ids.push_str(&format!(", denc{i}"));
        labels.push_str(&format!(", {label}"));
        branches.push_str(&format!(
            "  else if (display_encoding_preset=={i}) {{ // {label} (added by LUT Matrix)\n    tn_su = {surround};\n    display_gamut = {};\n    eotf = {};\n  }}\n",
            gamut.index(),
            eotf.index(),
        ));
    }
    let last_label = crate::tables::DISPLAY_ENCODING_PRESET_LABELS[n0 - 1];
    let mut src = replace_once(&src, "dolbypq}, {",&format!("dolbypq{ids}}}, {{"), "display encoding ids")?;
    src = replace_once(&src, &format!("{last_label}}})"), &format!("{last_label}{labels}}})"), "display encoding labels")?;
    let last = format!("  else if (display_encoding_preset=={}) {{", n0 - 1);
    let b0 = src.find(&last).ok_or(WriteError::Source("last display encoding preset"))?;
    let b1 = src[b0..].find("\n  }\n").ok_or(WriteError::Source("last display encoding preset"))? + b0 + "\n  }\n".len();
    src.insert_str(b1, &branches);
    Ok(src)
}

/// One-line, ASCII, no comment terminators.
fn sanitize_comment(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_ascii() && !c.is_ascii_control() { c } else { ' ' }).collect();
    s.replace("*/", "* /").replace("/*", "/ *").split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(name: &str) -> LutMatchPreset {
        let mut look = LookParams::preset(3).unwrap();
        look.tn_con = 1.234_567_9;
        look.brl_r = -1e-7;
        LutMatchPreset { name: name.into(), look, grey_nits: 7.3, source: "x.cube".into(), tone_tint: None, hue_shape: None }
    }

    #[test]
    fn writes_menu_branches_and_exposure_rule() {
        let d = lut_match_dctl(&[preset("LUT Match {A}, b"), preset("Second")], "").unwrap();
        assert!(d.is_ascii());
        assert!(d.contains("Standard 2, LUT Match A b, Second})"));
        assert!(d.contains("look9, look10}"));
        assert!(d.contains("else if (look_preset==10) { // Second: fitted to x.cube"));
        assert!(d.contains("tn_con = 1.2345679f"));
        assert!(d.contains("brl_r = -1e-7f"));
        assert!(d.contains("lg_scale = 0.73f;"));
        assert!(d.contains("if (tonescale_preset!=0) lg_scale = 1.0f;"));
        // header (2), declaration, lg_nits (comment + code), 2 presets, 2 preset tonescales, the
        // look's own, tonescale rule (comment + code)
        assert_eq!(d.matches("lg_scale").count(), 12);
        // P3-D65 2.6 display encoding appended to the menu, with its branch.
        assert!(d.contains("rec2100hlg, dolbypq, denc9}, {"));
        assert!(d.contains("Dolby - PQ / P3-D65, DCI - 2.6 Power / P3-D65})"));
        assert!(d.contains(
            "  else if (display_encoding_preset==9) { // DCI - 2.6 Power / P3-D65 (added by LUT Matrix)\n    tn_su = 0;\n    display_gamut = 1;\n    eotf = 3;\n  }\n"
        ));
        // Stock presets unchanged: removing the additions gives back the original text.
        assert!(d.contains(&DCTL_SOURCE[DCTL_SOURCE.find("if (look_preset==0)").unwrap()..DCTL_SOURCE.find("  else if (look_preset==8)").unwrap()]));
    }

    #[test]
    fn writes_tone_tint_menu_tables_and_calls() {
        let tint = ToneTint { lg: std::array::from_fn(|j| [0.01 * j as f32, 0.0, -0.02 * j as f32]) };
        let a = LutMatchPreset { tone_tint: Some(tint), ..preset("Warm") };
        let d = lut_match_dctl(&[preset("Plain"), a], "").unwrap();
        // Menu: USE LOOK PRESET, Off, then the tinted presets only.
        assert!(d.contains("DEFINE_UI_PARAMS(_tt, Tone Tint, DCTLUI_COMBO_BOX, 0, {_tt0, _tt1, _tt2}, {USE LOOK PRESET, Off, Warm})"));
        assert!(d.contains("DEFINE_UI_PARAMS(_tt_amt, Tone Tint Amount, DCTLUI_SLIDER_FLOAT, 1.0, 0.0, 1.0, 0.01)"));
        // Only the tinted preset sets its table; the plain one keeps tt = -1.
        assert_eq!(d.matches("    tt = 0, tt_own = 0;").count(), 1);
        assert!(d.contains("lg_scale = 0.73f;\n    tt = 0, tt_own = 0;\n  }\n"));
        assert!(d.contains("  int tt = -1;"));
        assert!(d.contains("  if (_tt==1) tt = -1;\n  else if (_tt>=2) tt = _tt - 2;\n"));
        assert!(d.contains("    if (i==1) return make_float3(0.01f, 0.0f, -0.02f);"));
        assert!(d.contains("    return make_float3(0.089999996f, 0.0f, -0.17999999f);"));
        // Applied in display_gamut_whitepoint after the creative white, normalised after it.
        assert!(d.contains("int display_gamut, int cwp, int tt, float tt_amt, float tt_level) {"));
        assert!(d.contains("  if (tt >= 0) rgb = tone_tint(rgb, tt_level, tt, tt_amt);"));
        assert!(d.contains("  if (tt >= 0) rgb *= tone_tint_norm(tt_level, tt, tt_amt, display_gamut);"));
        assert_eq!(d.matches("cwp, tt, _tt_amt, tt_foreign ? ").count(), 2, "both calls");
        // Without tinted presets the menu has just USE LOOK PRESET and Off.
        let d = lut_match_dctl(&[preset("Plain")], "").unwrap();
        assert!(d.contains("{_tt0, _tt1}, {USE LOOK PRESET, Off})"));
    }

    #[test]
    fn writes_each_presets_tonescale_in_the_tonescale_menu() {
        let d = lut_match_dctl(&[preset("First"), preset("Second")], "").unwrap();
        assert!(d.contains("tsprst13, tsprst14, tsprst15}, {USE LOOK PRESET, Low Contrast,"));
        assert!(d.contains("DaGrinchi ToneGroan, First, Second})"));
        let b = d.find("  else if (tonescale_preset==14) { // First: the LUT Match preset's tonescale and grey\n").expect("branch");
        // After the stock tonescales and after the stock-tonescale reset of lg_scale.
        assert!(b > d.find("  else if (tonescale_preset==13)").unwrap());
        assert!(b > d.find("  if (tonescale_preset!=0) lg_scale = 1.0f;").unwrap());
        let branch = &d[b..b + d[b..].find("\n  }\n").unwrap()];
        assert!(branch.contains("tn_con = ") && branch.contains("tn_lcon_enable = ") && branch.contains("lg_scale = 0.73f;"), "{branch}");
        assert!(!branch.contains("rs_sa"), "tonescale fields only");
    }

    #[test]
    fn writes_spline_tables_and_limits_their_number() {
        let mut w = [[0.0; 3]; HUE_SPLINE_N];
        w[0] = [0.5, -0.25, 0.1];
        w[127] = [-0.5, 0.25, 0.1];
        let sp = HueSpline::new(1.2, [[0.1, 0.0, 0.0], [0.0, 0.1, 0.0]], &w);
        let with = |n: &str| LutMatchPreset { hue_shape: Some(HueShape { spline: Some(sp), ..HueShape::default() }), ..preset(n) };
        let curves = LutMatchPreset { hue_shape: Some(HueShape::default()), ..preset("Curves") };
        let d = lut_match_dctl(&[curves.clone(), with("Spline")], "").unwrap();
        assert!(d.contains("__CONSTANT__ int HSP_W[192] = {"));
        assert!(d.contains("  if (hs==1) return 0;\n  return -1;"), "the second Hue Shaping table has the first spline");
        assert!(!lut_match_dctl(&[curves], "").unwrap().contains("HSP_"), "no tables without a spline");
        // Constant memory: shared points + per preset 10 floats and 192 ints, under 64 KB.
        let many: Vec<_> = (0..74).map(|i| with(&format!("P{i}"))).collect();
        assert!(lut_match_dctl(&many[..73], "").is_ok());
        assert!(matches!(lut_match_dctl(&many, ""), Err(WriteError::TooMuchShaping(61_328))));
        // Film layers and polynomials share the room.
        let layers = LutMatchPreset { hue_shape: Some(HueShape { layers: Some(HueLayers::default()), ..HueShape::default() }), ..preset("L") };
        let mut many = many;
        many[73] = layers.clone();
        assert!(lut_match_dctl(&many, "").is_ok());
        many.push(layers);
        assert!(matches!(lut_match_dctl(&many, ""), Err(WriteError::TooMuchShaping(61_472))));
    }

    fn table_bytes_of(p: &[LutMatchPreset]) -> usize {
        table_bytes(&p.iter().filter_map(|p| p.hue_shape).collect::<Vec<_>>())
    }

    #[test]
    fn writes_film_layers_and_polynomials() {
        let mut l = HueLayers::default();
        l.film.m[0][0] = 0.25;
        l.poly.c[6][4] = [0.1, 0.0, -0.05];
        let with = |l| LutMatchPreset { hue_shape: Some(HueShape { layers: Some(l), ..HueShape::default() }), ..preset("Layers") };
        let curves = LutMatchPreset { hue_shape: Some(HueShape::default()), ..preset("Curves") };
        let d = lut_match_dctl(&[curves.clone(), with(l)], "").unwrap();
        assert!(d.contains("__CONSTANT__ float HSL_C[119] = {\n  0.045f, 0.25f, 0.0f,"));
        assert!(d.contains("0.1f, 0.0f, -0.05f\n};"));
        assert!(d.contains("  if (hs==1) return 0;\n  return -1;"), "the second Hue Shaping table has the first layers");
        assert!(d.find("rgb = film_layers(rgb, hsl, _hs_amt);").unwrap() < d.find("Rendering Space:").unwrap_or(usize::MAX));
        assert!(!lut_match_dctl(&[curves], "").unwrap().contains("HSL_"), "no tables without layers");
        assert_eq!(table_bytes_of(&[with(l)]), 476);
        // Folding polynomials and film layers are refused.
        let mut bad = l;
        bad.poly.c = [[[-3.0; 3]; POLY_TERMS]; POLY_LEVELS];
        assert!(matches!(lut_match_dctl(&[with(bad)], ""), Err(WriteError::Folds(n, Unproven::Fold { .. })) if n == "Layers"));
        let mut bad = l;
        bad.film.m[1] = [0.9, 0.0, 0.9, 0.0, 0.0, 0.0];
        assert!(lut_match_dctl(&[with(bad)], "").is_err());
    }

    #[test]
    fn writes_hue_shape_menu_tables_and_call() {
        let mut hs = HueShape::default();
        hs.c[1][6] = [0.05, -0.02, 0.01];
        let a = LutMatchPreset { hue_shape: Some(hs), ..preset("Shaped") };
        let d = lut_match_dctl(&[preset("Plain"), a], "").unwrap();
        assert!(d.contains("DEFINE_UI_PARAMS(_hs, Hue Shaping, DCTLUI_COMBO_BOX, 0, {_hs0, _hs1}, {USE LOOK PRESET, Off})"));
        assert!(d.contains("DEFINE_UI_PARAMS(_hs_amt, Hue Shaping Amount, DCTLUI_SLIDER_FLOAT, 1.0, 0.0, 1.0, 0.01)"));
        assert_eq!(d.matches("    hs = 0;").count(), 1);
        assert!(d.contains("  int hs = -1;"));
        assert!(d.contains("  if (_hs==1) hs = -1;\n"));
        assert!(d.contains("      return make_float3(0.05f, -0.02f, 0.01f);"));
        assert!(d.contains("  rgb = sdivf3f(rgb, tsn);\n\n  // Hue Shaping (added by LUT Matrix)\n  if (hs >= 0) {"));
        assert!(d.contains("__DEVICE__ float3 hue_shape(float3 rgb, float tsn, int hs, float amt) {"));
        assert!(d.contains("__DEVICE__ float hue_shape_lum(float3 rgb, float tsn, int hs, float amt) {"));
        // A shaping outside its bounds (where the no-fold guarantee ends) is refused.
        hs.c[0][1][0] = 1.0;
        assert!(lut_match_dctl(&[LutMatchPreset { hue_shape: Some(hs), ..preset("Bad") }], "").is_err());
    }

    #[test]
    fn literals_round_trip() {
        for v in [1.0f32, 0.1, 1.234_567_9, -3e-9, 6.0e-1, 24.999_998] {
            let s = lit(v);
            assert_eq!(s.trim_end_matches('f').parse::<f32>().unwrap(), v);
        }
    }

    #[test]
    fn rejects_empty_names() {
        assert!(lut_match_dctl(&[preset("{},")], "").is_err());
    }
}
