//! The tonescale swap in the written DCTL, mirroring [`crate::swap`] operation for operation
//! (DECISIONS.md D72).

use crate::params::ToneParams;
use crate::writer::{lit, replace_once, LutMatchPreset, WriteError};

/// Variables, with the others the writer adds.
pub(crate) const DECLARATIONS: &str = "
  int tt_own = -1; // the look preset's own tint
  // Tonescale swap (added by LUT Matrix): the tonescale to show, when it isn't the look's own
  int sw = 0, sw_hcon_enable = 0, sw_lcon_enable = 0;
  float sw_con = 1.0f, sw_sh = 0.5f, sw_toe = 0.0f, sw_off = 0.0f, sw_hcon = 0.0f, sw_hcon_pv = 0.0f, sw_hcon_st = 0.0f, sw_lcon = 0.0f, sw_lcon_w = 0.0f, sw_lg = 10.0f;
  float lg_nits = tn_Lg; // Display Grey Luminance times lg_scale";

/// Before the Tonescale Preset menu: the look's own tonescale and gray.
pub(crate) const LOOK_TONESCALE: &str = "  // The look's own tonescale (added by LUT Matrix)
  const int lk_hcon_enable = tn_hcon_enable;
  const int lk_lcon_enable = tn_lcon_enable;
  const float lk_con = tn_con, lk_sh = tn_sh, lk_toe = tn_toe, lk_off = tn_off, lk_hcon = tn_hcon, lk_hcon_pv = tn_hcon_pv, lk_hcon_st = tn_hcon_st, lk_lcon = tn_lcon, lk_lcon_w = tn_lcon_w, lk_lg = lg_scale;

";

/// After the Tonescale Preset menu: a LUT Match look (menu index `looks` and up) goes back to
/// its own tonescale, and the chosen one is kept for the swap. Presets' tonescales start at
/// menu index `tones`; a look with its own is not swapped.
pub(crate) fn setup(looks: usize, tones: usize) -> String {
    format!(
        "
  /*----------- TONESCALE SWAP (added by LUT Matrix) -----------*/
  // OpenDRT's colour follows its tonescale, so a LUT Match look always runs with the one it was
  // fitted with. Another one (or another Display Grey Luminance) moves each pixel to the exposure
  // where the look's own gives the brightness that one gives here: only the brightness changes.
  lg_nits = tn_Lg*lg_scale;
  if (look_preset >= {looks} && ((tonescale_preset != 0 && tonescale_preset - {tones} != look_preset - {looks}) || tn_Lg != 10.0f)) {{
    sw = 1;
    sw_con = tn_con, sw_sh = tn_sh, sw_toe = tn_toe, sw_off = tn_off, sw_hcon_enable = tn_hcon_enable, sw_hcon = tn_hcon, sw_hcon_pv = tn_hcon_pv, sw_hcon_st = tn_hcon_st, sw_lcon_enable = tn_lcon_enable, sw_lcon = tn_lcon, sw_lcon_w = tn_lcon_w, sw_lg = lg_nits;
    tn_con = lk_con, tn_sh = lk_sh, tn_toe = lk_toe, tn_off = lk_off, tn_hcon_enable = lk_hcon_enable, tn_hcon = lk_hcon, tn_hcon_pv = lk_hcon_pv, tn_hcon_st = lk_hcon_st, tn_lcon_enable = lk_lcon_enable, tn_lcon = lk_lcon, tn_lcon_w = lk_lcon_w, lg_nits = 10.0f*lk_lg;
  }}
"
    )
}

/// The functions, and the calls before and after the look. `tinted`: the presets with a Tone
/// Tint, in that menu's order.
pub(crate) fn add(src: String, tinted: &[&LutMatchPreset]) -> Result<String, WriteError> {
    let mut f = String::from(FUNCTIONS);
    f.push_str("// The tonescale a tint was fitted with: (contrast, shoulder, toe), then (offset, gray in nits).\n__DEVICE__ float3 tint_tone(int tt, int i) {\n");
    for (k, p) in tinted.iter().enumerate() {
        let t = ToneParams::from_look(&p.look);
        f.push_str(&format!(
            "  if (tt=={k}) {{\n    if (i==0) return make_float3({}, {}, {});\n    return make_float3({}, {}, 0.0f);\n  }}\n",
            lit(t.tn_con),
            lit(t.tn_sh),
            lit(t.tn_toe),
            lit(t.tn_off),
            lit(10.0 * p.lg_scale())
        ));
    }
    f.push_str("  if (i==0) return make_float3(1.66f, 0.5f, 0.003f);\n  return make_float3(0.005f, 10.0f, 0.0f);\n}\n\n");
    f.push_str(TINT_LEVEL);
    let at = "/* Tone Tint (added by LUT Matrix)";
    let mut src = replace_once(&src, at, &format!("{f}{at}"), "tone tint functions")?;
    let convert = "  rgb = vdot(in_to_xyz, rgb);\n  rgb = vdot(matrix_xyz_to_p3d65, rgb);\n";
    src = replace_once(&src, convert, &format!("{convert}{CALL}"), "rendering space conversion")?;
    src = replace_once(
        &src,
        "  tsn *= ts_dsc; // scale for display encoding\n",
        "  tsn *= ts_dsc; // scale for display encoding\n  tsn *= sw_m; // tonescale swap\n",
        "display scale",
    )?;
    replace_once(
        &src,
        "    crv_tsn *= ts_dsc;\n",
        "    crv_shown = crv_tsn;\n    crv_tsn *= ts_dsc;\n    crv_tsn *= crv_m; // tonescale swap\n",
        "overlay display scale",
    )
}

/// The level argument of a `display_gamut_whitepoint` call: `own` for the look's own tint, else
/// where the tint's tonescale shows `shown`.
pub(crate) fn tint_level_arg(shown: &str, own: &str) -> String {
    format!("tt_foreign ? tint_level({shown}, tt, tn_Lp, tn_gb, tn_su) : {own}")
}

const FUNCTIONS: &str = "/* Tonescale swap (added by LUT Matrix) */
// A tonescale's constants (s, p, m2), as in the Tonescale Constraint Calculations.
__DEVICE__ float3 ts_constants(float con, float sh, float toe, float off, float lg, float Lp, float gb, int su) {
  float y1 = Lp/100.0f;
  float x1 = _powf(2.0f, 6.0f*sh + 4.0f);
  float x0 = 0.18f + off;
  float y0 = lg/100.0f*(1.0f + gb*_log2f(y1));
  float s0 = compress_toe_quadratic(y0, toe, 1);
  float s10 = x0*(_powf(s0, -1.0f/con) - 1.0f);
  float m1 = y1/_powf(x1/(x1 + s10), con);
  float m2 = compress_toe_quadratic(m1, toe, 1);
  return make_float3(x0*(_powf(s0/m2, -1.0f/con) - 1.0f), con/(1.0f + (float)su*0.05f), m2);
}

// What a level r (1 = the peak) is divided by to stay under the peak.
__DEVICE__ float ts_soft_peak(float r) {
  float q = _fminf(_fmaxf(r, 0.0f), 4.0f);
  q = q*q;
  q = q*q;
  q = q*q;
  q = q*q;
  q = q*q;
  return _powf(1.0f + q, 0.03125f);
}

// The scene level before the hyperbolic compression that shows y.
__DEVICE__ float ts_bent(float y, float3 c, float toe) {
  float a = compress_toe_quadratic(_fmaxf(y, 0.0f), toe, 1)/c.z;
  float q = _fminf(_powf(a, 1.0f/c.y), 0.999999f);
  return c.x*q/(1.0f - q);
}

// The displayed level of a gray at scene level x (offset included).
__DEVICE__ float ts_forward(float x, float3 c, float toe, float off, int hcon_enable, float hcon, float hcon_pv, float hcon_st, int lcon_enable, float lcon, float lcon_w) {
  if (lcon_enable) {
    float m = _powf(2.0f, -lcon);
    float w = lcon_w/4.0f;
    w *= w;
    x = x*(compress_toe_cubic(0.18f + off, m, w, 1)/(0.18f + off));
    x = compress_toe_cubic(x, m, w, 0);
  }
  if (hcon_enable) x = contrast_high(x, _powf(2.0f, hcon), hcon_pv, hcon_st, 0);
  return compress_toe_quadratic(compress_hyperbolic_power(x, c.x, c.y)*c.z, toe, 0);
}

// The same backwards, for a displayed level y under the peak.
__DEVICE__ float ts_inverse(float y, float3 c, float toe, float off, int hcon_enable, float hcon, float hcon_pv, float hcon_st, int lcon_enable, float lcon, float lcon_w) {
  float x = ts_bent(y, c, toe);
  if (hcon_enable) x = contrast_high(x, _powf(2.0f, hcon), hcon_pv, hcon_st, 1);
  if (lcon_enable) {
    float m = _powf(2.0f, -lcon);
    float w = lcon_w/4.0f;
    w *= w;
    if (m != 1.0f) {
      // The closed form, then two Newton steps for the digits it loses in the shadows
      float z = compress_toe_cubic(x, m, w, 1);
      float z2 = z*z;
      float d = z2 + w;
      z = z - (z*(z2 + m*w)/d - x)*d*d/(z2*z2 + (3.0f*w - m*w)*z2 + m*w*w);
      z2 = z*z;
      d = z2 + w;
      x = z - (z*(z2 + m*w)/d - x)*d*d/(z2*z2 + (3.0f*w - m*w)*z2 + m*w*w);
    }
    x = x/(compress_toe_cubic(0.18f + off, m, w, 1)/(0.18f + off));
  }
  return x;
}

";

const TINT_LEVEL: &str = "// The level a tint works on, where the tonescale it was fitted with shows y.
__DEVICE__ float tint_level(float y, int tt, float Lp, float gb, int su) {
  float3 a = tint_tone(tt, 0);
  float3 b = tint_tone(tt, 1);
  float3 c = ts_constants(a.x, a.y, a.z, b.x, b.y, Lp, gb, su);
  float s = (0.18f + b.x)*(_powf(b.y/100.0f, -1.0f/a.x) - 1.0f);
  return compress_hyperbolic_power(ts_bent(y/ts_soft_peak(y/(Lp/100.0f)), c, a.z), s, c.y);
}

";

const CALL: &str = "
  // Tonescale swap (added by LUT Matrix)
  const int tt_foreign = (tt >= 0 && tt != tt_own) ? 1 : 0;
  float sw_m = 1.0f;
  float crv_m = 1.0f;
  float crv_shown = 0.0f;
  if (sw == 1) {
    float3 sw_c = ts_constants(sw_con, sw_sh, sw_toe, sw_off, sw_lg, tn_Lp, tn_gb, tn_su);
    float3 lk_c = make_float3(ts_s, ts_p, ts_m2);
    float sw_l = (rgb.x*0.25f + rgb.y*0.2f + rgb.z*0.55f)*0.35f;
    float3 sw_d = make_float3(sw_l + rgb.x*(1.0f - 0.35f), sw_l + rgb.y*(1.0f - 0.35f), sw_l + rgb.z*(1.0f - 0.35f));
    float sw_n = _fmaxf(hypotf3(sw_d)/SQRT3, 1e-10f);
    float sw_y = ts_forward(sw_n + sw_off, sw_c, sw_toe, sw_off, sw_hcon_enable, sw_hcon, sw_hcon_pv, sw_hcon_st, sw_lcon_enable, sw_lcon, sw_lcon_w);
    sw_m = ts_soft_peak(sw_y/ts_y1);
    // Over black: neutral light to the look's offset, the rest the pixel's colour
    const float sw_q0 = ts_inverse(ts_forward(sw_off, sw_c, sw_toe, sw_off, sw_hcon_enable, sw_hcon, sw_hcon_pv, sw_hcon_st, sw_lcon_enable, sw_lcon, sw_lcon_w), lk_c, tn_toe, tn_off, tn_hcon_enable, tn_hcon, tn_hcon_pv, tn_hcon_st, tn_lcon_enable, tn_lcon, tn_lcon_w);
    const float sw_gap = tn_off - sw_q0;
    float sw_z = _fmaxf(ts_inverse(sw_y/sw_m, lk_c, tn_toe, tn_off, tn_hcon_enable, tn_hcon, tn_hcon_pv, tn_hcon_st, tn_lcon_enable, tn_lcon, tn_lcon_w) - sw_q0, 0.0f);
    float sw_o = 0.0f;
    if (sw_gap > 0.0f) sw_o = sw_gap*sw_z/_sqrtf(sw_z*sw_z + sw_gap*sw_gap);
    else if (sw_gap < 0.0f) sw_o = sw_gap*(1.0f - _expf(0.1f*sw_z/sw_gap));
    float sw_g = (sw_z - sw_o)/sw_n;
    float sw_add = sw_q0 + sw_o - tn_off;
    rgb = make_float3(rgb.x*sw_g + sw_add, rgb.y*sw_g + sw_add, rgb.z*sw_g + sw_add);
    if (crv_enable == 1) {
      float crv_y = ts_forward(crv_tsn + sw_off, sw_c, sw_toe, sw_off, sw_hcon_enable, sw_hcon, sw_hcon_pv, sw_hcon_st, sw_lcon_enable, sw_lcon, sw_lcon_w);
      crv_m = ts_soft_peak(crv_y/ts_y1);
      crv_tsn = ts_inverse(crv_y/crv_m, lk_c, tn_toe, tn_off, tn_hcon_enable, tn_hcon, tn_hcon_pv, tn_hcon_st, tn_lcon_enable, tn_lcon, tn_lcon_w) - tn_off;
    }
  }
";
