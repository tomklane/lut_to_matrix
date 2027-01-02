# Decisions

Colour-science and architecture choices, with reasons. Newest at the bottom.
Each entry: what, why, alternatives considered, and whether it is a user setting.

## D1 — GUI framework: Tauri v2 + Svelte 5 + TypeScript
- **Why:** one web frontend can follow Apple's HIG closely on both macOS and Windows
  (system font stack, segmented controls, pop-up menus, `prefers-color-scheme`), with
  native file drag-and-drop, small bundles, and WebView2 already present on Windows 10/11.
- **Alternatives:** egui / iced (immediate/retained Rust UIs that can't credibly look
  HIG-native), Slint (possible, but every control custom-built), SwiftUI + WinUI (two UIs).

## D2 — Repository workflow
- GitHub (`tomklane/lut_to_matrix`) is the source of truth; work happens in a cloud
  workspace and a snapshot is copied to the user's Dropbox folder after each stage.
- **Why:** a live `.git` inside Dropbox risks sync corruption; CI needs GitHub anyway.

## D3 — Numeric precision
- All colour math and fitting in `f64`. DCTL constants are written with 10 significant
  decimals, more than float32 can hold, so the DCTL rounds once at compile time.

## D4 — Signal range
- LUT input/output are assumed **full-range** (data levels), as Resolve applies `.cube`
  files. A legal-range override is available per LUT (setting).
- Camera curves are implemented to output full-range normalised code values. Where a
  manufacturer publishes the curve in legal-range terms (e.g. Canon "IRE"), the
  conversion is done explicitly and noted at the curve.

## D5 — Middle-gray anchor: user-selectable (A or B)
- **A (default):** sample at scene-linear 0.18 (setting). The display middle-gray setting
  is used to report where the LUT places 18% gray relative to it (in stops).
- **B:** solve for the scene exposure that the LUT maps to the display middle-gray
  setting, and sample there.
- In both modes the fitted matrix is normalised so neutral gray has unity gain, because
  it runs on scene-referred DWG footage.

## D6 — ACES (AP1) white
- AP1 uses the ACES white (≈D60). Input XYZ is chromatically adapted to D65 (Bradford)
  so "neutral in" is always D65, matching Resolve's colour space transform behaviour.
  Option to use unadapted XYZ.

## D7 — Default display middle gray
- **PQ:** 26 cd/m² — ITU-R BT.2408-8 (11/2024) §2.2 Table 1, "Grey Card (18%)", 38% PQ.
  (HDR Reference White 203 cd/m², 58% PQ.)
- **SDR gamma:** no ITU value exists. Default = 26/203 of SDR peak ≈ 12.81% (12.8 cd/m²
  at 100 nits; code ≈ 0.393 / 0.425 / 0.453 at gamma 2.2 / 2.4 / 2.6). Same placement
  relative to reference white as BT.2408. A convention, so it is a setting.
- SDR outputs carry a nominal peak (default 100 cd/m²) so all display-linear values
  are in cd/m².

## D8 — RGB↔XYZ matrices derived from primaries
- Every gamut's NPM is computed in f64 from its published xy primaries and white
  (SMPTE RP 177), not copied from rounded published matrices. Tests confirm the derived
  matrices agree with every manufacturer-published matrix to its printed precision
  (DWG to 8 decimals per the BMD document; AWG4 to 10 decimals).

## D9 — Manufacturer constants kept verbatim, including their small gaps
- Panasonic V-Log's decode breakpoint (0.181) is a rounding of the encode breakpoint
  (0.1809997); Fujifilm's F-Log/F-Log2 decode breakpoints don't meet the encode
  breakpoints exactly (~1e-5 overlap in deep shadow). We use the published values as
  printed; tests allow exactly these gaps at the breakpoints. Effect on fitting: nil
  (samples sit around middle gray).

## D10 — Camera curve variants
- ARRI LogC3: SUP 3.x, "linear scene exposure factor" parameter table (EI 160–1600);
  EI is a setting (default 800).
- Canon Log 2/3: v1.2 ("Full %") formulas, which output full-range code values directly.
- RED Log3G10: v3 (with linear segment below −0.01), the current IPP2 definition.
- Fujifilm F-Gamut = BT.2020 primaries (F-Log data sheet Ver.1.1).
- Blackmagic WG Gen 5 uses BMD's own white (0.3127170, 0.3290312), adapted to D65 like ACES.

## D11 — LUT application
- Inputs outside a LUT's domain are clamped (as Resolve does), but the sampler checks
  `Lut::in_domain` first and skips such samples rather than measuring clamped output.
- Tetrahedral interpolation is the default (Resolve's default; exact on the neutral
  diagonal). Trilinear is an option.
- In a Resolve shaper+3D `.cube`, DOMAIN_MIN/MAX (or LUT_1D_INPUT_RANGE) belong to the
  shaper; the 3D table uses LUT_3D_INPUT_RANGE or [0, 1].

## D12 — Detection
- Evidence = weighted keywords (per camera space in the registry; per display gamut and
  transfer in `detect.rs`) matched on lower-case, separator-free text from filename,
  TITLE and comments. A keyword inside a longer matched keyword isn't counted twice.
- Gray probe: each text-matched camera candidate's 18% gray is run through the LUT; up
  to +1.5 evidence if it lands within 1.5 stops of display middle gray. With no text
  evidence the probe alone picks a candidate and confidence is reported as "none".
- Output never above 0.80 → +2 evidence for PQ; PQ peak from "1K"/"1000nits" in the
  name, else estimated from the maximum output code and snapped to a preset.
- ARRI's HDR LUTs are named "DW100" and place 18% gray at ≈13 nits (diffuse white at
  100 nits), a stop below BT.2408's 26 nits. When "DW<n>" is in the name we suggest
  display middle gray = n × 26/203.

## D13 — Test colours
- Hue ring in CIELAB (D65, Yn = 1) at constant Y = anchor gray (0.18 in mode A), default
  36 hues × saturations {25, 50, 75, 95}% + neutral. Saturation is a fraction of the
  per-hue maximum chroma that stays inside **both** the camera gamut and the display
  gamut (setting: camera only). Rationale: measure colours the display can show, not the
  LUT's gamut compression, which no 3×3 matrix can model.
- Optional exposure bracket ±N stops (setting, default off) reuses the same
  chromaticities scaled in luminance.
- Skipped: camera RGB < 0, LUT input outside its domain, output code ≤ 0.0005 or within
  0.001 of the top code (1.0, or PQ(peak) for HDR). Thresholds are settings.

## D14 — Exposure normalisation
- On (default): per exposure level, the LUT output is scaled by k = Y_in(gray) /
  Y_out(gray), so the matrix has unity gain on neutral and captures colour only.
- Off: a fixed k = scene middle gray / display middle gray, so the matrix also carries
  the LUT's exposure placement relative to the display middle-gray setting (reported).

## D15 — D65 white mode: chromatic adaptation **and** a neutral constraint
- Chosen approach: (1) measure the white the LUT renders for scene neutral; (2) adapt
  the LUT's output from that white to D65 with a CAT (Bradford default, CAT02 option),
  keeping luminance; (3) fit with the exact linear constraint M·D65 = D65 (Lagrange
  least squares, then LM in the constraint's 6-D null space).
- Why both: a hard constraint alone forces neutrals to D65 while still matching the
  LUT's white-shifted colours, which bends every hue toward the old white; a CAT alone
  removes the cast perceptually but leaves a small residual neutral error from the fit.
  CAT + constraint gives colours "as if the LUT were white-balanced to D65" and an exact
  D65 neutral.
- Note: if the LUT's white shift is a scaling in display RGB (e.g. P3 rendered on a DCI
  projector), Bradford doesn't undo it exactly; the result is the Bradford-adapted look,
  not the identity. Tests assert exactly that.

## D16 — Neutral handling in preserve mode
- Preserve mode is an unconstrained fit, as specified. With 1 neutral among 145
  samples the unconstrained fit tinted neutrals by ~1.8 ΔE2000 on ARRI's Rec.709 LUT,
  so neutral samples are weighted (default: one neutral = one whole hue ring).
- Option `lock_neutral`: constrain M·D65 = the LUT's measured white exactly. On ARRI's
  LUTs this costs almost nothing in mean error (1.36 locked vs 1.39 weighted) and makes
  neutral error exactly 0. Off by default to follow the brief; candidate default.

## D17 — Error metrics and reference whites
- ΔE2000 (SDR) uses CIELAB with reference white = D65 × SDR peak (100 cd/m²);
  ΔE ITP (PQ) uses absolute cd/m² via BT.2100 ICtCp and BT.2124. Errors are measured in
  display units: prediction = M·x / k vs the (adapted, in D65 mode) LUT output.
- Least squares runs in XYZ (fast, closed form) and seeds a Levenberg–Marquardt
  refinement minimising Σ ΔE² (RMS). The LS-only result is kept for comparison.

## D18 — Measuring any transform; test tolerances
- Measurement works on a `Transform` trait (LUT files, or exact analytic transforms).
- Synthetic tests check exact transforms to 1e-7 per matrix element; 65³ grid LUTs
  are checked against a tolerance derived from that LUT's own measured interpolation
  error (≤ 3× grid ΔE + 0.05 mean / 0.1 max), because the perceptual fit follows the
  LUT as interpolated — which is what Resolve applies.

## D19 — "Poor fit" thresholds
- Warning when mean error > 3 ΔE2000 (SDR) or > 15 ΔE ITP (HDR). On ARRI's PQ LUTs the
  same refined matrix scores mean 1.64 ΔE2000 but 7.6 ΔE ITP: ITP is ~5× more sensitive
  around 13–26 cd/m² than ΔE2000 with a 203 cd/m² reference white, so the HDR threshold
  is scaled accordingly. `--metric de2000` gives a like-for-like comparison.

## D20 — D65 is the default white mode
- User decision (2026-10-16): D65 white mode is the default; "preserve LUT white" is the
  option. The matrix then never introduces a neutral cast in DWG; a LUT's white cast
  (e.g. P3-DCI white, a warm/cool look) is removed by the CAT while its colour
  relationships are kept.
- `lock_neutral` stays off by default; it only affects preserve mode.

## D21 — DCTL portability and precision
- Matrices are separate `__DEVICE__ Mat3x3 DWG_TO_XYZ() / M_XYZ() / XYZ_TO_DWG()`
  functions returning a `typedef struct` of three `float3` rows, multiplied by an explicit
  per-component `mat_mul`. No `__CONSTANT__` arrays (Metal needs `__CONSTANTREF__` to pass
  them, a common source of backend-specific breakage) and no float3 operators (not
  available on every backend).
- Literals: 10 decimals with an `f` suffix (float32 resolves ~7.2 significant digits).
- The file is ASCII-only, including comments.
- Blend: XYZ' = XYZ + (M·XYZ − XYZ)·amount in linear XYZ, slider 0–1, default 1.
- Verification without Resolve: (1) a float32 Rust emulation reads the coefficients back
  out of the generated text and matches the f64 pipeline to ~1e-6 (relative, DI code);
  (2) the generated file is compiled with `-Wall -Werror` as C99 and C++14 against a
  shim for the DCTL built-ins and executed, and its output checked the same way (C99 ≈
  OpenCL C, C++ ≈ CUDA / Metal Shading Language); (3) a golden file catches unintended
  changes. Final confirmation in Resolve (CUDA, OpenCL, Metal) is by the user.
- Header date is UTC.

## D22 — Validation in Resolve (2026-10-16) and the double-counting problem
- User test: synthetic ColorChecker in LogC3 EI800, Resolve on macOS (Metal). two look LUTs (A, B) vs our D65 DCTLs followed by a Resolve CST (with tone mapping) or by
  OpenDRT v1.1.0 (Standard look, ACES-2.0 tonescale, Rec.1886/709, 100 nit, grey 10 nit).
- Implementation verified: our tetrahedral LUT evaluation, our compiled build of the user's
  OpenDRT DCTL, and our prediction of "DCTL → OpenDRT" all match the Resolve exports to
  ≈0.15 ΔE2000 mean (16-bit export noise level). The DCTL runs as designed.
- Finding: fitting M against plain colorimetry (scene XYZ → LUT display XYZ) captures
  the LUT's whole rendering, including saturation its tone curve adds. A downstream DRT
  then adds its own, so the result can be *further* from the LUT than the DRT alone
  (look A + OpenDRT, colour patches, exposure matched: 2.83 ΔE00 with matrix vs 2.13 without).
- Fitting M **through** the downstream DRT — minimise ΔE(DRT(M·x), LUT(x)), exposure
  matched per level, D65 neutral locked, hue ring at −1/0/+1 stops — fixes this on the
  held-out chart: look A 1.76 (vs 2.13 without matrix), look B 4.61 (vs 5.44).
- Confirmed in Resolve (v2 exports, same day): the through-OpenDRT DCTLs render within
  0.16 ΔE00 of our prediction; colour patches vs the LUT (exposure matched) improved
  from 2.13 → 1.79 (look A) and 5.44 → 4.59 (look B) against OpenDRT alone.
- Direction (pending user confirmation): add a "reference display transform" input —
  a LUT the user exports from Resolve (DWG/DI → display) for whatever CST/DRT follows the
  DCTL — and fit through it. Look B's split tone (warm highlights, cool shadows) and its
  yellow handling remain out of reach of any 3×3 matrix.

## D23 — Fit through a reference display transform (user decision 2026-10-16)
- `--through <LUT>` (CLI) / `Reference` (core): a LUT of the node that follows the DCTL
  (DWG/DI in → display out by default; generated in Resolve from a CST, OpenDRT, …).
  The fit minimises ΔE(reference(M·x) × k_level, LUT(x)), where k_level matches the
  reference's gray to the LUT's gray at each bracket level (exposure belongs to the grade,
  not the matrix). D65 mode keeps M·D65 = D65; preserve mode is free, then scaled to unity
  neutral luminance gain (the scale is otherwise undetermined under exposure matching).
- Bracket defaults to ±1 stop in this mode (0 is treated as 1): the LUT's and the DRT's
  tone curves differ with exposure, so one exposure under-constrains M.
- Start: the better of identity (DRT alone) and the colorimetric LS matrix. Two passes:
  smooth component residuals (720·(ΔI, ½ΔCt, ΔCp) for ITP — exactly ΔE ITP — or ΔL*a*b*
  for SDR), then a polish on the scalar metric (ΔE2000's kink at zero stalls
  Gauss–Newton from the start; seen as a 1.6e-4 recovery error, fixed to < 1e-5).
- Report: error of the reference alone, of the colorimetric matrix through it, of the
  fitted matrix, the % gain, and the reference/LUT gray offset. Warning if gain < 5 %.
- The user's Resolve exports of OpenDRT and the CST as 65³ LUTs match our models to
  7e-5 (OpenDRT) and reproduce the chart exports to 0.17 ΔE00 (CST).
- Analysis JSON now writes matrices row-major (`[[r0],[r1],[r2]]`); nalgebra's default is
  a flat column-major list, which a reader transposed during this work.

## D24 — OpenDRT "LUT Match" presets (user request 2026-10-16)
- Separate from the matrix app: OpenDRT's full look parameter set was fitted directly to
  each LUT (tone and colour, across exposure), via a stickshift build of the user's
  OpenDRT v1.1.0 DCTL compiled as C++. (That Python tooling has since been replaced by
  the Rust fitter, D28, and removed with its fit results, D29.)
- Held-out ColorChecker (user's Resolve exports), mean ΔE00 vs the LUT, no exposure
  matching: look A 2.40 (Standard/ACES-2.0) → 0.65; look B 10.62 → 2.92. Far closer than a
  3×3 matrix can get, because the tonescale and hue/purity behaviour are fitted too.
- Delivered as a modified DCTL with look presets 9–13 and a per-preset grey scale
  (`lg_scale`, so Display Grey Luminance 10 = the fitted grey); original presets are
  bit-identical. The preset grey (lg_scale) applies only with Tonescale Preset = USE LOOK
  PRESET (user decision): any stock tonescale preset gives every look the same exposure,
  set by Display Grey Luminance, exactly as for the stock looks.

## D25 — Preset from a linear-ACES LUT
- A print-emulation LUT (Resolve-generated, 65³, no shaper) takes
  **linear ACES2065-1** in 0–1, i.e. only up to +2.5 stops over 18% gray (output there
  ≈ 58 nits); brighter footage is clipped by the LUT itself. Identified from the gray
  axis: linear gives 18% → 9.5 nits; any log reading gives 18–32 nits.
- Fit input "aces2065": scene XYZ (D65) → Bradford to ACES white → AP0, linear; only
  samples inside the LUT domain are used (469 of 531).
- With all parameters free the fit (chart 2.08 ΔE00) left brilliance unconstrained in the
  unsampled highlights: a 0.35 % luminance reversal on saturated highlights in exposure
  sweeps. Freezing brilliance at the start preset (`ODRT_FIT_FREEZE=_brl`) removes it
  (chart 2.31 ΔE00, vs 4.99 for Standard/ACES-2.0); that version ships. Exposure sweeps
  (−4…+10 stops, saturated hues) are now part of the preset safety check.
- A LUT exported with a log input (e.g. from an ACEScct node, or with a shaper) would let
  the highlight roll-off be fitted too.

## D26 — GPLv3 and an in-app OpenDRT port (user decision 2026-10-16)
- To fit OpenDRT presets inside the app, OpenDRT v1.1.0 (Jed Smith, GPLv3) is ported to
  Rust (`crates/lutmatrix-opendrt`). Distributing that makes the app a derivative work, so
  the whole workspace is now GPL-3.0-or-later (OpenDRT's own code stays GPLv3). The
  alternatives — compiling the user's DCTL at runtime (needs a C++ toolchain on every
  machine) or a separate companion tool — were declined.

## D27 — How OpenDRT is ported
- **Which OpenDRT.** The port follows the DCTL the user runs in Resolve,
  `OpenDRT_v1.1.0.1.dctl` (bundled unmodified in `crates/lutmatrix-opendrt/opendrt/`). It is
  upstream commit `af68332` (2026-02-09) with three local changes: an extra "Standard 2"
  look, a different "DaGrinchi Tonegroan" tonescale, and surround compensation off (dark)
  for every display encoding preset (upstream uses dim for Rec.1886, bright for sRGB). We
  match what the user sees, not upstream.
- **Exactness over speed.** The transform is ported operation for operation in `f32`:
  same evaluation order, no FMA, the same library calls (`powf(2, x)` stays `powf`,
  `_exp10f` is `powf(10, x)` as in our C++ shim), literals copied digit for digit. Presets,
  matrices, ranges and labels are generated from the DCTL (`tools/gen_opendrt_tables.py`)
  and re-checked against it by a test. Result: bit-identical to the DCTL compiled as C++
  on Linux for 479 configurations (every look × tonescale, creative whites, display
  encodings, inputs, HDR sliders, 150 random stickshift sets). The C++ build matched
  Resolve exports to ~0.15 ΔE00 earlier (D22), so the port inherits that validation.
- **Cross-platform check.** The compile-and-compare test needs a C++ compiler (Linux and
  macOS CI have one); a committed fixture of compiled-DCTL outputs (tolerance 1e-4
  relative, for libm differences) checks Windows too.
- **Not ported:** the tonescale overlay (`crv_enable`), which draws a curve on screen.
- `Config::grey_scale` models the `lg_scale` that the LUT Match presets add (D24); it is 1
  for stock OpenDRT.

## D28 — OpenDRT LUT matching in the app
- Same method as the Python tool (D24), now in `lutmatrix_core::opendrt_match` on the Rust
  port: gray ramp −7…+6 stops (weight 4), hue rings 24 × {0.3, 0.6, 0.9} inside camera ∩
  display at −3…+2 stops, rings 12 × {0.6, 0.9} inside the camera gamut at −1…+1 stops;
  samples outside the LUT's input domain are dropped (they would only measure clamping).
- Rings for an ACES AP0 input are bounded by ARRI Wide Gamut 3 instead (AP0 is mostly
  imaginary colours); configurable (`ring_gamut`).
- Search: 9 looks × 14 tonescales × creative white D65/D75/D60, grey matched. Refine the 3
  best distinct (look, tonescale) starts with bounded Levenberg–Marquardt over all 53
  float look parameters plus grey (3–25 nits), in slider-range units, forward-difference
  Jacobian in parallel. Disabled modules start enabled at zero strength.
- Safety checks: (1) finite, in-range output on a 17³ cube; (2) exposure sweep −8…+8
  stops of gray and 36 hues (display- and camera-limited chroma) — luminance must never
  fall as exposure rises (0.2 % tolerance); a reversal triggers an automatic refit with
  brilliance frozen ("brl", also covers post brilliance), as was needed by hand for the linear-ACES LUT (D25);
  (3) smoothness: largest second difference over a 33³ DI cube, real colours ≤ +6 stops,
  unclipped channels, compared with the stock looks; > 1.5× is reported, not blocked.
  All stock looks pass (1) and (2) (tested).
- Results vs the Python tool (training mean ΔE2000): look A 0.86 (0.94), look B 2.30
  (2.44), the D25 LUT 2.37 with brilliance auto-frozen (2.38 frozen by hand), ARRI LogC4
  709 1.06 (1.16), look E 2.96 (3.00); ~4 s each instead of 20–120 s.

## D29 — Presets are local only (user decision 2026-10-17)
- No LUT Match presets are baked into the app or committed to the repo: they are derived
  from the user's LUTs. The fitted DCTL/JSON files and the old Python tool's fits were
  removed from the repo (they remain in git history).
- The app keeps presets in a per-user library (`preset_store`): one JSON file per preset
  (name, source LUT, look parameters, grey, creation time, full fit report) in the OS app
  data folder; `LUTMATRIX_DATA_DIR` / `--store` override it. Menu order = creation order.
  `opendrt fit` saves there by default; `opendrt build` reads only from there.
- The stock OpenDRT looks/tonescales remain: they are part of OpenDRT itself (the bundled
  DCTL), used as fit starting points and needed to reproduce Resolve's output.

## D30 — Desktop app (stage 4)
- Tauri v2 with a Svelte 5 + TypeScript front end (as the brief suggests): the Rust core is
  used directly, the bundle is small, and WKWebView/WebView2 render the same HTML/CSS on
  macOS and Windows. The front end only lays out and holds state; every colour
  computation is a Tauri command over `lutmatrix-core` (no colour math in JS).
- Apple HIG styling by hand (no UI kit): system font stack (SF Pro / Segoe UI Variable),
  grouped-list settings like System Settings, segmented controls, native `<select>`
  pop-ups, switches, sidebar layout, overlay title bar on macOS, light/dark from
  `prefers-color-scheme`, reduced motion respected.
- The analysis re-runs automatically (debounced) on any change; stale results are
  dropped. Export and Copy use the analysis on screen (kept in the backend), so the file
  always matches what is shown. Long jobs run on blocking threads.
- Remembered settings: `prefs.json` in the same per-user data folder as the preset library
  (D29); LUT-specific overrides are not remembered (each LUT is detected afresh).
- Swatches: a hue × saturation grid per exposure level, each tile split LUT | matrix
  (or scene | LUT), with a detail panel; clearer to compare than a ring at 36 × 4.
- Development: in a plain browser the front end talks to a mock backend fed by
  git-ignored fixtures (`app/dev-fixtures/`), so the UI can be iterated and screenshotted
  without a native build; production bundles never include the mock.
- Bundles are unsigned (no certificates, user decision); README explains first launch.

## D31 — Installers and releases (stage 5)
- No Apple Developer ID or Windows signing certificate (user decision, stage 0). The macOS
  app is **ad-hoc signed** (`signingIdentity: "-"`): Apple Silicon requires a signature
  on downloaded code, and a sealed ad-hoc bundle gets Gatekeeper's normal "can't verify"
  path (*Open Anyway* in Privacy & Security on macOS 15+, right-click → Open before),
  where an unsigned universal bundle can instead be reported as damaged. Adding a
  Developer ID later only needs the Tauri signing/notarization secrets in the workflow.
- macOS: one universal (arm64 + x86_64) .dmg, macOS 11+. Windows: NSIS `.exe` installing
  **per user** (no admin, the usual choice for a single colorist's machine) plus an MSI
  for machine-wide/managed installs. WebView2 uses Tauri's default download bootstrapper.
- One `Release` workflow (replacing `Bundle`): it reuses `ci.yml` (`workflow_call`) for
  the tests, builds and smoke-tests the bundles (mounts the .dmg and checks version,
  architectures and signature; silently installs and uninstalls both Windows
  installers), and attaches everything plus `SHA256SUMS.txt` to a **draft** release.
  Drafts don't create the tag, so nothing is public or tagged until the user publishes.
  A tag push must match `Cargo.toml`; the push caused by publishing a draft is ignored.
- Release notes come from `CHANGELOG.md`; `tools/release_notes.py` fails the workflow if
  the version has no section, so a release can't go out without its changelog.
- The command-line tool ships as separate archives (universal on macOS); it isn't put on
  the PATH by the installers.
- No auto-updater at first (Tauri's updater needs its own signing key and an update
  endpoint); added in 0.4.0, see D41. Settings and presets live in the
  user data folder, so installing over an old version keeps them.

## D32 — P3-D65 2.6 display encoding in built DCTLs (user request 2026-10-19)
- Stock OpenDRT v1.1.0 offers 2.6 power only with P3-D60, P3-DCI and XYZ, and P3-D65
  only with 2.2 or PQ. The transform already supports P3-D65 + 2.6 (the stickshift
  `display_gamut`/`eotf` menus), so the writer adds a Display Encoding Preset
  *DCI - 2.6 Power / P3-D65* (`display_gamut = 1`, `eotf = 3`, `tn_su = 0`), named in the
  stock "standard - EOTF / gamut" pattern next to the other 2.6 presets.
- Appended (index 9), never inserted: Resolve stores the combo index, so the stock
  presets must keep theirs. Surround is dark, as for every preset in the user's DCTL (D27).
- Always written, not a setting: it only adds a menu choice and changes nothing else.
- The bundled DCTL stays unmodified; the port lists the addition separately
  (`ADDED_DISPLAY_ENCODINGS`), and `lut_match_dctl_matches_port` compiles a built DCTL and
  checks encoding 9 against the port.

## D33 — Neutralize Gray for OpenDRT matching (user request 2026-10-26; removed in 0.13, D50)
- Several of the user's LUTs (print emulations especially) render scene
  neutrals off D65, and differently by level: e.g. one goes from red-orange in
  the shadows (Δu′v′ 0.009) to yellow-green at and above middle gray (0.012–0.014, b* up
  to +6). OpenDRT's gray is D65 at every level (creative white D65), so a match against
  the cast spends look parameters (creative white D60/D75, hue shifts) approximating a
  cast it cannot make, at the expense of the other colours.
- Setting `MatchSettings.neutral_gray` (default **Off**, so existing fits are unchanged):
  - **Every level** (`exposure`): each LUT output colour is adapted (Bradford, full) from
    the LUT's own gray *at the same output luminance* to D65. The gray axis is measured at
    ¼ stops over the LUT's input range and interpolated in log luminance (ends held). It
    depends only on the LUT's output, so it is a real display-referred correction (what a
    luminance-keyed balance node after the LUT would do); grays land exactly on D65 with
    their luminance unchanged. Chosen over scene-exposure keying, which would make the
    correction depend on the input as well.
  - **Middle gray**: one Bradford adaptation from the LUT's 18% gray for every colour (a
    plain white balance); other levels keep their remaining cast.
  - `neutral_amount` 0–1 moves the target white only part way to D65 (keeps some cast).
  - Corrected colours are clipped to the display gamut and peak, which OpenDRT cannot
    exceed either.
- Only the fit targets change: the preset is ordinary OpenDRT parameters and the DCTL
  writer is unaffected. Scores are against the corrected LUT; the report keeps the measured
  (uncorrected) gray axis at whole stops, the mode and the amount, and every score now has
  a gray-ramp-only mean.
- Casts are reported (a note) when Δu′v′ > 0.005 at L* ≥ 10; darker levels are ignored
  because a cast there is not visible.
- Results (training mean ΔE2000 / gray-ramp mean, off → every level), four print
  emulations: 2.08/1.36 → 1.90/0.32, 2.37/1.04 → 2.25/0.52, 2.34/0.98 → 2.19/0.30,
  2.19/3.94 → 2.27/3.01 (its gray error is mostly tone, not colour). The first every-level
  fit exceeds the smoothness warning (0.35 vs 0.22 stock); at 50% it passes.

## D34 — White gain mode (user request 2026-10-26; removed in 0.13, D50)
- A fourth Neutralize Gray mode, **White gain**: one per-channel gain in display-linear
  light after the LUT, green held at 1, chosen so that the LUT's white becomes D65 (with
  `neutral_amount`, part way in u′v′). It is what a colorist does with a Gain node after
  the LUT. On a pure power display a linear gain g equals a signal gain g^(1/γ), so both
  are reported; for PQ only the linear gain applies.
- "White" is a gray level, default **diffuse white** (a 90% reflector, log2(0.9/0.18) =
  +2.32 stops; the nearest measured ¼ stop at or below it is used, +2.25), settable
  (app: diffuse white / +3 / +5; CLI `--white-stops`). If the LUT's input range ends
  below it (linear-ACES LUTs end at +2.5), the brightest gray inside is used.
- Unlike Middle gray / Every level (Bradford adaptations), the other levels keep the LUT's
  cast *relative to* the white: on look B (yellow highlights, near-neutral mids) a white
  balanced at +3 stops leaves mid gray b* −5.5 and shadows b* −1…−3, i.e. cool shadows
  with neutral highlights. Balancing *before* the LUT (Offset in log, or linear gain in
  camera RGB — the same for a log curve) was compared and rejected: look B's highlights
  stay yellow whatever its input, and everything below the white goes strongly blue
  (mid gray b* −18) with oranges pushed toward red. Offset *after* the LUT lifts and
  tints the blacks.
- Gain values equal an independent simulation (look B, +3 stops: R ×0.908, B ×1.344
  linear = R 0.961, B 1.131 on the 2.4 signal).

## D35 — White gain never takes the signal above 1 (user request 2026-10-26; removed in 0.13, D50)
- A gain after the LUT that pushes a channel past signal 1 clips in Resolve, so the White
  gain is scaled down, all three channels by the same factor (`WhiteGain::headroom`, so
  the white stays D65), until the LUT's largest output in every channel, times its gain,
  is at most 1. Only scaling down: a LUT with room to spare keeps green at 1.
- The LUT's largest output per channel is exact for a table (`Transform::output_max`:
  the largest entry; tetrahedral/trilinear interpolation never exceeds it). Transforms
  without a table are sampled on a 17³ grid over 0–1.
- "1" is the encoded signal's top (`decode_channel(1.0)`: 100 nits for the SDR outputs,
  10 000 for PQ). Reported as the factor and in stops; the app says when none was needed.
- Look B needs none: red reaches 1.0 but gets a gain below 1; blue peaks at 0.78 → 0.90.

## D36 — Negative × print batches (user request 2026-10-26)
- The user's film LUTs come in two stages: *negative* LUTs (camera log → film negative,
  Cineon printing density) and *print* LUTs (negative → display). They want every
  negative × every print matched to OpenDRT. A `film::Stack` runs a negative then a print
  exactly as two LUT nodes in Resolve (each stage evaluated and clamped to its own
  range, no resampling into a new cube), so the matcher, gray axis and safety checks treat
  a pair as one LUT. Its input space is the negative's camera space, its output the print's
  display.
- **Pair check** before fitting: 18% scene gray through the stack must land at 3–40% of
  the display peak (typical film pairs: ~10%), and at most 5% of realistic colours (gray
  −8…+8 stops; hues inside camera ∩ display gamut at −4…+6 stops) may leave the print's
  input range. Colours beyond the display gamut are left out: one of the user's negatives
  sends ~14% of camera-gamut colours below 0, which the print clips, as Resolve does.
  Failing pairs are skipped unless `fit_mismatched`.
- **Names** use film stocks only: `negative_print`. The negative: the camera stock number
  in its file name (Kodak 50xx/52xx/72xx/73xx, Fuji 85xx/86xx) plus pull/push
  (`5213pull2`). The print: the user's `stock-names.json` (data folder) maps look codes
  and profile variants to words (`<look>-N_gn_V2` → `<stock>_D60_Neutralized_V2`). That
  table describes the user's LUT pack, so like presets (D29) it is not in the repo.
  Unmatched files keep their file name. Two pairs with one name stop the batch.
- `.dat` LUTs (headerless N³ float triples, blue fastest — the user's print LUTs) are read
  as `.3dl`.
- First real run (one negative × the print LUTs, Rec.709 2.4): 18% gray lands at
  11–15 nits for every print, confirming the negative LUT is a negative and the prints
  take Cineon film log. About 6 s per pair; fitted ΔE2000 2.1–3.8.

## D37 — Measured stages, full LUTs, naming rules (user request 2026-10-27)
- **Every LUT is measured** to find its stage; file names no longer decide it. If the
  detected camera space is at least Medium confidence, 18% scene gray is swept −10…+10
  stops through the input encoding and the output's rise per stop is taken where the
  output mean crosses code 0.42 (the mid-tones): below 0.115 code per stop it is
  log → log, a **negative**; above, it is camera log → display, a **full** LUT. Log
  encodings rise 0.06–0.10 per stop (LogC3 0.071, Cineon-style negatives ~0.09); display
  outputs 0.13 or more. If the camera space is unknown (film log in), the slope of output
  code against input code along the neutral axis is used: below 1.4 a negative, above a
  **print**. On the user's LUTs: negatives 0.071–0.092 per stop; full LUTs 0.141–0.215;
  prints slope 1.70–2.66 (softest 1.70). The user can move any LUT to
  another list; the app keeps showing what it measured as.
- **Full LUTs** (camera log → display, e.g. `LogC34_<print>…`, which is the FilmLog input
  transform baked in front of a print) are matched on their own after the pairs,
  never stacked with a negative. Their check is just where 18% gray lands.
- **Names.** Negatives: a `negatives` prefix table, else stock number + pull/push, else
  `FilmLog` for any FilmLog transform (`LogC33`/`LogC34`/`34FilmLog` are all FilmLog to
  the user). Full LUTs: `[33X_]LogC33_`/`LogC34_` + print → `FilmLog_<print name>` (or the
  look code before `_To_`/`_Profile` when the table doesn't know it); a negative stock and
  a print stock in the name → `<negative stock>_<print stock>`; else the table; else the file name.
  A white move in a print's name (`D55toD58_Bradford`) appends `_D58`.
- **Repeated names get letters**, not an error: every member of a repeated name gets a, b,
  c… in list order (z, then aa, ab…), within each list and again across all result names
  of a run. Hand-typed names are kept as typed (the run-level pass still letters them).

## D38 — Chart matching: detection, sampling, encoding (user request 2026-10-29)
- **Goal:** correct a camera's ColorChecker Classic in a still so footage from different
  cameras matches: to the published chart or to another camera's chart, delivered as a
  DWG/DI DCTL or an OpenDRT preset.
- **Reading stills:** values as stored, no colour management (integer files normalised to
  0–1 by their largest code, D4). TIFF/OpenEXR/PNG/JPEG via the `image` crate, DPX (Resolve's
  default still format) by our own reader. EXR chromaticities are read with `exr`.
- **Detection** (no OpenCV, so it ports everywhere): max-of-RGB detection image, adaptive
  threshold at 1/2/4/8 % of the image size, square-ish well-filled blobs, a lattice from
  nearest and perpendicular neighbours, the largest connected blob of grid cells, a
  homography refined twice. The 6 × 4 footprint is tried in each orientation and offset
  (edge patches are often missed, e.g. black on a black card); the placement whose
  colours a least-squares matrix fits best wins (mirrored placements only on request, with
  a 15 % handicap). Manual fallback: click dark skin, bluish green, black, white — the
  order gives the orientation.
- **Sampling:** a square 40 % of the pitch around each centre, every pixel (≤ 48²), trimmed
  to the 70 % nearest the median.
- **Clipping** (user: "some images will have clipping"): a channel is clipped when > 2 % of
  its pixels sit at the file's bottom or top code (integers) or at a flat image maximum
  (a plateau of ≥ 0.05 % of the image at the channel's largest value: sensor or export
  clip). Neutrals must darken from white to black in every channel; a step that doesn't is
  flagged as roll-off. Such patches are left out of the fit and shown. 16-bit integer
  files clip negative values at 0, which saturated colours often have, so the app
  recommends half-float EXR.
- **Encoding:** a chart can't reveal a gamut (a fitted matrix absorbs it), so gamut comes
  from the EXR header, else the file name, else the gamut paired with the curve, else
  (linear) CIE XYZ, always overridable. The curve is judged from the neutral row: in the
  right decoding, log2(decoded) vs log2(reflectance) has slope 1. Linear vs log separates
  clearly (a log still read as linear: slopes 0.2–0.4; linear read as log: 2–6), but log
  curves differ by less than real stills deviate from them, so a log still is assumed
  DaVinci Intermediate (the DCTL's space) unless named otherwise; the closest log curve is
  reported.
- "CIE XYZ" is plain XYZ with D65 white (0.9505, 1, 1.089), as Resolve's CIE XYZ space.

## D39 — Chart correction model
- Measured patches → XYZ (D65) with the still's encoding; target = published L*a*b* (D50)
  → XYZ, Bradford to D65, Y = 1 for a perfect white (or another still's measured XYZ).
- **Matrix** (default): 3 × 3 in XYZ, same DCTL form as D21. Seeded by least squares
  weighted 1/Y (so dark patches count), refined by LM on ΔL*a*b* (neutrals weighted 2×),
  reported in ΔE2000. **Lock neutral** (default on): exact constraint that the sum of the
  mid neutrals (neutral 8 … 3.5; white often clips, black carries flare) maps onto the
  target's.
- **Matrix + tone:** a per-channel curve in linear DWG before the matrix,
  y = 0.18·((x − b)/0.18)^p (p 0.5–2, b a fraction of the channel's gray level), tangent
  line below 8 stops under 18 % so it is monotonic and finite for negatives. For stills
  whose neutral row is not proportional to light (baked-in tone, flare). Fitted jointly,
  then the matrix re-solved with the exact neutral constraint.
- **Exposure:** *Match* (default; the user wants cameras to match, so the chart's level is
  part of it) puts the target's neutrals at the target's level; *Keep* gives unity neutral
  gain. "Before" errors are always exposure matched.
- **Restraint** (setting, default 0): ridge penalty pulling the matrix (in DWG units)
  towards a plain white balance. When a camera barely recorded a channel, the exact fit
  needs very large gains on it, which amplify noise and make colours off the chart less
  predictable; restraint trades a little chart accuracy for a gentler matrix.
- 3 × 3 limits: spectral differences (unusual light, a sensor's own response) leave a
  residual no matrix removes; a note explains it above 6 ΔE.

## D40 — OpenDRT preset from a chart
- Target = stock OpenDRT (chosen look, tonescale, display encoding) of the target chart;
  the preset's look parameters are fitted so OpenDRT shows the camera's chart the same
  way, ΔL*a*b* residuals on the display (neutrals 2×), regularised towards the start
  (6 per slider-range unit by default), bounded LM, the D28 safety checks with the
  automatic brilliance refit.
- **After the matrix** (default on): OpenDRT's look parameters can't make a large white
  balance or channel gain (they end at their bounds); after the matrix they refine the
  residual. Off fits OpenDRT alone.
- Fit tone (default on): tonescale contrast and offset are fitted too, so a camera's tone
  is matched. Frozen always: shoulder (tn_sh), toe (the chart's black is flare), high/low
  contrast modules, creative-white limit. Display Grey Luminance carries the exposure
  when it is matched (golden-section start on the neutrals).
- Saved presets record the chart fit (source still, base look, target, scores) and appear
  in the library and OpenDRT builds like LUT Match presets. Use them with the same
  Display Encoding Preset they were fitted for.

## D41 — In-app updates (user request 2026-10-29)
- Tauri's updater plugin (+ process plugin to relaunch). The app reads
  `https://github.com/tomklane/lut_to_matrix/releases/latest/download/latest.json`: the
  manifest on the newest published, non-pre-release GitHub Release (the repository is
  public, so no token is needed). Drafts and pre-releases are never offered.
- Check a few seconds after launch (setting, default on; quiet on failure, e.g. offline or
  no release yet), and by hand in About. An available update shows a banner with the
  release notes, *Later* (hides it for that version) and *Install and Relaunch* (progress
  bar). Windows installs in passive mode (progress window, no questions).
- Integrity: every update file is signed with a minisign key (Tauri's `signer`); the
  public key is in `tauri.conf.json`, the private key and its password are repository
  secrets used only by the Release workflow. The updater refuses anything unsigned or
  signed by another key. This is independent of Apple/Microsoft code signing (still
  none, D31); the ad-hoc signed app replaces itself in place, and files the app downloads
  itself get no quarantine flag, so no Gatekeeper prompt after the first install.
- Files: macOS gets one universal `.app.tar.gz` for both architectures; Windows updates
  with the NSIS installer, or with the MSI when the app was installed from the MSI
  (`windows-x86_64-msi`), so an update never installs a second copy.
  `tools/updater_manifest.py` writes `latest.json` from the signatures in the release
  job; notes come from the changelog.
- Without the secrets the workflow still builds (update artifacts switched off, with a
  warning), so forks and test builds keep working.
- Versions older than 0.4.0 have no updater: they are updated once by hand.

## D42 — Clipped highlights: white balance split, preserve neutrals, highlight protection (user request 2026-10-29)
- Problem: under strongly coloured light (under water) the camera's gray is far from equal
  R, G, B (0.34 : 1 : 1.22 in linear DWG for the user's UW_2). A chart fit makes that
  gray neutral with a large red gain, so equal R, G, B, which is what the file holds where
  every channel clipped, comes out red (1 : −0.03 : 0.14 through UW_2); OpenDRT shows a
  magenta sun. Where only green clips the ratios are wrong the same way (pink halo). No
  colour-only correction (matrix, TPS, 3D LUT) can tell clipped values from real ones.
- **White balance split** (always): every correction is reported and exported as gains
  in linear DWG (green = 1, after the tone curve) that give the camera's mid gray the
  target gray's balance, then the matrix that is left (`m_xyz_after_wb`; the DCTL's
  `M_XYZ`). Gains to the target gray rather than to exact equal RGB, so a look that keeps
  D65 neutral gets gains ≈ 1 (the chart's grays are slightly tinted). The DCTL has a
  *WB Done In Raw* checkbox (default unticked; app setting *White balance*): unticked =
  exactly the fitted correction; ticked = the matrix only, for footage white-balanced in
  the raw decode, where highlights are handled before the correction.
- 0.5.0 had the checkbox the other way round (*White Balance*, ticked = on). When a
  DCTL is updated in a node, Resolve can bring in a new checkbox unticked, which
  silently dropped the white balance (the user's cast came back with unchanged
  settings). Since 0.5.1 every new control's "off" value is the old behaviour: unticked
  WB Done In Raw, protection strength 0 or clip level 0 = no protection.
- **Preserve neutrals** (fit setting, default off): the matrix after the white balance
  keeps equal R, G, B equal (DWG rows sum to one gain g, 7 parameters, like an RGB mixer
  whose rows sum to 1; the tone model shares one power and black). It replaces the
  neutral lock (the white balance makes the gray neutral). Any correction that maps the
  gray to neutral splits exactly this way, so preserving costs little: 6.48 vs 6.51 ΔE on
  the underwater chart. With the checkbox off, clipped white stays white.
- **Highlight protection** (DCTL option, default off): clipped channels are rebuilt
  towards the camera's white. With `white` = the chart's gray (white balance on) or
  equal RGB (off), the estimate is `white · max_k(x_k / white_k)`, the darkest colour of
  the camera's white balance at least as bright as the pixel in every channel; each
  channel is raised towards it by its own weight, smoothstep from 0 at `softness` stops
  below the clip to `strength` at the clip. A fully clipped pixel becomes the camera's
  white, which the correction makes neutral; a channel far from the clip is never
  touched, so bright unclipped colours (the water around the sun, where only green
  clips but red is low) keep theirs.
- Rejected first version: pulling the input to its brightest channel (equal RGB) and the
  output to a neutral of the same luminance, with a detect slider (any … all channels).
  Equal RGB is exactly the wrong guess under coloured light; triggering on any channel
  whitened 3.6 % of the frame (all bright water), on all channels it left the pink ring.
  On the user's 1.21.5 still with UW_2 + OpenDRT the rebuild removes both the magenta core
  and the ring, and changes nothing outside the highlight.
- Clip level: measured from the chart still where a channel piles up at its maximum
  (the earliest-clipping channel, taken as neutral, converted to DI through the still's
  encoding); else the still's brightest value, flagged "set it to where the footage
  clips"; or set by hand. Defaults in the DCTL are these values; ranges 0.2–1.0 DI and
  0.1–4 stops.
- Rust (`chart::highlights::Highlights::apply`, `ChartFit::apply_wb`) and the DCTL use the
  same formulas; the DCTL test compiles it as C and C++ and compares (protection, the
  preserving fit, both models, white balance on and off).

## D43 — Before / after preview (user request 2026-10-30)
- The chart view shows the still before, after, or split (a draggable line). *After*
  runs `Highlights::apply` (the DCTL's formulas, `Amount` = 1, the white balance as the
  DCTL will start) on the still's own decoded values, so highlight protection sees the
  real clip level; before and after are both shown at the target's exposure (after is
  already there with *Exposure: match*; *keep* and before are scaled by 1/exposure
  ratio).
- Display: plain Rec.709 with the existing soft roll-off, or OpenDRT (DWG/DI in, the
  look and tonescale chosen for the OpenDRT preset, Rec.1886 out), since the colourist
  judges the correction through OpenDRT and a clipped highlight's colour only shows up
  there.
- *Other Still…* previews another still decoded with the chart still's encoding and
  corrected with its fit, no chart needed, to check footage the chart still doesn't
  show (the sun). Patch outlines are only drawn on the chart still's Before view.
- Rendering is multi-threaded, at most 1600 px across; the corrected image is fetched
  only when the view shows it, again after every change to the analysis.

## D44 — TPS3D model (user request 2026-10-31)
- A third chart model, *TPS3D*, built like "TPS3D Fast" in the user's Python matrix app
  (`rbf_solver.py`, ported in its `mf-solve`), and on the user's request with **no colour
  matrix**: a per-channel gray curve, then a 3D thin-plate spline, both in DaVinci
  Intermediate DWG. No white balance gains, no tone model, no DCTL WB checkbox.
- Spline: kernel φ(r) = r (3D biharmonic) with an affine part, smoothing 0 by default
  (exact through every point, as TPS3D Fast). φ(r) = r is conditionally negative
  definite, so smoothing enters as −λ/w on the diagonal (TPS3D Fast's +λ is harmless only
  because it uses 0).
- Control points (TPS3D Fast's set): the colour patches (all 18, or the 6 primaries)
  and the grays, synthetic neutrals (L,L,L) → (L,L,L) at each patch's level and at DI
  0.01, 0.02, DI(1) − 0.01, DI(1), and the 8 DI cube corners mapped to themselves.
- Gray correction (TPS3D Fast's bias subtraction) everywhere the spline is evaluated:
  `out = f(d) − (f(L,L,L) − (L,L,L))`, L = mean(d): the spline never moves the neutral
  axis.
- Gray curve: TPS3D Fast fits per-channel tone curves through the grays (Catmull-Rom)
  and applies the spline *before* them (trained on source → inverse curve(target)). Here:
  a monotone cubic (Fritsch–Carlson) per channel through the usable grays, camera DI →
  target DI, linear beyond the end grays, applied *before* the spline. Measured on the
  underwater chart (leave-one-out, DI distance): spline alone 0.071, spline then curve
  (TPS3D Fast's order) 0.052, curve then spline 0.041; and with the curve after the
  spline, equal R, G, B at the clip comes out red again (0.95 : 0.86 : 0.84 DI) because
  the curve white-balances it. Curve first puts the camera's grays on the neutral axis,
  where the gray correction keeps them; highlight protection rebuilds clipped channels
  towards the camera's gray, which the curve makes neutral, so clipped areas go white.
- Honesty check: leave-one-out for the spline and, for a fair comparison, for the 3×3
  matrix model on the same patches. Underwater chart: TPS3D 9.0 vs matrix 7.3 ΔE (24
  patches); a 9-patch still: 12.3 vs 22.9. A note says when TPS3D doesn't predict better.
- DCTL: the gray curve as per-channel Hermite segments with literals, the points as
  `__CONSTANT__` arrays read in `transform()`, one loop for f(d) and f(L,L,L); `Amount`
  blends in DI.

## D45 — TPS3D colour only; Matrix + TPS3D (user request 2026-10-31)
- "TPS3D should not affect contrast, only colour." The gray curve becomes a *balance*
  curve: per channel through each gray's channel → that gray's own level (mean of its DI
  channels), and its output is shifted back to the pixel's level. The spline's colour
  targets are moved to each patch's own level (after the curve); the grays are identity
  points (as TPS3D Fast merges its neutrals). The spline solves the same linear system
  per channel, so residuals that sum to zero at every control point sum to zero
  everywhere: the mean of a pixel's DI channels is kept exactly, through both stages. So
  TPS3D alone keeps exposure and contrast (the fit forces *Exposure: keep*; the ΔE
  numbers still include the chart's contrast, which TPS3D now leaves alone by design).
  The grays come out exactly neutral (not the chart's slight tint).
- *Matrix + TPS3D*: the matrix model as usual (white balance split, exposure, neutral
  lock, restraint, preserve neutrals), then TPS3D colour-only on its output, in DI DWG.
  The DCTL is the matrix DCTL with the TPS3D block after `M_XYZ`. Underwater chart,
  leave-one-out: Matrix + TPS3D 6.2 ΔE vs matrix 7.3 (TPS3D alone 10.6); 9-patch still
  12.7 vs 22.9.

## D46 — RGB Mixer model; viewer interaction; settings audit (user request 2026-11-05)
- *RGB Mixer* model mimics Resolve's RGB Mixer: a 3×3 on the node's values, rows = Red /
  Green / Blue Output, defaults identity. *Preserve Luminance* (default on, as Resolve):
  raising one slider lowers the other two of that output by the same total (Resolve 18.6
  Reference Manual, "RGB Mixer"), i.e. each row sums to 1; fitted as the 6 off-diagonal
  values. The node works on DI log values (a normal node in a DWG/DI timeline) or on
  linear DWG (node colour space set to linear). Fitted by Levenberg–Marquardt on ΔLab
  (neutrals weighted), seeded by least squares in the node's values and by identity;
  Restraint pulls towards identity. No exposure control (as in Resolve: use Offset), so
  the fit keeps the still's exposure. A note flags values beyond ±2 (we couldn't find
  Resolve's slider range documented). The app shows the nine values laid out like
  Resolve's panel; Copy Values copies them; the DCTL applies them the same way.
- Settings audit: a test changes every setting the app sends and checks it changes the
  result, and that settings belonging to other models don't (it found Preserve neutrals
  putting a matrix in front of the mixer; now `Model::has_matrix` gates it). Another
  test checks every key in the app's settings types exists in the core's (serde would
  ignore a misspelt one), and the corrected preview is checked for every model.
- Viewer: drag pans, click a patch to skip it (a click is a press without movement), and
  four handles at patches 1, 6, 24 and 19 fine-tune the placement after detection: the
  patch grid follows live (homography in the front end), releasing sets the corners (a
  manual placement; *Use detection* goes back). In Split view, dragging near the line
  moves it.

## D47 — Node chain model: linear Gain + Saturation, then RGB Mixer on DI (user request 2026-11-05)
- Mirrors the user's Resolve workflow: node 1 with its colour space gamma set to linear,
  Gain R/G/B (multiply per channel) and Saturation; node 2 the RGB Mixer on DWG/DI
  values. Fitted together (LM on ΔLab, neutrals weighted): ln gains (1/64 … 64), the
  saturation within Resolve's slider (0 … 100 = ×0 … ×2, 50 = unity; Resolve 18.6
  Reference Manual, Primaries), and the mixer (Preserve Luminance option, DI or linear
  node as for the RGB Mixer model). Starts: gains at the gray balance, saturation 1 and
  1.4, mixer identity; free rows also start from the Preserve Luminance fit. Restraint
  pulls the mixer to identity and saturation to 1. Exposure: the gains can carry it, so
  Match / Keep both apply.
- Saturation (revised in 0.10.1, measured): Resolve's manual doesn't give its formula,
  so it was measured from two Resolve stills by the user (node 1 gamma linear, same Gain,
  Saturation 50 and 100). Plain `Y + s·(in − Y)` on the linear values with Rec. 709
  weights misses by 4.6 / 1023 DI codes on average (and about 7 % of pixels would go
  below 0, which Resolve doesn't do). What fits: the same formula on the square roots of
  the linear values, `t = √g`, `Y = w · t`, `out = max(Y + s·(t − Y), 0)²`, with
  w = [0.235, 0.573, 0.192] (fitted; sum 1) and s = slider / 50: 2.8 / 1023 on average,
  and only 0.4 % of pixels reach 0, where the clamp matches the stills. Searched: powers
  0.40 … 0.66 (0.5 best, 0.45 … 0.55 within 0.1 codes), DI log values (6.9), Rec. 709
  weights in each (6.6 … 10.8), s free (2.05 gains 0.3 codes; kept at slider / 50). The
  stills themselves are not committed (user data).
- Order inside node 1 assumed Gain, then Saturation.
- Why this order is quieter than a matrix: the white balance is a plain multiply in
  linear, and the DI mixer needs smaller values than a linear one (measured on the
  underwater chart: about half the red noise).

## D48 — Noise-aware chart fitting (user request 2026-11-05)
- Noise is measured on the chart: every patch's pixel noise covariance from the
  differences of neighbouring samples (half their covariance; the largest 10 % left out),
  so a light gradient across the patch doesn't count as noise. It is taken through the
  still's decoding, linearised at the patch (`J Σ Jᵀ`), to linear DWG. The trim and any
  spatial correlation (demosaicing, compression) make it an underestimate; only ratios are
  used, so that cancels.
- Where: neutral 5 (patch 22), else the nearest usable gray. Without a measurement (the
  fit gets patches without pixels, e.g. a target chart or tests) each channel's variance
  is assumed proportional to its level (photon noise), and the report says "assumed".
- What counts: the correction's response to that noise in CIELAB (central differences
  along the Cholesky factor of Σ: the full covariance, so correlated channel noise is
  right), split into brightness (L*) and colour (a*, b*). Colour noise is weighted by the
  *noise_colour* setting (default 0.5: the eye is less sensitive to chroma noise, and
  chroma noise reduction removes it with little loss of detail; low values steer the fit
  to keep red out of brightness). Normalised by the still's own noise at the same
  exposure, so the setting doesn't depend on ISO.
- How: extra least-squares residuals `40 · noise · √(n/24) · (W J C) / ‖W J C‖_still`
  (9 values), in every model that is fitted by optimisation: Matrix, Matrix + tone, the
  matrix of Matrix + TPS3D, Preserve neutrals, RGB Mixer, Gain + Mixer. TPS3D alone is a
  linear solve; its smoothing is its regulariser. `noise = 0` adds nothing (the fits are
  unchanged). Scale 40 chosen on the user's underwater chart: noise 1 cut the matrix's
  brightness noise from ×1.55 to ×1.08 and red from ×3.1 to ×2.0 for 6.5 → 8.4 ΔE2000;
  the app offers 0.4 / 0.8 / 1.5.
- Reported for every fit (setting on or off): brightness, colour and linear R, G, B noise
  times the still's, and the same for a plain white balance (DWG gains to the target
  gray) as a floor to compare with. Less noise is mostly bought by mixing channels
  (averaging), i.e. less saturation; the ΔE shows the cost.

## D49 — Gamut compression after the chart correction (user report 2026-11-07)
- Problem: a strong correction (the user's underwater matrix: red = 5.6 R − 1.9 G +
  0.3 B in linear DWG) pushes colours the chart doesn't have below 0 in one channel,
  which clips: on the user's reef frame 1 % of the pixels (dark, noisy water and
  shadows: dark cyan specks); on their chart still 6.6 % (Matrix), 1.2 % (Gain + Mixer),
  22 % (TPS3D, near black).
- Fix: the ACES Reference Gamut Compression (ACES 1.3, `LMT.Academy.ReferenceGamutCompress.ctl`)
  on the correction's output, in linear DWG, before `Amount`: per channel the distance
  `d = (max − c) / max` is compressed above a threshold with `t + s·x / (1 + x^p)^(1/p)`,
  power 1.2, `s` such that the limit lands on the edge. Neutrals, the largest channel and
  everything below the threshold are untouched; it is smooth and monotonic.
- Threshold: just above the chart's most saturated target colour (its largest distance in
  DWG + 0.04, at least 0.7), so the chart match is unchanged: ColorChecker 2014 reaches
  0.78, so 0.82. Settable (0.5 … 0.98) in the app, the CLI and a DCTL slider.
- Limits per channel: the 99.9th percentile of the distances the correction gives the
  chart still's own pixels (about 100 000 of them, largest channel above 0.002 linear),
  between 1.05 (and threshold + 0.05) and 4. The still is a frame of the footage, so its
  colours come back inside (on the user's chart still: 6.6 % → 0.16 % outside for the
  matrix). Beyond the limit a channel can still go slightly below 0.
- On by default (it only changes colours that would otherwise clip). In the DCTL the
  checkbox is "Gamut Compress Off", unticked = on, because Resolve brings a new checkbox
  in unticked (D43's lesson). The reported ΔE2000 is the fit's, before compression; the
  chart's colours are below the threshold, so it doesn't change them (a patch the fit
  itself pushes out, such as a noisy black, can move).

## D50 — Tone Tint; Neutralize Gray removed (user request 2026-12-19)
- OpenDRT can only tint grays through Creative White: one of six daylight whites, either
  at every level or growing towards the highlights (Creative White Range). Checked on the
  port: the nine stock looks render a gray ramp neutral to 1e-7 with creative white D65;
  300 random settings of every look slider, at most 0.19 % of signal. A print LUT's tint
  (red-orange shadows with yellow-green highlights, D33) is out of reach, so the match
  either distorted other colours or, with Neutralize Gray, threw the tint away.
- **Tone Tint**, added to the port and to the written DCTL: a white balance that depends
  on the level. Ten points, one stop apart, keyed on log2 of OpenDRT's `tsn_const` (2^-9 …
  1; the tonescaled level at the 100-nit reference that Creative White Range uses, about
  0.1 at middle gray). Each point is log2 of the Bradford cone gains from D65 to the
  tint's white; Catmull-Rom between points, ends held; `Tone Tint Amount` scales the log
  gains. Bradford: Lam 1985 as in CIE 160:2004 (colour-science `CAT_BRADFORD`).
- **Where in OpenDRT:** in `display_gamut_whitepoint`, right after the creative white is
  mixed in (XYZ) and before the display gamut conversion. Earlier stages would treat the
  tinted grays as colours (hue shift, purity, brilliance act on them, differently per
  look), the path to white would remove the tint in the highlights, and undoing the
  rendering-space desaturation would scale it by 1/(1 − rs_sa) per look. After OpenDRT
  only the display signal is left to key on, which moves with HDR peak, and the output is
  already clamped. Keyed on `tsn_const` the tint follows displayed brightness, the same
  choice as Neutralize Gray's "every level" (D33), and is the same in SDR and HDR.
- **Peak:** a tinted white can exceed 1 in a channel. Like OpenDRT's creative-white
  normalisation, the tint's white at the top point is converted to the display gamut and,
  if any channel is above 1, everything is scaled by 1/max, blended in by level
  (`norm·k + 1 − k`, k = clamp(tsn_const)): about 1 % of that at middle gray.
  Interplay with a non-D65 creative white on top is not normalised (the clamp catches it).
  Post Brilliance sees tinted grays as slightly coloured (its global term only), as it
  already does for creative whites.
- **DCTL:** a Tone Tint menu (USE LOOK PRESET, Off, then every preset that has one) and a
  Tone Tint Amount slider, next to Creative White. LUT Match presets set their own table
  (`tt`), stock looks none; `display_gamut_whitepoint` gets `tt, tt_amt`. Bit-identical
  to the port: 1440 cases (all looks incl. LUT presets, three tonescales, five display
  encodings incl. P3-DCI, XYZ and PQ, every menu setting, amount 0.4).
- **Fit:** with Tone Tint on (default), every candidate (preset search, every optimiser
  step, the result) gets the tint that matches the LUT's grays: at each measured gray (¼
  stops, no channel at the peak) the Bradford gains from D65 to the LUT's gray
  chromaticity, placed at the `tsn_const` that candidate's tonescale gives that gray,
  sampled at the ten points (linear in log level, ends held). Gray luminance is kept
  exactly (both whites at Y = 1), so tone stays with the tonescale. Creative white is then
  fixed at D65 (the tint holds the LUT's white too: Creative White can only reach six
  whites) and not searched. Report: the LUT's gray axis and the fitted OpenDRT's.
- Tests: a preset with a growing display tint: Tone Tint 0.067 mean ΔE2000 (gray 0.056)
  vs 0.109 (gray 0.236) without; an OpenDRT preset with a known Tone Tint as the LUT: the
  fitted tint's whites within 0.0015 xy of the known ones.
- **Neutralize Gray (D33–D35) removed:** the LUT is always matched as it is. Its modes
  are gone from the settings, CLI (`--neutral-gray`, `--neutral-amount`,
  `--white-stops`; now `--no-tone-tint`) and app; old saved reports and presets still
  load (the removed fields are ignored). Presets now store their Tone Tint; presets fitted
  before 0.13 have none.

## D51 — Purity Compress Low floor and fold guard (2026-12-20)
- **Purity Compress Low floor.** OpenDRT's Purity Compress Low is a softplus per channel
  (`ptl_c/m/y` its width). At 0 the softplus is the identity and the final clamp clips a
  negative channel hard: the colour's path gets a kink where it leaves the display gamut.
  The fit was free to go to 0 and did (a print LUT, LogC3 → P3-D65 gamma 2.6: `ptl_m` 0,
  `ptl_y` 0.03; with hue shaping `ptl_y` 0), giving transitions 1.4× sharper than any stock
  look (second difference over a 33³ DI cube). The fit's lower bound for `ptl_c/m/y` is now
  0.05 (`PTL_FLOOR`), the softest value any stock look uses; that alone takes the same
  fit's sharpest transition from 0.211 to 0.118 (stock 0.148), and the refit with the floor
  matches the LUT as well (held-out ΔE2000 2.33 vs 2.35).
- **Folds.** A fold is a point where OpenDRT's Jacobian determinant changes sign:
  neighbouring input colours swap order on the display, an edge in a smooth gradient.
  Measure: det(J)/(‖J‖²_F/3)^{3/2} (1 for a uniform scale, scale-free), J by central
  differences of ±0.004 in DI code (about 1/18 stop; small enough to be local, large enough
  that f32 rounding is well below the differences). Points with an output channel within
  0.2 % of 0 or 1 are skipped: flat by design there, and rounding decides the sign.
  Grid: 180 hues × 50 chroma steps (to the camera gamut's edge, as the training ring) ×
  −6…+6 stops, 117,000 points. Of the nine stock looks, eight have none at Rec.709 and
  at P3-D65 gamma 2.6 (Base has 4 at Rec.709, none at P3); the check compares with the
  fewest. The print-LUT fit had 433, in saturated reds and oranges from +2 to
  +6 stops; resetting single parameters showed they come from the uneven brilliance
  (`brl*`, `brlp_r`) and the rendering-space weights, not the clip.
- **Fold guard** (on by default, `fold_guard`, CLI `--no-fold-guard`): after the fit, if
  the scan finds a fold, every point below a margin of 0.002, with its ±2 hue and chroma
  neighbours, joins a penalty set; everything is refitted with the penalty
  400·max(0, 0.002 − measure) per point added to the residuals; up to four rounds until the
  scan is clean. The refit uses a Jacobian step of 0.01 of each slider's range: the
  penalty is too rough at the usual 0.002 for the optimiser to make progress. Starting only
  on a real fold keeps fits that are fine as they were (a stock preset as the LUT is still
  found exactly).
- **Safety:** `folds` and `stock_folds` (fewest of the stock looks at the same display);
  `ok()` needs folds ≤ stock_folds, and a note says how many. The chart's OpenDRT preset
  gets the check and the floor, not the guard.
- Tests: the floor is the softest stock value and the fit can't go below it; the measure
  is positive through the stock look and finds the folds of a look with that uneven
  brilliance; that look as the LUT: 1872 folds without the guard, 0 with it.

## D52 — Hue Shaping (user request 2026-12-20)
- **Why:** on a print LUT (LogC3 → P3-D65 gamma 2.6) the best OpenDRT fit left a pattern
  OpenDRT's controls can't make: magenta/red 4–6 C* too saturated, orange/yellow 3–4 too
  little, reds rotated −6°, growing with exposure and saturation. More iterations or
  starts changed nothing (capacity, not search). Tried, on a dense held-out set (ΔE2000):
  plain fit 2.34; log saturation in P3 or AWG3 axes (FilmLog-like) no gain (the fit
  settles at s ≈ 0.9–1.0); hue shaping with six Gaussian hue windows 1.79; with order-3
  Fourier series 1.69 (both 0 folds, smoother than stock). Fourier kept.
- **What:** on OpenDRT's RGB ratios, right after the tonescale norm `tsn` is taken
  (before hue, purity and brilliance are measured, so all of them act on the result and
  the path to white and purity limits still bring colours into the display), in the
  opponent plane u = r − b, v = g − (r + b)/2 (chroma c, hue θ): chroma × 2^(a0 + w·(S − a0)),
  hue + w·H, `tsn` × 2^(w²·L); the mean of the ratios is kept. S, H, L: Fourier series of
  order 3 in θ (a0, a_k, b_k). w = c²/(c² + 0.15²) fades the hue-dependent parts out
  towards neutral (grays untouched, smooth through neutral); w² for brightness, as with w
  near-neutral shadows folded with the tonescale. Two coefficient sets (shadows,
  highlights) blended by t = q/(1 + q), q = (tsn/0.18)^(2/(3 ln 2)) — ½ + ½·tanh(log2(tsn/
  0.18)/3) without tanh. cos kθ, sin kθ from u/c, v/c by the multiple-angle formulas (no
  atan2). Amount (0…1) scales every coefficient.
- **No artifacts by construction:** bounds on the coefficients (`coefficient_bounds`, with
  the derivation in its doc comment): the polar Jacobian's determinant at fixed exposure is
  at least 0.12× the chroma gain, so the opponent plane never folds and hue order and chroma
  order are kept; brightness rises with exposure (|L| ≤ 1.95 per band, t moves at most 1/6
  per stop). Bounds hold for any blend of the two sets and any amount ≤ 1. Tests check
  every property at 120 corners of the coefficient box. The writer refuses a shaping
  outside its bounds. The fold scan and guard (D51) still run on the whole OpenDRT.
- **Fold guard, made sturdier with 0.14:** a shaped fit of a folding test LUT kept 3 folds
  after the four rounds on CI's machines (0 locally: floating-point differences send the
  optimiser down another path). The guard now runs up to ten rounds, doubling the penalty
  weight every round after the fourth, and returns the result with the fewest folds (then
  the lowest error) of all rounds. If the shaped fit still folds, the guarded plain fit is
  used when it has fewer, with a note.
- **Fit:** after the plain fit, every look value and the 42 coefficients together, from no
  shaping, on a denser set: 36 hues × 0.2…0.95 of the camera ∩ display limit at −4…+3 stops
  and 24 hues × 0.6…0.95 of the camera limit at −2…+2 stops, grays weighted 14 (their
  share of the total as in the training set, about 18 %; at 4 the grays got worse,
  0.53 vs 0.36). Regularisation pulls towards the plain fit. Then the fold guard.
  Setting `hue_shape` (default on), CLI `--no-hue-shape`.
- **Checked on the print LUT:** training set mean 1.54 vs 2.15, p95 3.57 vs 4.76, max 8.6
  vs 14.0, gray 0.31 vs 0.36; 0 folds on the 117,000-point scan; sharpest transition 0.139
  (stock 0.148). Renders (hue × chroma at 0, ±3 stops; exposure ramps −8…+8 stops): second
  differences no larger than without shaping, and smaller than the LUT's own (its lattice
  creases). The one kink left is a channel reaching the display maximum in saturated
  red/orange at +4.6…+6 stops (0.26 ΔE second difference); the stock Standard and Colorful
  looks reach it from +1 stop and at more points.
- **DCTL:** a Hue Shaping menu (USE LOOK PRESET, Off, each preset with a shaping) and a Hue
  Shaping Amount slider (0…1) after Tone Tint; LUT Match presets set `hs`; `hs_coef`
  tables, `hue_shape` and `hue_shape_lum` mirror `HueShape::apply` operation for operation.
  Parity: 1950 cases (all looks incl. four LUT presets, three tonescales, five display
  encodings, both menus and amounts), identical to the port.

## D53 — Hue Shaping noise limit (user report 2026-12-20: "too much noise")
- **Cause, measured:** camera noise (per channel, camera-linear, photon noise ∝ √level
  plus a floor) taken through the LUT and through the fit by central differences into
  CIELAB, on 72 hues × 0–50 % chroma × −6…+2 stops. With 0.14.0's Hue Shaping the fit's
  brightness noise was 2.60× the LUT's (95th percentile; 3.87× worst), in slightly coloured
  colours (5–25 % chroma) from −5 to +2 stops; without Hue Shaping 1.36× (1.50×). Near
  neutral, noise moves a pixel's hue and chroma a lot; where the fade w(c) climbs and the
  brightness term w²·L(θ) varies with hue, that becomes brightness noise.
- **Tried** (print LUT, mean ΔE2000 / brightness noise p95 / worst): no brightness term
  1.84 / ~1.3×; noise penalty against max(LUT, plain fit) 1.52–1.55 / 1.35–1.36× (keeps the
  plain fit's noise); against the LUT only, weight 20: 1.70 / 1.16× / 1.42×; gentler fade
  c0 0.25 / 0.35 / 0.5 with weight 20: 1.68 / 1.57 / 1.60 and 1.15× / 1.17× / 1.17×, worst
  1.53× / 1.52× / 1.63×. Kept: c0 = 0.35 with the LUT-only limit at weight 20. The no-fold
  and order proofs (D52) don't depend on c0.
- **Limit:** in the shaping fit and the fold guard's refits, extra residuals on 18 hues ×
  5/10/20/35 % chroma (and neutral) × −6…+3 stops inside the LUT's domain:
  20·k·max(0, ratio − 1.05) for brightness and half that for colour, the ratio being the
  fit's noise over the LUT's; k = `hue_shape_noise` (0 off, 1 Normal, 2 Strict). Against the
  LUT, not the plain fit, so the shaped fit is held to the LUT where the plain fit is
  noisier. The camera noise scale hardly matters: only ratios to the LUT count.
- **Report:** `noise` (brightness / colour ratio, 95th percentile and worst) for every
  fit, on the finer grid above; a note above 1.3× brightness. Colour worst stays ~2.6–2.8×
  in every variant, with or without Hue Shaping: deep-shadow neutrals, where OpenDRT's
  own rendering is more colourful than the LUT's.
- **Result** (print LUT): mean 1.57, p95 3.60, gray 0.33; brightness noise 1.17× (worst
  1.52×), colour 1.20×; 0 folds; sharpest transition 0.144 (stock 0.150); renders as
  smooth as 0.14.0.

## D54 — LUT Match tonescales in the Tonescale Preset menu (user request 2026-12-20)
- Each LUT Match preset's tonescale is appended to the DCTL's Tonescale Preset menu (after
  the 13 stock tonescales, same order and names as in the Look Preset menu). Its branch
  continues the stock `else if` chain and sets the eleven fields a stock tonescale preset
  sets (`tn_con`, `tn_sh`, `tn_toe`, `tn_off`, `tn_hcon_enable/_hcon/_pv/_st`,
  `tn_lcon_enable/_lcon/_w`) from the preset's fitted look, plus its `lg_scale`: the
  middle-gray level is part of the tonescale (D24). It comes after the stock-tonescale
  reset of `lg_scale`, so with a LUT tonescale the grey is that LUT's, with a stock one the
  slider's, with USE LOOK PRESET the look preset's.
- Tone Tint and Hue Shaping stay with the look (their own menus can move them), Creative
  White with its menu. As with the stock presets, a tonescale fitted together with one
  look is not guaranteed to match its LUT on another look.
- `writer::lut_match_config` resolves every menu combination like the DCTL; the parity test
  covers 13 looks × 5 tonescales (two stock, ACES-2.0, two LUT tonescales) × 5 display
  encodings × both grey sliders × Tone Tint / Hue Shaping menu settings: 3250 cases,
  identical.

## D55 — Noise caps (user request 2026-12-20)
- The user asked for noise "less than or equal to the LUT". For a per-pixel transform,
  noise is amplified exactly as image detail is, so equal noise everywhere means equal
  local contrast everywhere, i.e. matching the LUT exactly. The excess left after D53 is
  where OpenDRT can't follow the LUT's contrast (dark blues the print crushes, bright
  cyan-blues, very dark neutrals it strips of colour), and it is larger without Hue
  Shaping. Also tried: fitting the LUT's noise response two-sidedly (log ratio): best match
  yet (1.48, gray 0.12) but noise spread both ways (95th percentile 1.43×); Hue Shaping
  driven by a noise-free neighbourhood (the coupling removed): no change (1.22× vs 1.17×),
  confirming Hue Shaping is no longer the source.
- **Caps** on brightness noise only, as a setting (`noise_cap`: 1.2, 1.1, 1.0; None by
  default). The fold guard's loop (D51) checks the noise report's grid (72 hues × 5–50 %
  chroma and neutral × −6…+2 stops, inside the LUT's domain) each round; grid points
  above the cap less 0.01 join a penalty set, refitted with 20·max(0, ratio − (cap − 0.01))
  per point, doubling after the fourth round, up to 14 rounds; the result kept is the one
  with the fewest folds, then the least noise above the cap, then the lowest error. Folds
  come first: where the cap can only be met by folding (seen on a synthetic LUT), the fit
  keeps the closest and a note says so (tolerance 1 %). Colour noise is not capped:
  capping it too gave mean 5.66 on the print LUT (its worst, 2.3–2.8×, is in deep-shadow
  neutrals with or without Hue Shaping). Escalating harder when a round stalls made the
  1.0 cap worse (3.51 vs 3.08) and was dropped.
- **Print LUT** (LogC3 → P3-D65 2.6): cap 1.2: mean 1.80, gray 0.55, brightness 1.10× /
  worst 1.20×, 50 s; 1.1: 2.17, 0.74, 1.02× / 1.10×, 74 s; 1.0: 3.08, 1.47, 0.95× / 1.00×,
  136 s; default (Balanced) 1.57, 0.33, 1.17× / 1.52×.
- **App:** one Noise menu: Off, Balanced (`hue_shape_noise` 1, was "Normal"), Quieter (2,
  was "Strict"), At most +20 %, At most +10 %, No more than the LUT (each with
  `hue_shape_noise` 1 and the cap). Balanced and Quieter act through Hue Shaping; the
  caps also without it.

## D56 — TPS3D in Hue Shaping (user request 2026-12-22)
- "The hue warping is not matching the LUT fully. Can we use TPS3D?" Measured on the print
  LUT (LogC3 → P3-D65 gamma 2.6): with D52's curves the hue error left was 4.3° on average
  and changed sign with exposure (e.g. LUT hues 60–90°: −8.5° at −1.5 stops, +1.2° at +2.5;
  180–210°: +9.0° and −6.9°). Two exposure bands of hue curves can't hold that.
- **Where:** after the curves, on the same RGB ratios and tonescale norm, not on the display
  code (a spline there fits closer, 0.73 held-out in an early test, but belongs to one
  tonescale and display encoding) and not on the camera input. Coordinates: opponent plane
  over the preset's radius, and ¼·log2(tsn/0.18). Output: Δu, Δv, Δlog2 tsn. The value at
  the same level's neutral is subtracted, so grays never move and tonescale, Tone Tint and
  Creative White stay independent.
- **Kernel** √(r² + 0.2²): the 3D thin-plate kernel r has a crease at every control point;
  rounding its tip removes it (held-out 0.84 vs 0.88). r³ matched closer (0.63) but made
  hundreds of folds. Bending energy weight 0.03 per training colour.
- **Control points:** 128, the same for every preset (farthest-point sampling of an ARRI
  camera's colours under the Standard look; `gen_hue_spline_centres`), so a preset is only
  its weights. 48 / 80 / 128 points: 1.27 / 1.02 / 0.85 held-out. Weights are 15-bit steps
  of a per-output scale, two to an int in the DCTL: 808 bytes a preset, so 72 presets fit
  in the 64 KB of constant memory CUDA and OpenCL give a program; the writer refuses more
  (`MAX_SPLINES`). About 256 square roots per pixel.
- **Fit** (`hue_spline.rs`): everything else fixed. Gauss–Newton (the shift is linear in the
  unknowns) on 36 hues × 10–95 % of the camera limit × −6…+7 stops inside the LUT's range.
  With training to +4 stops only, reds and magentas above it stayed pink instead of going
  to white. One-sided penalties on points found by scanning, up to 12 rounds:
  folds of the whole OpenDRT at full and half amount; folds of the spline's own map
  (volume change ≥ 0.15 of the identity's, also 15 % beyond the camera gamut), which holds
  whatever tonescale follows; second differences over the 33³ cube above 0.8× the stock
  looks' (without this limit transitions were 2.3× sharper than stock; with it the match
  cost was 0.01); luminance falling between ⅛ stops; noise as D53, D55.
- **Acceptance:** the quantised spline is checked in the real pipeline (folds at full and
  half amount, own map at every quarter, sharpness ≤ stock + 10 %, reversals, noise cap)
  at 100, 85, 70, 50 and 30 % strength; the first that makes nothing worse is kept, else
  none, with a note.
- Unlike D52's curves this is a check, not a proof: the bounds of a spline with 128 points
  that would rule folds out by formula would leave it nothing to do. The scans cover
  117,000 colours of the whole OpenDRT and 78,000 states of the spline's own map.
- **Print LUT**, all with 0 folds and 0 reversals (mean ΔE2000 / brightness noise 95th
  percentile / worst): Balanced 0.78 / 1.10× / 1.33× (1.57 / 1.17× / 1.52× without TPS3D);
  Quieter 0.87 / 1.07× / 1.24×; cap 1.2: 0.92 / 1.05× / 1.12×; 1.1: 1.08 / 1.04× / 1.09×;
  1.0: 1.52 / 0.98× / 1.00×. Held-out colours −3.5…+6.5 stops: 1.24 vs 2.80, hue error
  2.2° vs 5.8°. Sharpest transition 0.160 (stock 0.150, the LUT itself 0.41). With each of
  the 13 stock tonescales on the fitted look: no more folds than without the spline.
- Parity: the DCTL is identical to the port (3250 cases, one preset with a random spline).

## D57 — Film layers and proven polynomials replace TPS3D as the default (user request 2026-12-23)
- "The TPS3D is a fallback and uses a lot of compute, so we want to avoid it … and stick to
  the other mathematical methods", artifact-free, with proof where possible.
- **Film layers** (`film.rs`), on linear DaVinci Wide Gamut before OpenDRT's rendering space
  desaturation: two of `x → a·sinh(M·asinh(x/a))`, rows of M summing to 1. asinh, a matrix
  with det > 0 and sinh are each one-to-one and keep orientation; equal channels stay equal
  and unchanged. So no folds and no change to neutrals, whatever the fit chooses. The Amount
  scales M's departure from identity; its determinant is quadratic in the amount and its
  minimum over 0…1 is computed exactly (≥ 0.05 required). asinh/sinh use series near 0:
  the closed forms lose digits in f32.
- **Polynomials** (`poly.rs`), after the Fourier curves: Δu, Δv, Δlog2 tsn from the
  monomials X, Y, X², XY, Y² of the opponent plane squeezed into a disc, times seven cubic
  B-splines in tanh-squeezed exposure. 105 numbers. They vanish at neutral.
- **Proof** (`HuePoly::prove`): X, Y and z live in a bounded box where the Jacobian
  determinant is a polynomial expression, so interval arithmetic bounds it from below over
  a whole box (from the values, and from the centre and the range of the slopes); boxes are
  split until every bound is positive (70,000 for the print LUT's fit, 0.4 s). The amount is minimised over
  exactly (a cubic in it). Checked by tests against differences, a random search and 20,000
  random boxes, and on real fits by a separate Python calculation (6 million points).
  An early fit had a fold at +7 stops, outside the ±6-stop scan; the proof found it. The
  fit refuses unproven polynomials and the DCTL writer proves them again. The proof is of
  these stages in real arithmetic. OpenDRT's own stages after them are, as before, checked
  by scanning (117,000 colours).
- **Fit** (`hue_layers.rs`): from the finished ordinary fit, one Levenberg–Marquardt over
  the look values (not tonescale, creative white, gray), curves, layers and polynomials
  (about 200 unknowns). The look has to move with them: with the look fixed the prototype
  reached 1.51 held out instead of 1.07. Slopes by the polynomials are exact (they are
  linear in the shift); penalties only cost slopes where active. Two starts for the layers'
  turning points (±4, ±2 stops); the closer after the first round is carried on (both, since D68).
- **Penalties:** as D56, plus folds at Amount 0 and with each of the 13 stock tonescales (a
  fit without this had up to 40 folds on six of them), sharpness and reversals of the look
  alone, and the polynomials' volume ≥ 0.25 on a grid of the whole domain.
- **Look alone** (Hue Shaping Off) is held to the LUT at weight 0.1. At 0.2 it stays at
  4.19 held out (4.05 for the ordinary fit) but the match drops from 1.03 to 1.19.
- **Acceptance:** proof, lower error, folds at five amounts and 13 tonescales, sharpness ≤
  stock + 10 %, reversals, noise cap: none worse than the ordinary fit's. If the last round
  fails, the closest earlier round that passes; else a step back towards the ordinary fit;
  else the ordinary fit, with a note.
- **Print LUT** (as D56; app's ΔE2000 / brightness noise 95th percentile / worst): Balanced
  0.89 / 1.09× / 1.24×; Quieter 0.94 / 1.07× / 1.29×; cap 1.2: 1.16 / 1.03× / 1.15×; 1.1:
  1.12 / 1.02× / 1.09×; 1.0: 1.85 / 0.95× / 1.00×. On these samples (mostly −4…+3 stops)
  TPS3D is a little closer (0.78, 0.87, 0.92, 1.08, 1.52); on the wider held-out set the
  layers are (1.04 / 1.8° against 1.24 / 2.2°), most of it above +3 stops. Sharpest
  transition 0.149 (stock 0.150). Folds: 0 at every amount and tonescale.
- **Cost:** about 350 operations and 20 roots, logs and exponentials a pixel, against about
  4,000 and 256 for TPS3D. In the f32 port on a CPU: 250 against 450 ns. Not measured on a
  GPU. Tables: 476 bytes a preset (TPS3D 808).
- **Also tried:** changing one property at a time (hue, then chroma, then level): one-to-one
  by construction, 1.31. Film layers alone 1.66; three layers with polynomials 1.16; degree
  3: 1.05.
- TPS3D stays as an extra pass on top (`tps3d`, off). The setting was renamed from
  `hue_spline` so that saved 0.18.0 preferences don't keep it on.
- Parity: the DCTL is identical to the port (4,200 cases, two presets with random layers).

## D58 — The noise result (user request 2026-12-23)
- The app showed one noise figure in the safety checks. The report now also holds the median,
  the noisiest colour (exposure, hue name, CIELAB as the LUT shows it), the ratios by stop,
  and stock OpenDRT's brightness noise. Same measure and grid as D53/D55, so the figures are
  the ones the noise settings act on.
- Ratios to the LUT only: absolute noise depends on the camera, exposure and any noise
  reduction, which the app doesn't know. A high ratio in a very dark colour can be invisible.
- The preset library and the batch table show the 95th percentile, with the worst in the
  tooltip or details: the worst is a single colour, often a dark one.
- Reports saved by older versions lack the new fields and show the figures they have.

## D59 — A release repeats the tests on an Intel Mac (user request 2026-12-23)
- GitHub's arm64 Macs have been short since November 2026: a job that gets none within 15
  minutes is cancelled, which held back the 0.18.0–0.20.0 releases although nothing failed.
- Pull requests and pushes to main still test on Apple Silicon (`macos-latest`). The release's
  repeat of the same tests runs on `macos-15-intel`, which is free for public repositories and
  not affected, and covers the Intel half of the universal app, which no Mac tested before.
- The installer is still built on Apple Silicon and holds both versions.
- So release only code that went through a pull request or a push to main with CI green.
- Not chosen: skipping the repeat; paid larger runners (need an organization on a paid plan,
  and aren't faster for certain); a self-hosted runner (unsafe on a public repository).
- Since 0.28.0 the macOS installer is built on the Intel runner too: it is a universal app either way,
  and the release failed twice because GitHub had no arm64 Mac free.

## D60 — The fold guard tries three routes (2026-12-23)
- Found by the first test run on an Intel Mac (D59): on the guard's test LUT the fold-free fit
  had mean ΔE2000 0.74 instead of 0.25. Not an Intel fault: nudging that LUT by up to 3·10⁻⁵
  gave 0.21–0.62 on Linux too (34 runs, mean 0.34, two near 0.6). Always 0 folds.
- Cause: the refit's penalties switch on and off point by point, so where Levenberg–Marquardt
  stops depends on rounding. Film layers (D57), fitted afterwards, don't win it back.
- Now, when the guard had to act, it refits twice more with the same penalty points: from its
  result with a finer derivative step, and from the unguarded fit. The best by folds, then
  noise over the cap, then error is kept, so it can't get worse. Same LUTs: 0.16–0.28 (19 runs,
  the two worst cases 0.16 and 0.22).
- Only fits that fold (or exceed a noise cap) take longer, up to about twice the guard's time.

## D61 — Cineon film log and ADX10 as inputs (user request 2026-12-24)
- **Cineon:** Kodak's 10-bit printing density: 0.002 density per code, negative gamma 0.6,
  white 685, black 95, black offset removed. 18% gray is code 0.457. Checked against
  colour-science, and it is the curve behind Resolve's own "Cineon Log" tables.
- Cineon defines no primaries. They are what the picture had when it was converted, so they
  are a setting: Rec.709 by default (the usual feed for Resolve's film looks), P3-D65,
  Rec.2020, DaVinci WG or ARRI WG3. All fits depend on it.
- **ADX10:** the Academy's transform to ACES (aces-dev 1.0.3, `ADX10_to_ACES.ctl`): density,
  channel crosstalk, the toe table, exposure, then its matrix to AP0. The inverse is used to
  feed the LUT. Checked against values computed from the CTL, colours included.
- Below code 0 (Cineon) and in the ADX toe's end both curves go on along their tangent, so they
  can be inverted everywhere.
- ADX16 has another scale and is not supported; a name that says ADX16 gets a note.
- Some facilities' "FilmLog" is not Cineon (e.g. LogC3 with extra saturation), so that word
  alone doesn't select it.
- Not offered as chart still encodings: a chart still is a camera picture.

## D62 — Reading input and output from the LUT's text (user request 2026-12-24)
- Labelled header lines ("Input:", "Source Gamut:", "Display:", "Output:", "inputDescriptor:")
  count for their own side only and twice as much as other evidence.
- "X to Y" in a name, title or comment (also "To" in camel case, or an arrow) puts X on the
  input side and Y on the output side, but only when the right side names a known space:
  "LumToZero" and "D65toD60" don't split a name. The last such "to" gives the output.
- Anything else counts for either side, as before. The gray probe still decides between
  close candidates, and lowers the confidence when it disagrees.
- `.cube` keywords the reader doesn't know are kept as text for this, instead of being lost.
- When the text names an input that isn't supported, no input is claimed from the output side:
  the confidence drops to "low" or "none" and the user chooses.
- Checked by hand on the user's own library: 44 files and 73 more names.

## D63 — Prints without negatives in a batch (user request 2026-12-24)
- With no negative ticked, every ticked print is matched on its own (before, only pairs ran).
  With a negative ticked nothing changes: pairs only, so a run never mixes the two readings of a
  print.
- A print takes film log, so scene colours must be encoded first, and which film log matters:
  a FilmLog print fed Cineon is 7–8 ΔE2000 off on average. **Feed**: Cineon (with the primaries
  choice of D61), ADX10, or **FilmLog** (Deluxe 33/34).
- FilmLog is modelled as ARRI LogC3 / AWG3 with 1.5× saturation on the log codes about the plain
  RGB mean, ended at 0 and 1. Against LUTs with the real transform baked in (three prints,
  1,584 colours each, −5…+5 stops): mean 0.30–0.33 ΔE2000, p95 1.4–1.6, largest 5–7 on extreme
  colours; stacking the real transform LUT gives 0.1. For those, add that LUT as the negative.
- Automatic: the LUT's text or name for Cineon/ADX10; then "FilmLog" in its text, name or the
  two folders above it; else Cineon, and the app says how many LUTs didn't say.
- The preset gets the print's own name, and a note of what it was fed.

## D64 — Text in the app is never cut (user request 2026-12-24)
- Settings rows: the label takes the room the control leaves and wraps; the control keeps its
  size. Groups clip, so before this a long description pushed its switch out of view.
- Names of LUTs and presets wrap anywhere instead of ending in "…".
- Checked in a browser for every view at 940 (the smallest window), 1200 and 1600 px, also with
  wider letter spacing as a stand-in for other system fonts: no text outside its box, no control
  cut, no text under a control.

## D65 — Work is done once, and shared evenly (user request 2026-12-31)
- Profile of a 0.22.0 match: 82% of the time in OpenDRT's pixel math, about half of that in fold
  scans, and 45% of those scans repeated an earlier one exactly.
- **Remembered** (`work.rs`): each step of a match (look values, Hue Shaping, fold guard, Film
  Layers, TPS3D) and each fold scan and roughness measure is kept until the app closes, under
  a 128-bit fingerprint of *everything* it depends on: the LUT's colours at the samples, spaces,
  settings that step reads, and the values it starts from. So changing only the noise setting
  reuses the look values, turning TPS3D on reuses all the rest, and going back to earlier
  settings returns the finished fit. A setting a step doesn't read isn't in its fingerprint; a
  new setting that it does read must be added there.
- The report says which steps were reused (`reused`).
- **Shared:** rayon's work stealing instead of one fixed slice per thread, so slow (efficiency)
  cores don't hold up fast ones. Batch jobs and the parts within a match use the same threads.
- Results don't depend on the number of threads: jobs come back in order, and nothing is summed
  in arrival order. Checked: 1 and 2 threads give the same preset, bit for bit.

## D66 — OpenDRT on eight colours at once (user request 2026-12-31)
- `wide.rs` runs the DCTL's operations on arrays of eight f32. Plain Rust, no intrinsics: the
  compiler turns it into SSE2 or NEON, and into AVX2 where the CPU has it. log2, exp2, sin,
  cos and atan2 are computed in f64 from polynomials. 2.7–4× as fast per core.
- It is within 8.1e-6 of the one-at-a-time port in code value (95% of values are identical), a
  hundredth of a 10-bit step. The port stays the reference for the DCTL (D27) and its parity
  test; a test holds the two together over every stage, look and display.
- Closures there must be inlined: one that isn't is compiled without AVX2.
- GPU was considered: f32 differences between GPUs, and a second copy of the math to keep in
  step, for a job that is now mostly short batches between solver steps.

## D67 — P3-D60, and the LUT's white is measured and shown (user request 2026-12-31)
- Measured on the user's prints: N = D60, C = D65 and W = D55, all within 0.0002 xy, in Rec.709,
  sRGB, P3-D65 and DCI versions. The fitted preset keeps that white (Tone Tint): nothing is
  normalized to D65.
- What was wrong: a LUT *for a P3-D60 display* had no matching output and was read as P3-DCI, so
  its white came out greenish. **P3-D60** is now an output (white: ACES, x 0.32168 y 0.33767).
- Names can mislead: "P3 D60" is also used for a D60 white on a DCI projector. If the LUT's own
  white is D60 as DCI and not as P3-D60, it's DCI.
- P3 with a D55 white isn't an output; a note says so.
- On a P3-D60 display, OpenDRT lets grays under the *Creative White Range* fall to the display's
  own white, so Tone Tint would be added to D60 instead of D65. The range is kept at 0 there.
- Every match reports the white of the LUT and of the preset: x, y, nits, and D50, D55, D60, D65
  or DCI if within 0.003 Δu′v′. A name that says one white while the LUT measures another (by
  more than 0.004) gets a note: usually the output display is set wrong.
- The Matrix tab is a separate choice (D65 or *preserve LUT white*) and is unchanged.

## D68 — Closer Film Layers fits (2026-12-31)
Found while checking that D65 and D66 change nothing: with rounding alone changed, a fit could end
0.2 ΔE better or worse. Three causes, fixed:
- **Limits in the solver:** a step past a slider's end was cut back, which spoils it for all
  other values. Now those at an end are held there and the rest solved again.
- **Folds were measured after the final clamp.** Just under white, one of the six neighbours
  clips and bends the slope: a "fold" no refit could remove, which cost whole fits. Slopes are
  now taken before the clamp, for the scans and the penalties alike; colours that clip are
  still left out.
- **Both starts are finished**, not just the one ahead after the first round. The best counts
  its error and its noisiest colour (0.25 ΔE per 1× above 1.3×).
- Without a noise cap, colours above 1.2× on the report's grid now join the noise penalty: single
  dark colours between the coarser grid's points could reach 2×.
- Seven more LUTs: six 0.00–0.09 closer, one 0.09 further (0.81 → 0.90); all without folds, and
  1.8–4.9× as fast on two cores.
- Four LUTs, mean ΔE2000 (noisiest colour) 0.22.0 → now: 1.07 (1.24×) → 0.82 (1.25×), 0.93
  (1.20×) → 0.97 (1.25×), 0.89 (1.24×) → 0.80 (1.19×), 1.63 → 1.50 (1.24×).

## D69 — Looks hold under other tonescales (user report 2026-12-31)
- **Superseded by D72**, which does this in the rendering; the target stays, for the report.
- Reported: presets of two nearly identical negative + print combinations matched alike, but with
  the Umbra tonescale their saturation differed a lot.
- Cause: OpenDRT's saturation controls work on its tonescale's internal level, and different
  slider values give nearly the same tone curve (contrast 1.67 with a toe, or 2.0 without and a
  strong *Contrast High*). The look values make up for whichever was found. Swap the
  tonescale and the two compensations part ways. The LUT says nothing about it, so nothing in the
  fit held it. Measured on that pair with Umbra: from −3 to −1 stops one preset gave muted colours up to 35% less
  saturation than the other, where the LUTs themselves differ by 5–10% the other way.
- **Target** (`tone_swap.rs`): under a tonescale T, a colour should look as the LUT shows it at
  the exposure where the LUT's grays are as bright as T makes them. Grays are exactly T's; with the
  LUT's own curve nothing changes; it doesn't depend on the preset, so similar LUTs get similar
  targets. Level: OpenDRT's norm in the Standard look's rendering space.
- Considered: keeping chromaticity at the same scene exposure (highlights raised by T would have
  to stay saturated, against OpenDRT and film both); pinning down the tonescale's sliders (would
  make similar LUTs similar, but leaves each wrong).
- **Fit:** every stage but TPS3D also gets each training colour under one of the 13 stock
  tonescales, spread evenly, weight 1. Needed in the first stages too: they choose the tonescale,
  and with the terms in Film Layers alone a quarter to a third of the gain was lost.
- Results, three such pairs (own tonescale off → on): disagreement between a pair's saturation
  ratio and its LUTs' under Umbra, 95th percentile of colours: 27% → 12%, 19% → 21%, 41% → 13%;
  mean over all 13 tonescales 27% → 10%, 19% → 14%, 22% → 9%. Mean ΔE2000 with their own
  tonescale 1.43/1.50 → 1.32/1.42, 1.34/1.28 → 1.11/1.27, 1.09/1.06 → 1.08/1.10.
- Four other LUTs: under the 13 tonescales 1.87–2.50 → 1.28–1.56; with their own 0.82 → 1.00,
  0.97 → 1.16, 1.72 → 1.99, 1.50 → 1.56. That cost is why it is a setting.
- Weights 0.5 to 1.5 trade one for the other smoothly, within the scatter of single fits.
- TPS3D is fitted to the LUT's own tonescale only and gives back part of the gain (1.64 against
  1.19 on one LUT at weight 1.5, 2.01 without holding).
- Found on the way: folds at Amounts 0.25 and 0.75 were checked at the end but not worked against,
  so a fit could be thrown away for one. They are now scanned and penalised like the others.

## D70 — The tonescale is fitted first (user request 2026-12-31)
- "Would it make sense that the fit has an order of operations for the tone curve so that the
  end result settings are more consistent." OpenDRT's tonescale controls overlap, and the fit of
  tonescale and look together started from whichever stock presets were closest. Two nearly
  identical LUTs ended with Shoulder Clip 1.0 and 0.0, Contrast High +1.0 and −1.0.
- **Order** (`tone_first.rs`): Display Grey Luminance (from its measured value), Contrast and
  Shoulder Clip; Toe and Offset; Contrast Low; Contrast High. Each step fits the ones before it
  again, since an early control otherwise takes over a later one's job. Fixed start: the Standard
  look's tonescale with both contrast stages neutral. Every control is pulled lightly to it.
- **Target:** the displayed luminance of grays from −7 to +7 stops, in ΔE, and the curve's slope.
  Without the slope the deepest shadows (L* under 1, invisible) could be twice as steep as the
  LUT's; that is twice the noise, and the look fit then bent colours trying to remove it.
- Tried: leaving out a step that helps too little. It put one of two near-twins on each side of
  the threshold (a toe or none). The pull does the same job without a jump.
- Tried: freezing the tonescale for the look fit. Colours were then up to 1.8 times as far off on some
  LUTs: OpenDRT's saturation follows its tonescale's level. So the look fit may move it,
  against a **hold** (40 ΔE per slider range, over the whole sample set). A hold of 10 let one
  pair drift 22% apart; at 40 the most is 12%.
- The hold loosens smoothly when the grays can't be followed (error over 0.5), as for a LUT with
  a log output, whose curve no OpenDRT tonescale has.
- Not used for a LUT within 0.3 ΔE of a stock preset (it gets that preset back), or when `freeze`
  names the tonescale or gray.
- Results: largest difference between a pair's settings, in % of a slider's range, over three
  pairs of near-twins: 100, 82, 50 → 9, 12, 5. Mean ΔE2000 over ten LUTs 1.29 → 1.28 (each within
  −0.27…+0.13). Nine LUTs not used for tuning: eight within −0.10…+0.07; the ninth, with a log
  output, led to the loosening above.
- It doesn't make *look* values agree. How a pair's saturation compares under other tonescales
  (D69) got better for one pair, worse for one and stayed for one, within the scatter of fits.

## D71 — The look starts from one place, too (user request 2026-12-31)
- After D70 near-twins agreed on the tonescale but not on the look: the refinement started from
  the three stock looks closest to each LUT, which differ between twins, and OpenDRT's look
  sliders overlap as its tonescale ones do.
- **One start:** the mean of the nine stock looks (a module a look has off counts as zero
  strength), with the tonescale from D70. No choice, so nothing to fall either side of.
- **A light hold** to it in the look and Hue Shaping fits (10 ΔE per slider range, over the
  whole sample set), and a firmer pull of Film Layers' refit to the look it starts from (3, was 0.3).
- Three pairs of near-twins, 0.25.0 → now. Mean difference of a look slider, % of its range:
  23, 22, 13 → 7, 14, 9. Saturation disagreement (D69, 95th percentile) under Umbra: 20, 15, 14 →
  15, 13, 15 %; over the 13 stock tonescales: 17, 11, 9 → 12, 10, 9 %.
- Mean ΔE2000 over ten LUTs 1.28 → 1.27, each within −0.11…+0.07; nine LUTs not used for tuning:
  one 0.46 closer, the others within ±0.04. One start instead of three also saves time.
- Tried: holds of 30 in every stage: sliders agree better (6–9 %), match 1.27 → 1.42, saturation no
  more alike. About 13 % under Umbra looks like the floor of this method. Starting from
  Standard or Colorful instead of the mean: the same within the scatter.
- *Smoothing* multiplies the holds, Film Layers' included (Light 3×, Strong 7×). Its own pull was
  too weak to matter. On two LUTs: look sliders at an end of their range 13 and 11 of 44 → 4 and 3
  with Strong, for 0.08 and 0.13 ΔE.
- Frozen values (e.g. brilliance) are still the closest stock preset's. `starts` only counts
  where D70's tonescale isn't used.

## D72 — Look, tonescale and tint are interchangeable (user request 2027-01-01)
- "All things can be interchangeable; start from that, then work within how OpenDRT works."
  D69–D71 tried to *train* looks to survive OpenDRT's coupling of saturation to tonescale: each
  fit had to satisfy 14 tonescales with one set of sliders, lost match, and stopped at about 13 %
  saturation disagreement between near-twins. The coupling is now taken out where it arises.
- **Tonescale swap** (`swap.rs`, `writer_swap.rs`): a LUT Match look always runs with its own
  tonescale L. To show it with T, a pixel at level n moves to the exposure where L gives the
  brightness T gives here, `q = L⁻¹(T(n + Offset of T))`, before Hue Shaping's film layers. This
  is D69's target built into the rendering, so nothing needs fitting. Level: OpenDRT's norm in the
  Standard look's rendering space, as D69. All of OpenDRT's curves invert in closed form.
- **Peak:** L and T reach it at different exposures, and L⁻¹ runs off to infinity there. The
  brightness looked up bends under the peak above about 0.9 of it (a 32-norm), and the rest is
  put back on the display light.
- **Offset** is neutral light in the scene, so it also desaturates shadows, which is part of the
  look. Tried: T's Offset in place of L's (mean error under Umbra 1.39 ΔE2000 over six presets;
  brightness of pure colours fell by up to 1 % near black with a tonescale fitted to a log
  output); L's Offset throughout (1.16, but where T lifts black, noise in it turns into colour and
  the same fall shows). Now: black is all neutral, and from there the neutral light goes to L's
  Offset, rising freely but falling at most 0.1 per unit of level (1.36). Faster falls come
  closer (0.2: 1.26, 0.4: 1.18), but pure colours then start to darken slightly as exposure rises.
- **No artifacts:** both the coloured and the neutral part of q rise with n (the latter may fall by a tenth),
  so no two colours meet and every channel of a colour in P3 rises with exposure; tested for pairs of
  61 tonescales, corners of the fitted range included. Scanned: 14 fitted
  presets of display looks, over ARRI LogC3's gamut, with the 13 stock tonescales and each other's: no folds and no falling
  brightness in SDR, and no sharper than with their own beyond a few per cent. The folds first reported
  here at 1000 nits were the scan's mistake (D73); there are none in HDR either.
- **Tone Tint** works on OpenDRT's tonescale level, so on another look a tint slid to another
  brightness. A tint from another preset now takes the level at which its own tonescale shows
  the brightness shown here.
- **Hue Shaping is part of the look.** They are fitted together (Film Layers refit the look
  values), so a shaping on another look never meant anything. The menu keeps USE LOOK PRESET and Off.
- Stock looks are untouched: there the coupling is OpenDRT's design. A preset's own entry in the
  Tonescale Preset menu is its own tonescale and isn't swapped.
- **Fitting** only needs the look's own tonescale again. D69's terms, weight and setting are gone;
  the final fold check under the 13 tonescales stays, and so does the report's error under each.
- Results. Six presets of near-twins, 0.26.0 → now, mean ΔE2000 over the 13 stock tonescales:
  1.47 → 1.21. Saturation disagreement under Umbra (95th percentile) 15, 13, 15 → 15, 10, 15 %; it is 11, 8, 7 %
  with their own tonescales, so that much is the fits themselves. Without refitting, a pair
  saved before D69: 29 → 17 %, 2.31 → 2.04 ΔE under Umbra. With their own tonescale, nine LUTs not used for
  tuning: 1.30 → 1.12 on average.

## D73 — Presets work in HDR (user request 2027-01-01)
- "All presets must work in HDR." D72's scan had reported folds in HDR, for stock looks as well.
- **They weren't folds**, but three faults in the scan, all of which SDR hides:
  1. "Rec.2020 (P3 Limited)" clips to P3 before it converts to Rec.2020, so a clipped channel doesn't
     show as 0 in the codes, and its flat determinant was taken for a fold (up to 1,985 points, at
     100 nits just as at 1000). The scan now looks at the same colours as P3.
  2. Codes within 0.2 % of peak white are skipped; for PQ that was code 1 (10,000 nits), not the display's peak.
  3. A channel at 0 in a colour 5–8 stops over moves the codes by less than f32 resolves, and rounding
     decided the sign. Such a channel is now measured again with a step 7.5 times as long (at 10 and 30
     times 1e-3 the results agree, and are positive).
- **Result:** colours in the gamut of ARRI's LogC3 (AWG3): no folds for eight saved and six new presets and
  the stock looks at 203, 600 and 1000 nits, with each preset under all 13 stock tonescales, and no falling
  brightness. (One stock look, Base, folds four points on Rec.709.) Over all of DaVinci Wide Gamut, at its very edge and 6 stops or
  more over, two of the nine stock looks have 4–6 points at 1000 nits; the new presets none with their own
  tonescale, and at most one of 117,000 with another.
- The faults did harm: fits to Rec.2020 HDR LUTs bent colours away from the phantom folds. Two such LUTs:
  mean ΔE ITP 4.45 → 3.69 and 6.11 → 5.19, in 46 and 58 s instead of 165 and 90.
- **SDR presets in HDR** change as OpenDRT's own looks do: at the same exposure, median hue shift at middle
  gray 0.7–2.2° (stock looks 0–4.4°), one stop up 2.9–6.4° (0–7.9°), two stops up 4.6–10.4° (0–10.7°);
  median chroma 1.06–1.14 times SDR's at middle gray (1.00–1.18).
- **Checked from now on, not assumed.** A preset is fitted for its LUT's display only. The fold guard and
  Film Layers now also scan HDR (1000 nits, the most the DCTL's slider gives; P3, whose colours
  Rec.2020 shares), with the same force as the LUT's own display. TPS3D may not add any.
- **Rec.709 is best effort:** Film Layers work against folds there as well, and the report counts them,
  but Hue Shaping isn't given up for it. Requiring it cost one LUT its Hue Shaping (1.00 → 2.55 ΔE).
- Cost in match: nine LUTs not used for tuning 1.12 → 1.16 on average; six Cinema presets 1.22 → 1.24.
- **Tonescales in Film Layers' last check.** LUTs with a log output stay dark, so a brighter
  tonescale asks such a look for its colour at exposures it was never fitted at, where it can fold.
  If a fit fails for that, it is run again working against it; if that fails too, the match is kept
  without it and the report names the tonescales that fold.
- The written DCTL is now compared with the port at 400 and 1000 nits as well; before, LUT Match
  presets were only compared at 100.

## D74 — Refit: saved presets fitted again (0.28.0)
Every version fits better, but a saved preset stayed as it was unless its LUTs were picked again.

- **A preset remembers its LUTs** (`luts`: paths, stages, spaces, the film log a print was fed).
  They are left out of exported files: a path says where on a computer, and often for which show.
- **Older presets** are traced by name: the same path; the same file name in the user's folders;
  the files named in the saved batch run; the report's LUT name; then the stock names a pair's name is made of.
- **A name is not proof.** The report's gray axis is measured again on the LUT found; if any gray differs by more
  than 0.2 in L\*, a\* or b\*, the row says it is a different LUT and it is only used if ticked.
- **Old and new are measured alike**: the saved look is scored on the same samples, with the same metric and
  the same safety checks as the new fit. The errors in an old report aren't used; versions measured differently.
- **Nothing is replaced unasked.** New fits that are worse by more than 0.05 (the fit's own scatter) or fail a check
  are not ticked. Replacing keeps the name and the place in the DCTL's menus, because a grade stores the
  position, and copies the old file to `opendrt-presets-replaced` beside the library.
- Presets of the same LUTs are fitted once; the panel says their new fits are the same.
- Ten presets on hand (six LUT pairs): all traced and proven; mean ΔE2000 1.06–3.06 → 1.04–1.45, none worse.

## D75 — Day-for-night LUTs (0.28.1)
A day-for-night LUT puts 18% gray at 0.2–0.5 nits on purpose. Batch skipped such LUTs as mismatched, and
the fit stopped at 3 nits, the lower end of OpenDRT's Display Grey Luminance slider.

- **The fit's gray limits follow the LUT** when its own 18% gray is under 3 nits: from a third of it to three times
  it (at least 3 nits). Normal LUTs keep 3–25, so their fits don't change. A preset stores its gray as a factor on the
  slider (`lg_scale`), so the DCTL needs nothing new, and the slider works from there.
- **Dark is a note, not a mismatch**, from 0.05% to 3% of the display's peak (with nothing clipped between the stages).
  The cost: a wrong pairing that lands there is now fitted instead of skipped, so the note says what to check
  unless the file's name says day for night (`D4N`). Blacker, too bright, or clipped is still skipped.
- Checked: the DCTL against the port with a 0.13-nit preset, every pair of tonescales with four dark ones (grays exact,
  levels only rise), and three strengths of a day-for-night print behind two negatives: mean ΔE2000 0.87–1.14,
  no folds on the LUT's display, in HDR or in Rec.709.
- A day-for-night look under a normal tonescale is as bright as that tonescale, and its tonescale darkens any look: the
  darkness is the tonescale's (D72).
