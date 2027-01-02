// Typed wrappers around the Rust commands (app/src-tauri/src/lib.rs).
// In a plain browser (`npm run dev` without Tauri) a development mock answers instead.

import { invoke as tauriInvoke } from "@tauri-apps/api/core";

export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

let mockInvoke: ((cmd: string, args?: Record<string, unknown>) => Promise<unknown>) | null = null;

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (inTauri) return tauriInvoke<T>(cmd, args);
  if (import.meta.env.DEV) {
    mockInvoke ??= (await import("./mock")).mockInvoke;
    return mockInvoke(cmd, args) as Promise<T>;
  }
  throw new Error("LUT Matrix must run inside its app window");
}

/* ---------- types (mirror the Rust serde output) ---------- */

export type CameraId = string;
export type Cat = "Bradford" | "Cat02" | "None";
export type Gamut = "rec709" | "p3_d65" | "p3_d60" | "p3_dci" | "rec2020";
export type Transfer = { kind: "gamma"; gamma: number } | { kind: "pq"; peak_nits: number };
export type Confidence = "high" | "medium" | "low" | "none";
export type Metric = "auto" | "delta_e2000" | "delta_e_itp";

export type CineonGamut = "rec709" | "p3_d65" | "rec2020" | "da_vinci_wide_gamut" | "arri_wide_gamut3";
export interface InputSpace {
  id: CameraId;
  arri_ei: number;
  white_cat: Cat;
  /** Primaries of a Cineon input (absent in older presets: rec709). */
  cineon_gamut?: CineonGamut;
}
export interface OutputSpace {
  gamut: Gamut;
  transfer: Transfer;
  sdr_peak_nits: number;
}
export interface Guess<T> {
  value: T;
  confidence: Confidence;
  certainty: number;
  reasons: string[];
  alternatives: [T, number][];
}
export interface Detection {
  input: Guess<InputSpace>;
  output_gamut: Guess<Gamut>;
  output_transfer: Guess<Transfer>;
  probe: {
    input_code: number;
    output_code: [number, number, number];
    output_nits: number;
    expected_nits: number;
    stops_from_expected: number;
  } | null;
  middle_gray_hint: [number, string] | null;
  notes: string[];
}
export interface LoadedLut {
  path: string;
  file_name: string;
  describe: string;
  title: string | null;
  output_range: [number, number];
  warnings: string[];
  detection: Detection;
  input: InputSpace;
  input_name: string;
  output: OutputSpace;
}

export interface Settings {
  interpolation: "tetrahedral" | "trilinear";
  anchor: "scene_linear" | "display_target";
  scene_middle_gray: number;
  display_middle_gray_nits: number | null;
  hues: number;
  saturations: number[];
  ring_limit: "camera_and_display" | "camera";
  bracket_stops: number;
  normalize_exposure: boolean;
  white_mode: "d65" | "preserve_lut";
  cat: Cat;
  metric: Metric;
  refine: boolean;
  neutral_weight: number | null;
  lock_neutral: boolean;
  clip_low_code: number;
  clip_high_margin: number;
}

export const defaultSettings: Settings = {
  interpolation: "tetrahedral",
  anchor: "scene_linear",
  scene_middle_gray: 0.18,
  display_middle_gray_nits: null,
  hues: 36,
  saturations: [0.25, 0.5, 0.75, 0.95],
  ring_limit: "camera_and_display",
  bracket_stops: 0,
  normalize_exposure: true,
  white_mode: "d65",
  cat: "Bradford",
  metric: "auto",
  refine: true,
  neutral_weight: null,
  lock_neutral: false,
  clip_low_code: 0.0005,
  clip_high_margin: 0.001,
};

export interface HueError {
  hue_deg: number;
  name: string;
  mean: number;
  max: number;
}
export interface FitStats {
  metric: Metric;
  n: number;
  mean: number;
  rms: number;
  p95: number;
  max: number;
  neutral: number;
  neutral_duv: number;
  worst_hues: HueError[];
}
export type SampleKind = { kind: "neutral" } | { kind: "hue"; hue_deg: number; saturation: number };
export interface SampleReport {
  kind: SampleKind;
  stops: number;
  status: "ok" | "outside_camera_gamut" | "outside_lut_domain" | "clipped_output";
  error_ls: number | null;
  error_refined: number | null;
  swatch_input: string;
  swatch_lut: string;
  swatch_target: string;
  swatch_matrix: string;
}
export interface Diagnostic {
  severity: "info" | "warning";
  code: string;
  message: string;
}
export interface ReferenceReport {
  name: string;
  input_name: string;
  output_name: string;
  stats_alone: FitStats;
  stats_colorimetric: FitStats;
  gain_percent: number;
  gray_offset_stops: number;
}
export type Mat3 = [[number, number, number], [number, number, number], [number, number, number]];
export interface Analysis {
  version: string;
  input: InputSpace;
  input_name: string;
  output: OutputSpace;
  output_name: string;
  settings: Settings;
  metric: Metric;
  m_xyz: Mat3;
  m_xyz_ls: Mat3;
  m_xyz_refined: Mat3 | null;
  stats_ls: FitStats;
  stats_refined: FitStats | null;
  lut_white_xy: { x: number; y: number };
  lut_white_duv_from_d65: number;
  anchor_stops: number;
  display_middle_gray_nits: number;
  display_middle_gray_source: string;
  gray_out_nits: number;
  stops_from_display_middle_gray: number;
  contrast_at_gray: number;
  samples_used: number;
  samples_skipped: [string, number][];
  samples: SampleReport[];
  diagnostics: Diagnostic[];
  reference: ReferenceReport | null;
}

export interface CameraEntry {
  id: CameraId;
  name: string;
  gamut_name: string;
  has_ei: boolean;
  /** Cineon: the primaries are a choice. */
  has_gamuts: boolean;
}
export interface Catalog {
  cameras: CameraEntry[];
  gamuts: [Gamut, string][];
  arri_eis: number[];
  cineon_gamuts: [CineonGamut, string][];
  pq_peaks: number[];
}
export interface AppInfo {
  version: string;
  os: string;
  data_dir: string | null;
  presets_dir: string | null;
}

/** Tone Tint (D50): log2 Bradford gains from D65 at one-stop levels (tsn_const 2^-9 … 1). */
export interface ToneTint {
  lg: [number, number, number][];
}
/** Hue Shaping coefficients: c[band][i] = (S, H, L) (D52). */
export interface HueShape {
  c: [number, number, number][][];
  /** Film layers and polynomials (D57), absent when fitted without them. */
  layers?: object | null;
  /** The TPS3D part (D56), absent when fitted without it. */
  spline?: { radius: number } | null;
}
export interface GrayPoint {
  stops: number;
  nits: number;
  l: number;
  a: number;
  b: number;
  /** u′v′ distance from D65. */
  duv: number;
}
export interface MatchSettings {
  interpolation: "tetrahedral" | "trilinear";
  metric: Metric;
  ring_gamut: CameraId | null;
  freeze: string[];
  regularization: number;
  max_iterations: number;
  starts: number;
  creative_whites: number[];
  auto_freeze_brilliance: boolean;
  /** Carry the LUT's gray-axis tint as a Tone Tint (creative white then stays D65). */
  tone_tint: boolean;
  /** Add Hue Shaping: per-hue chroma, hue and brightness, with its own menu in the DCTL. */
  hue_shape: boolean;
  /** Hue Shaping's film layers and polynomials: hue warping that changes with exposure and
   * saturation, proven free of folds. */
  hue_layers: boolean;
  /** A TPS3D spline on top: closer still, heavy to render. */
  tps3d: boolean;
  /** Keep Hue Shaping from adding noise: 0 off, 1 default, 2 stricter. */
  hue_shape_noise: number;
  /** Never let brightness noise exceed this many times the LUT's (1.2, 1.1, 1.0); null: no cap. */
  noise_cap: number | null;
  /** Refit away folds (neighbouring colours swapping order) the fit leaves. */
  fold_guard: boolean;
  threads: number;
}
export const defaultMatchSettings: MatchSettings = {
  interpolation: "tetrahedral",
  metric: "auto",
  ring_gamut: null,
  freeze: [],
  regularization: 0,
  max_iterations: 150,
  starts: 3,
  creative_whites: [2, 1, 3],
  auto_freeze_brilliance: true,
  tone_tint: true,
  hue_shape: true,
  hue_layers: true,
  tps3d: false,
  hue_shape_noise: 1,
  noise_cap: null,
  fold_guard: true,
  threads: 0,
};
export interface Score {
  mean: number;
  weighted_mean: number;
  p95: number;
  max: number;
  /** Mean over the gray ramp only (absent in reports saved before 0.2). */
  gray_mean?: number;
}
export interface OpenDrtMatch {
  lut_name: string | null;
  input: InputSpace;
  output: OutputSpace;
  metric: Metric;
  config: { grey_nits: number; grey_scale: number; look: Record<string, number>; tone_tint?: ToneTint | null; hue_shape?: HueShape | null };
  start: { look: number; tonescale: number; creative_white: number; description: string; score: number };
  stock: Score;
  best_preset: Score;
  fitted: Score;
  /** Mean error under each stock tonescale, against the LUT's colour at that brightness
   * (absent in older reports). */
  tonescales?: [string, number][];
  samples_used: number;
  samples_total: number;
  frozen: string[];
  /** The LUT's gray axis, whole stops (absent in older reports). */
  gray_axis?: GrayPoint[];
  /** The fitted OpenDRT's gray axis at the same exposures (absent in older reports). */
  gray_axis_fitted?: GrayPoint[];
  safety: {
    finite_in_range: boolean;
    reversals: { colour: string; at_stops: number; drop_percent: number }[];
    roughness: number;
    stock_roughness: number;
    /** Folds on the fold scan grid, and the fewest for a stock look (absent in older reports). */
    folds?: number;
    stock_folds?: number;
    /** Folds on other displays (HDR, Rec.709), by name; absent in older reports. */
    other_displays?: [string, number][];
  };
  /** The fit's noise against the LUT's (absent in older reports). */
  noise?: NoiseReport | null;
  /** The LUT's white (its brightest gray) and the fitted preset's (absent in older reports). */
  white?: [WhiteReading, WhiteReading] | null;
  notes: string[];
  seconds: number;
  /** Steps taken from an earlier fit with the same LUT (absent in older reports). */
  reused?: string[];
}
export interface WhiteReading {
  x: number;
  y: number;
  nits: number;
  /** "D50", "D55", "D60", "D65" or "DCI", if it is one of those. */
  name: string | null;
  duv: number;
}
/** The same camera noise through the fit, times the LUT's: 1 = as noisy, below = quieter.
 * Everything after `colour_max` is absent in reports from before 0.20. */
export interface NoiseReport {
  brightness_p95: number;
  brightness_max: number;
  colour_p95: number;
  colour_max: number;
  brightness_median?: number | null;
  colour_median?: number | null;
  /** The colour with the largest brightness noise, as the LUT shows it. */
  worst?: { stops: number; colour: string; lab: [number, number, number] } | null;
  by_stop?: { stops: number; brightness_median: number; brightness_max: number; colour_median: number; colour_max: number }[];
  /** Stock OpenDRT's brightness noise: 95th percentile and worst. */
  stock_brightness?: [number, number] | null;
}
export interface PresetRow {
  name: string;
  /** The day it was saved or last replaced. */
  created: string;
  /** It has a fit report, so its LUT can be fitted again. */
  refittable: boolean;
  source_lut: string;
  grey_nits: number;
  error: [string, number] | null;
  stock_error: number | null;
  /** Brightness noise against the LUT's: 95th percentile and worst. */
  noise: [number, number] | null;
  notes: string[];
}
export interface PresetList {
  dir: string;
  presets: PresetRow[];
  problems: string[];
}

/* ---------- refit: saved presets fitted again (D74) ---------- */

/** Where a preset's LUTs are. */
export interface RefitRow {
  name: string;
  /** different: files of that name, but not the LUT the preset was fitted to. */
  status: "ready" | "different" | "missing" | "never";
  why: string | null;
  paths: string[];
  files: string[];
  /** The LUT's grays were compared with the preset's report. */
  proved: boolean;
  /** The same for presets of the same LUTs. */
  key: string | null;
}
export interface RefitSide {
  mean: number;
  p95: number;
  gray: number;
  folds: number;
  safe: boolean;
}
export interface RefitResult {
  name: string;
  metric: string | null;
  before: RefitSide | null;
  after: RefitSide | null;
  noise: number | null;
  seconds: number;
  notes: string[];
  error: string | null;
}
export interface RefitProgress {
  done: number;
  total: number;
  result: RefitResult;
}
export interface RefitSaved {
  /** (the preset refitted, the name its new fit has now). */
  saved: [string, string][];
  problems: string[];
}

/* ---------- batch: every negative × every print, plus full LUTs ---------- */

export type Stage = "negative" | "print" | "full";
/** The film log a print takes (DECISIONS D63). */
export type FeedKind = "cineon" | "adx10" | "film_log";
/** What a LUT measured as (DECISIONS D37). */
export interface StageMeasure {
  stage: Stage;
  slope: number;
  per_stop: boolean;
  reason: string;
}
export interface StockNames {
  looks: Record<string, string>;
  variants: Record<string, string>;
  flags: Record<string, string>;
  negatives: Record<string, string>;
}
export interface BatchItem {
  id: number;
  stage: Stage;
  path: string;
  file: string;
  name: string;
  name_edited: boolean;
  input: InputSpace;
  output: OutputSpace;
  include: boolean;
  measured: StageMeasure;
  /** The film log a print says it takes; null: nothing says. */
  feed: FeedKind | null;
  auto_name: string;
  variant: string | null;
  variant_word: string | null;
  flags: string[];
}
export interface PairCheck {
  gray_nits: number;
  negative_out: [number, number];
  print_in: [number, number];
  outside_percent: number;
  ok: boolean;
  problems: string[];
  /** 18% gray is far darker than normal: fine for day for night (D75). */
  dark?: string | null;
}
export interface PairSummary {
  name: string;
  negative: string;
  print: string;
  /** A full LUT matched on its own (`print` is its name, `negative` is empty). */
  full: boolean;
  /** A print matched on its own: what it was fed. */
  print_input: string | null;
  check: PairCheck;
  error: string | null;
  metric: string | null;
  stock: number | null;
  best_preset: number | null;
  fitted: number | null;
  p95: number | null;
  gray: number | null;
  grey_nits: number | null;
  start: string | null;
  safety_ok: boolean | null;
  noise: NoiseReport | null;
  notes: string[];
}
export interface BatchView {
  items: BatchItem[];
  results: PairSummary[];
  running: boolean;
  folder: string | null;
  names_path: string | null;
}
export interface BatchItemUpdate {
  id: number;
  name?: string;
  stage?: Stage;
  input?: InputSpace;
  output?: OutputSpace;
  include?: boolean;
}
export interface BatchProgress {
  done: number;
  total: number;
  pair: PairSummary;
}

/** Calls `f` for every `batch-pair` event (a pair finished); returns the unlisten function. */
export const onBatchPair = (f: (p: BatchProgress) => void) => on("batch-pair", f);
/** The same for `refit-one` (a preset was fitted again). */
export const onRefitOne = (f: (p: RefitProgress) => void) => on("refit-one", f);

async function on<T>(name: string, f: (p: T) => void): Promise<() => void> {
  if (!inTauri) {
    const h = (e: Event) => f((e as CustomEvent<T>).detail);
    window.addEventListener(name, h);
    return () => window.removeEventListener(name, h);
  }
  const { listen } = await import("@tauri-apps/api/event");
  return listen<T>(name, (e) => f(e.payload));
}

/* ---------- commands ---------- */


/* ---------- chart matching ---------- */

export type LogCurveJson = { curve: string; ei?: number };
export type StillGamut = string;
export interface StillSpace {
  curve: LogCurveJson;
  gamut: StillGamut;
}
export type Orientation = "rot0" | "rot90" | "rot180" | "rot270" | "mirror0" | "mirror90" | "mirror180" | "mirror270";
export type ChartEdition = "after2014" | "before2014";
export interface ChartCatalog {
  curves: { curve: LogCurveJson; name: string }[];
  gamuts: [StillGamut, string][];
  orientations: [Orientation, string][];
  editions: [ChartEdition, string][];
  patch_names: string[];
  looks: string[];
  tonescales: string[];
  displays: [number, string][];
  extensions: string[];
}
export interface ImageInfo {
  format: string;
  sample_type: string;
  float: boolean;
  max_code: number;
  width: number;
  height: number;
}
export interface LoadedStill {
  path: string;
  file_name: string;
  info: ImageInfo;
  found: number;
}
export interface ChartFitSettings {
  model: "matrix" | "matrix_tone" | "tps" | "matrix_tps" | "mixer" | "nodes";
  exposure: "match" | "keep";
  lock_neutral: boolean;
  neutral_weight: number;
  restraint: number;
  /** Equal RGB stays equal (clipped white stays white); replaces the neutral lock. */
  preserve_neutrals: boolean;
  /** TPS3D: the colour patches the spline goes through. */
  tps_patches: "all" | "primaries";
  tps_smoothing: number;
  /** RGB Mixer: Resolve's Preserve Luminance; what the node works on. */
  mixer_preserve: boolean;
  mixer_space: "di" | "linear";
  /** Noise-aware fitting: 0 = off … 1 = strong (1.5 in the app's Strong). */
  noise: number;
  /** How much colour noise counts against brightness noise (0 … 1). */
  noise_colour: number;
}
export interface HighlightSettings {
  enabled: boolean;
  /** DI code value; null = measured from the still. */
  clip_di: number | null;
  softness: number;
  strength: number;
}
export const defaultHighlights: HighlightSettings = { enabled: false, clip_di: null, softness: 1, strength: 1 };
/** Gamut compression after the correction (DCTL and preview). */
export interface GamutSettings {
  enabled: boolean;
  /** Where compression starts (0.5 … 0.98); null = just above the chart's colours. */
  threshold: number | null;
}
export const defaultGamut: GamutSettings = { enabled: true, threshold: null };
export interface ChartGamut {
  enabled: boolean;
  threshold: number;
  auto_threshold: number;
  chart_reach: number;
  limits: [number, number, number];
  /** Share of the still's pixels pushed outside the gamut, before / with compression. */
  outside: number;
  outside_after: number;
}
export type ClipSource = "set" | "measured" | "brightest" | "default";
export interface Highlights {
  enabled: boolean;
  clip_di: number;
  source: ClipSource;
  measured_di: number;
  measured_source: ClipSource;
  softness: number;
  strength: number;
}
export interface ChartSettings {
  edition: ChartEdition;
  space: StillSpace | null;
  orientation: Orientation | null;
  corners: [[number, number], [number, number], [number, number], [number, number]] | null;
  sample_size: number;
  exclude: number[];
  clip_fraction: number;
  mirrors: boolean;
  fit: ChartFitSettings;
  highlights: HighlightSettings;
  gamut: GamutSettings;
  /** The DCTL's white balance checkbox starts on. */
  white_balance: boolean;
}
export const defaultChartFit: ChartFitSettings = {
  model: "matrix",
  exposure: "match",
  lock_neutral: true,
  neutral_weight: 2,
  restraint: 0,
  preserve_neutrals: false,
  tps_patches: "all",
  tps_smoothing: 0,
  mixer_preserve: true,
  mixer_space: "di",
  noise: 0,
  noise_colour: 0.5,
};
export interface PatchSample {
  mean: [number, number, number];
  std: [number, number, number];
  /** Pixel noise covariance as stored (from neighbouring pixels). */
  noise: Mat3;
  low_clip: [number, number, number];
  high_clip: [number, number, number];
  n: number;
}
export interface PatchReport {
  index: number;
  name: string;
  centre: [number, number];
  sample_box: [number, number][];
  sample: PatchSample;
  clipped_low: boolean[];
  clipped_high: boolean[];
  rolled_off: boolean[];
  excluded: boolean;
  used: boolean;
  reason: string | null;
  xyz: [number, number, number];
  target: [number, number, number];
  corrected: [number, number, number];
  de_before: number;
  de_after: number;
  swatch_measured: [number, number, number];
  swatch_target: [number, number, number];
  swatch_corrected: [number, number, number];
}
export interface CurveFit {
  curve: LogCurveJson;
  slopes: [number, number, number];
  rms_stops: number;
  score: number;
}
export interface ChartMixer {
  rows: [number, number, number][];
  space: "di" | "linear";
  preserve_luminance: boolean;
}
export interface ChartFit {
  settings: ChartFitSettings;
  m_xyz: Mat3;
  m_dwg: Mat3;
  tone: { power: [number, number, number]; black: [number, number, number] } | null;
  exposure_ratio: number;
  neutral_gain: number;
  de_before: number[];
  de_after: number[];
  mean_before: number;
  mean_after: number;
  max_after: number;
  neutral_after: number;
  used: number;
  /** The camera's mid gray in linear DWG, green = 1. */
  gray_dwg: [number, number, number];
  /** White balance gains in linear DWG (green = 1), before the matrix. */
  wb_gains: [number, number, number];
  m_xyz_after_wb: Mat3;
  m_dwg_after_wb: Mat3;
  tps: { centres: number[][]; weights: number[][]; affine: number[][]; smoothing: number } | null;
  /** TPS3D: mean ΔE2000 of the 3×3 matrix model on the same chart. */
  mean_matrix: number;
  /** TPS3D: each patch predicted by a spline fitted without it; the same for the matrix. */
  tps_check: number | null;
  matrix_check: number | null;
  mixer: ChartMixer | null;
  /** The node chain: linear Gain + Saturation, then the RGB Mixer. */
  chain: { gains: [number, number, number]; saturation: number; luma: [number, number, number]; mixer: ChartMixer } | null;
  /** Noise at mid gray after the correction, times the still's own. */
  noise: ChartNoise | null;
  notes: string[];
}
export interface ChartNoise {
  brightness: number;
  colour: number;
  channels: [number, number, number];
  wb_brightness: number;
  wb_colour: number;
  wb_channels: [number, number, number];
  patch: number;
  measured: boolean;
}
export interface ChartAnalysis {
  file_name: string;
  image: ImageInfo;
  placement: { h: Mat3; orientation: Orientation };
  placement_source: "detected" | "manual";
  detected_patches: number;
  pitch_px: number;
  alternatives: { orientation: Orientation; score: number }[];
  space: StillSpace;
  space_detected: boolean;
  guess: {
    space: StillSpace;
    curve_confidence: Confidence;
    gamut_confidence: Confidence;
    reasons: string[];
    curves: CurveFit[];
  };
  edition: ChartEdition;
  target_name: string;
  patches: PatchReport[];
  fit: ChartFit | null;
  fit_error: string | null;
  highlights: Highlights;
  gamut: ChartGamut;
  white_balance: boolean;
  notes: string[];
}
/** How previews are shown: simple Rec.709, or through OpenDRT (look and tonescale). */
export type PreviewDisplay = { kind: "simple" } | { kind: "open_drt"; look: number; tonescale: number };
export interface ChartPreview {
  data_url: string;
  width: number;
  height: number;
  scale: number;
}
export interface OdrtChartSettings {
  look: number;
  tonescale: number;
  display_encoding: number;
  fit_tone: boolean;
  after_matrix: boolean;
  regularization: number;
  max_iterations: number;
  threads: number;
}
export const defaultOdrtChart: OdrtChartSettings = {
  look: 0,
  tonescale: 0,
  display_encoding: 0,
  fit_tone: true,
  after_matrix: true,
  regularization: 6,
  max_iterations: 80,
  threads: 0,
};
export interface OdrtScore {
  mean: number;
  max: number;
  neutral: number;
  per_patch: number[];
}
export interface OdrtChartFit {
  source: string;
  target: string;
  base: string;
  settings: OdrtChartSettings;
  config: { grey_nits: number };
  before: OdrtScore;
  after: OdrtScore;
  used: boolean[];
  swatch_target: [number, number, number][];
  swatch_before: [number, number, number][];
  swatch_after: [number, number, number][];
  frozen: string[];
  safety: { finite_in_range: boolean; reversals: { colour: string; at_stops: number; drop_percent: number }[]; roughness: number; stock_roughness: number; folds?: number; stock_folds?: number; other_displays?: [string, number][] };
  notes: string[];
  seconds: number;
}

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),
  catalog: () => invoke<Catalog>("catalog"),
  loadLut: (path: string) => invoke<LoadedLut>("load_lut", { path }),
  initialFile: () => invoke<string | null>("initial_file"),
  analyze: (req: {
    path: string;
    input: InputSpace;
    output: OutputSpace;
    settings: Settings;
    middle_gray_hint: number | null;
    through: { path: string; input: InputSpace; output: OutputSpace } | null;
  }) => invoke<Analysis>("analyze", { req }),
  defaultDctlName: (path: string) => invoke<string>("default_dctl_name", { path }),
  exportDctl: (dctlPath: string) => invoke<{ dctl: string; json: string; txt: string }>("export_dctl", { dctlPath }),
  matrixText: () => invoke<string>("matrix_text"),
  loadPrefs: () => invoke<unknown>("load_prefs"),
  savePrefs: (prefs: unknown) => invoke<void>("save_prefs", { prefs }),
  opendrtFit: (req: { path: string; input: InputSpace; output: OutputSpace; settings: MatchSettings }) =>
    invoke<OpenDrtMatch>("opendrt_fit", { req }),
  presetsList: () => invoke<PresetList>("presets_list"),
  defaultPresetName: (path: string) => invoke<string>("default_preset_name", { path }),
  presetExists: (name: string) => invoke<boolean>("preset_exists", { name }),
  presetSave: (name: string, replace: boolean) => invoke<string>("preset_save", { name, replace }),
  presetRemove: (name: string) => invoke<void>("preset_remove", { name }),
  presetRename: (name: string, newName: string) => invoke<string>("preset_rename", { name, newName }),
  presetImport: (paths: string[], replace: boolean) => invoke<string[]>("preset_import", { paths, replace }),
  presetExport: (name: string, path: string) => invoke<void>("preset_export", { name, path }),
  opendrtBuild: (names: string[], path: string) => invoke<string>("opendrt_build", { names, path }),
  batchState: () => invoke<BatchView>("batch_state"),
  batchAdd: (paths: string[], stage: Stage | null = null) => invoke<BatchView>("batch_add", { paths, stage }),
  batchUpdate: (updates: BatchItemUpdate[]) => invoke<BatchView>("batch_update", { updates }),
  batchRemove: (ids: number[]) => invoke<BatchView>("batch_remove", { ids }),
  stockNamesGet: () => invoke<StockNames>("stock_names_get"),
  stockNamesSet: (names: StockNames) => invoke<BatchView>("stock_names_set", { names }),
  stockNamesImport: (path: string) => invoke<StockNames>("stock_names_import", { path }),
  batchRun: (req: { settings: MatchSettings; check_only: boolean; fit_mismatched: boolean; print_feed: FeedKind | null; cineon_gamut: CineonGamut }) =>
    invoke<BatchView>("batch_run", { req }),
  batchCancel: () => invoke<void>("batch_cancel"),
  batchSave: (names: string[], replace: boolean) => invoke<string[]>("batch_save", { names, replace }),
  batchExisting: (names: string[]) => invoke<string[]>("batch_existing", { names }),
  batchExportCsv: (path: string) => invoke<void>("batch_export_csv", { path }),
  /** Find presets' LUTs (no names: every preset) in `folders`, or among `files` when given. */
  refitFind: (names: string[], folders: string[], files: string[] = []) => invoke<RefitRow[]>("refit_find", { names, folders, files }),
  refitRun: (names: string[], settings: MatchSettings) => invoke<RefitResult[]>("refit_run", { names, settings }),
  refitCancel: () => invoke<void>("refit_cancel"),
  refitSave: (names: string[], how: "replace" | "copy") => invoke<RefitSaved>("refit_save", { names, how }),
  chartCatalog: () => invoke<ChartCatalog>("chart_catalog"),
  chartLoad: (path: string) => invoke<LoadedStill>("chart_load", { path }),
  chartAnalyze: (req: { path: string; settings: ChartSettings; target: { path: string; space: StillSpace | null } | null }) =>
    invoke<ChartAnalysis>("chart_analyze", { req }),
  chartPreview: (path: string, space: StillSpace, exposureRatio: number, corrected = false, display: PreviewDisplay = { kind: "simple" }) =>
    invoke<ChartPreview>("chart_preview", { path, space, exposureRatio, corrected, display }),
  chartDefaultDctlName: (path: string) => invoke<string>("chart_default_dctl_name", { path }),
  chartExportDctl: (dctlPath: string) => invoke<string>("chart_export_dctl", { dctlPath }),
  chartMatrixText: () => invoke<string>("chart_matrix_text"),
  chartOpendrtFit: (settings: OdrtChartSettings) => invoke<OdrtChartFit>("chart_opendrt_fit", { settings }),
  chartDefaultPresetName: (path: string) => invoke<string>("chart_default_preset_name", { path }),
  chartPresetSave: (name: string, replace: boolean) => invoke<string>("chart_preset_save", { name, replace }),
};
