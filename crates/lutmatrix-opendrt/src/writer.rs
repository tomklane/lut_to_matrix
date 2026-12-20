//! Write a copy of the bundled OpenDRT DCTL with extra "LUT Match" look presets.
//!
//! Each preset sets every look parameter, plus its own middle-gray level as part of its
//! tonescale: `lg_scale` multiplies the Display Grey Luminance slider, but only with
//! Tonescale Preset = USE LOOK PRESET. With any stock tonescale preset `lg_scale` is 1,
//! so every look shares the slider's exposure (user decision, DECISIONS.md D24).
//! A preset can carry a Tone Tint (DECISIONS.md D50): the written DCTL gets a Tone Tint
//! menu (USE LOOK PRESET, Off, then every preset's tint) and a Tone Tint Amount slider,
//! applied right after Creative White. The stock presets are untouched.

use crate::params::{Config, Kind, LookParams, Presets, ToneTint, ADDED_DISPLAY_ENCODINGS, TONE_TINT_LO, TONE_TINT_POINTS};
use crate::transform::{MATRIX_BRADFORD, MATRIX_BRADFORD_INV};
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
}

impl LutMatchPreset {
    /// `lg_scale` as the DCTL computes it: the literal written for `grey_nits / 10`.
    pub fn lg_scale(&self) -> f32 {
        self.grey_nits / 10.0
    }

    /// The OpenDRT configuration Resolve runs for this preset with the other menus set
    /// as in `p` (its `look` is ignored) and the Display Grey Luminance slider at
    /// `grey_slider`.
    /// Tone Tint menu at USE LOOK PRESET, Amount 1.
    pub fn config(&self, p: &Presets, grey_slider: f32) -> Option<Config> {
        let mut cfg = Config::from_look(self.look, p)?;
        cfg.grey_nits = grey_slider;
        cfg.grey_scale = if p.tonescale == 0 { self.lg_scale() } else { 1.0 };
        cfg.tone_tint = self.tone_tint;
        Some(cfg)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("preset name '{0}' is empty after removing characters a DCTL menu cannot show")]
    BadName(String),
    #[error("the bundled DCTL no longer has the expected text: {0}")]
    Source(&'static str),
    #[error("{0} is not finite in preset '{1}'")]
    NotFinite(&'static str, String),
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
fn lit(v: f32) -> String {
    let s = format!("{v:?}"); // shortest round-trip: "1.0", "0.1", "1e-10"
    format!("{s}f")
}

fn replace_once(src: &str, from: &str, to: &str, what: &'static str) -> Result<String, WriteError> {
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
    let cwp_lm_ui = "\nDEFINE_UI_PARAMS(_cwp_lm, Creative White Limit, DCTLUI_SLIDER_FLOAT, 0.25, 0.0, 1.0, 0.0)\n";
    src = replace_once(
        &src,
        cwp_lm_ui,
        &format!(
            "{cwp_lm_ui}DEFINE_UI_PARAMS(_tt, Tone Tint, DCTLUI_COMBO_BOX, 0, {{{tt_ids}}}, {{{tt_names}}})\nDEFINE_UI_PARAMS(_tt_amt, Tone Tint Amount, DCTLUI_SLIDER_FLOAT, 1.0, 0.0, 1.0, 0.01)\n"
        ),
        "creative white limit control",
    )?;
    src = replace_once(
        &src,
        "  else if (_cwp==6) cwp = 5; // D50\n",
        "  else if (_cwp==6) cwp = 5; // D50\n\n  /*----------- TONE TINT (added by LUT Matrix) -----------------*/\n  // USE LOOK PRESET keeps the look preset's tint (none for the stock looks).\n  if (_tt==1) tt = -1;\n  else if (_tt>=2) tt = _tt - 2;\n",
        "creative white presets",
    )?;
    src = add_tone_tint_functions(src, &presets.iter().filter_map(|p| p.tone_tint).collect::<Vec<_>>())?;

    // Modification notice (GPLv3 §5a).
    let note = sanitize_comment(note);
    src = replace_once(
        &src,
        "  License: GPLv3\n  -------------------------------------------------*/",
        &format!(
            "  License: GPLv3\n  -------------------------------------------------\n\n  MODIFIED by LUT Matrix {} (https://github.com/tomklane/lut_to_matrix): added\n  'LUT Match' look presets fitted to specific LUTs, a per-preset Display Grey\n  Luminance scale (lg_scale), applied only with Tonescale Preset = USE LOOK PRESET,\n  a Tone Tint (a level-dependent white balance after Creative White, with its own\n  menu and amount) and a 'DCI - 2.6 Power / P3-D65' Display Encoding Preset.\n  Original presets unchanged. Distributed under GPLv3.{}\n  -------------------------------------------------*/",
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
        "\n  float lg_scale = 1.0f; // per-preset Display Grey Luminance scale (LUT Match presets)\n  int tt = -1; // Tone Tint table (-1: none)",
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
        let tt = match tinted.iter().position(|&k| k == i) {
            Some(k) => format!("\n    tt = {k};"),
            None => String::new(),
        };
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

    // Stock tonescale presets revert to the slider's exposure.
    let ts = "  // if (tonescale_preset==0) // Do nothing and use tonescale settings from the look preset\n";
    src = replace_once(
        &src,
        ts,
        &format!("{ts}  // LUT Match presets carry their own grey (lg_scale) as part of their tonescale; a stock\n  // tonescale preset reverts exposure to the Display Grey Luminance slider for every look.\n  if (tonescale_preset!=0) lg_scale = 1.0f;\n"),
        "tonescale presets",
    )?;
    src = replace_once(&src, "const float ts_y0 = tn_Lg/100.0f*", "const float ts_y0 = tn_Lg*lg_scale/100.0f*", "ts_y0")?;
    src = replace_once(
        &src,
        "_powf((tn_Lg/100.0f), -1.0f/tn_con)",
        "_powf((tn_Lg*lg_scale/100.0f), -1.0f/tn_con)",
        "s_Lp100",
    )?;
    debug_assert!(src.is_ascii());
    Ok(src)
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
        &format!("{f}__DEVICE__ float3 display_gamut_whitepoint(float3 rgb, float tsn, float cwp_lm, int display_gamut, int cwp, int tt, float tt_amt) {{"),
        "display_gamut_whitepoint",
    )?;
    src = replace_once(
        &src,
        "  rgb = rgb*cwp_f + cwp_neutral*(1.0f - cwp_f);\n",
        "  rgb = rgb*cwp_f + cwp_neutral*(1.0f - cwp_f);\n\n  // Tone Tint (added by LUT Matrix)\n  if (tt >= 0) rgb = tone_tint(rgb, tsn, tt, tt_amt);\n",
        "creative white mix",
    )?;
    src = replace_once(
        &src,
        "  rgb *= cwp_norm*cwp_f + 1.0f - cwp_f;\n",
        "  rgb *= cwp_norm*cwp_f + 1.0f - cwp_f;\n  if (tt >= 0) rgb *= tone_tint_norm(tsn, tt, tt_amt, display_gamut);\n",
        "creative white normalisation",
    )?;
    src = replace_once(
        &src,
        "rgb = display_gamut_whitepoint(rgb, tsn_const, cwp_lm, display_gamut, cwp);",
        "rgb = display_gamut_whitepoint(rgb, tsn_const, cwp_lm, display_gamut, cwp, tt, _tt_amt);",
        "display_gamut_whitepoint call",
    )?;
    replace_once(
        &src,
        "crv_rgb = display_gamut_whitepoint(crv_rgb, crv_tsn_const, cwp_lm, display_gamut, cwp);",
        "crv_rgb = display_gamut_whitepoint(crv_rgb, crv_tsn_const, cwp_lm, display_gamut, cwp, tt, _tt_amt);",
        "tonescale overlay call",
    )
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
        LutMatchPreset { name: name.into(), look, grey_nits: 7.3, source: "x.cube".into(), tone_tint: None }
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
        // header, declaration, 2 presets, tonescale rule (comment + code), ts_y0, s_Lp100
        assert_eq!(d.matches("lg_scale").count(), 8);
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
        assert_eq!(d.matches("    tt = 0;").count(), 1);
        assert!(d.contains("lg_scale = 0.73f;\n    tt = 0;\n  }\n"));
        assert!(d.contains("  int tt = -1;"));
        assert!(d.contains("  if (_tt==1) tt = -1;\n  else if (_tt>=2) tt = _tt - 2;\n"));
        assert!(d.contains("    if (i==1) return make_float3(0.01f, 0.0f, -0.02f);"));
        assert!(d.contains("    return make_float3(0.089999996f, 0.0f, -0.17999999f);"));
        // Applied in display_gamut_whitepoint after the creative white, normalised after it.
        assert!(d.contains("int display_gamut, int cwp, int tt, float tt_amt) {"));
        assert!(d.contains("  if (tt >= 0) rgb = tone_tint(rgb, tsn, tt, tt_amt);"));
        assert!(d.contains("  if (tt >= 0) rgb *= tone_tint_norm(tsn, tt, tt_amt, display_gamut);"));
        assert_eq!(d.matches("cwp, tt, _tt_amt);").count(), 2, "both calls");
        // Without tinted presets the menu has just USE LOOK PRESET and Off.
        let d = lut_match_dctl(&[preset("Plain")], "").unwrap();
        assert!(d.contains("{_tt0, _tt1}, {USE LOOK PRESET, Off})"));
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
