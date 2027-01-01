// App-wide state (Svelte 5 runes). Views read and write `app`; the remembered parts are
// saved to prefs.json in the user's app data folder (see `prefsSnapshot`).

import {
  api,
  defaultMatchSettings,
  defaultSettings,
  onBatchPair,
  onRefitOne,
  type Analysis,
  type AppInfo,
  type BatchView,
  type CineonGamut,
  type FeedKind,
  type Catalog,
  type ChartAnalysis,
  type ChartCatalog,
  type ChartFitSettings,
  type ChartPreview,
  type ChartSettings,
  type LoadedStill,
  type OdrtChartFit,
  type OdrtChartSettings,
  defaultChartFit,
  defaultHighlights,
  defaultGamut,
  defaultOdrtChart,
  type HighlightSettings,
  type GamutSettings,
  type InputSpace,
  type LoadedLut,
  type MatchSettings,
  type OpenDrtMatch,
  type OutputSpace,
  type PresetList,
  type RefitResult,
  type RefitRow,
  type Settings,
} from "./api";
import { confirmAsk, dirName, LUT_RE } from "./platform";
import { updates } from "./updates.svelte";

export type View = "matrix" | "opendrt" | "chart" | "batch" | "presets";

export interface Through {
  path: string;
  fileName: string;
  input: InputSpace;
}

export const DI_INPUT: InputSpace = { id: "da_vinci_intermediate_dwg", arri_ei: 800, white_cat: "Bradford" };

class AppState {
  info = $state<AppInfo | null>(null);
  catalog = $state<Catalog | null>(null);
  view = $state<View>("matrix");

  lut = $state<LoadedLut | null>(null);
  loadingLut = $state(false);
  input = $state<InputSpace | null>(null);
  output = $state<OutputSpace | null>(null);
  settings = $state<Settings>(structuredClone(defaultSettings));
  through = $state<Through | null>(null);
  lastDir = $state<string>("");

  analysis = $state<Analysis | null>(null);
  analyzing = $state(false);
  analysisError = $state<string | null>(null);

  match = $state<MatchSettings>(structuredClone(defaultMatchSettings));
  odrt = $state<OpenDrtMatch | null>(null);
  odrtForLut = $state<string | null>(null);
  /** What `odrt` was fitted with (`odrtSetup`), to tell when the settings on screen have moved on. */
  odrtWith = $state<string | null>(null);
  odrtRunning = $state(false);
  /** When the running match started (ms). */
  odrtStarted = $state(0);
  odrtError = $state<string | null>(null);
  /** The name typed for the fit on screen. */
  odrtName = $state("");

  presets = $state<PresetList | null>(null);

  /** The batch (negatives × prints) as the backend has it. */
  batch = $state<BatchView | null>(null);
  /** The run in progress: pairs done / total, when it started, the latest pair. */
  batchProgress = $state<{ done: number; total: number; started: number; last: string } | null>(null);
  batchFitMismatched = $state(false);
  /** Stop was pressed; the LUT being matched is still finished. */
  batchStopping = $state(false);
  /** Results saved to the library since the run. */
  batchSaved = $state(new Set<string>());
  batchSelected = $state(new Set<string>());
  batchShowSettings = $state(false);

  /** Presets left out of the DCTL build. */
  presetsExcluded = $state(new Set<string>());

  /** Refit (D74): its panel on the Presets tab. */
  refit = $state({
    open: false,
    /** Preset names ticked, to fit again or to save. */
    ticked: new Set<string>(),
    rows: [] as RefitRow[],
    finding: false,
    results: {} as Record<string, RefitResult>,
    /** What became of each result: the name it was saved as. */
    saved: {} as Record<string, string>,
    progress: null as { done: number; total: number; started: number; current: string } | null,
    stopping: false,
    showSettings: false,
  });
  /** Folders with the user's LUTs, where Refit looks. */
  lutFolders = $state<string[]>([]);
  /** Prints on their own: the film log they are fed (null: what each LUT says, else Cineon). */
  batchPrintFeed = $state<FeedKind | null>(null);
  batchCineonGamut = $state<CineonGamut>("rec709");

  /* Chart matching. */
  chartCatalog = $state<ChartCatalog | null>(null);
  still = $state<LoadedStill | null>(null);
  loadingStill = $state(false);
  /** Per-still choices (not remembered): encoding override, orientation, corners, excluded patches. */
  chart = $state<ChartSettings>(freshChartSettings(structuredClone(defaultChartFit), "after2014", structuredClone(defaultHighlights), structuredClone(defaultGamut), true));
  /** The target: null = the published chart, else another still. */
  chartTarget = $state<LoadedStill | null>(null);
  chartAnalysis = $state<ChartAnalysis | null>(null);
  chartAnalyzing = $state(false);
  chartError = $state<string | null>(null);
  chartPreview = $state<ChartPreview | null>(null);
  /** The corrected preview (of the chart still, or of `compareStill`). */
  chartAfter = $state<ChartPreview | null>(null);
  /** What the viewer shows. */
  chartView = $state<"before" | "after" | "split">("before");
  /** Preview display: simple, or through OpenDRT with the look chosen for the preset. */
  chartDisplay = $state<"simple" | "opendrt">("simple");
  /** Another still from the same camera to look at the correction on (no chart needed). */
  compareStill = $state<LoadedStill | null>(null);
  odrtChart = $state<OdrtChartSettings>(structuredClone(defaultOdrtChart));
  odrtChartFit = $state<OdrtChartFit | null>(null);
  odrtChartRunning = $state(false);
  odrtChartStarted = $state(0);
  odrtChartName = $state("");
  odrtChartError = $state<string | null>(null);

  async openStill(path: string) {
    this.loadingStill = true;
    try {
      const s = await api.chartLoad(path);
      this.still = s;
      // Fresh per-still choices, same fit settings.
      this.chart = freshChartSettings($state.snapshot(this.chart.fit), this.chart.edition, $state.snapshot(this.chart.highlights), $state.snapshot(this.chart.gamut), this.chart.white_balance);
      this.chartAnalysis = null;
      this.chartError = null;
      this.chartPreview = null;
      this.chartAfter = null;
      this.compareStill = null;
      this.odrtChartFit = null;
      this.odrtChartError = null;
      this.odrtChartName = "";
      this.lastDir = dirName(path);
      this.view = "chart";
      if (!s.found) this.notify("No chart found automatically: click its four corner patches to place it", "error");
    } catch (e) {
      this.notify(String(e), "error");
    } finally {
      this.loadingStill = false;
    }
  }

  async openCompareStill(path: string) {
    try {
      this.compareStill = await api.chartLoad(path);
      this.chartAfter = null;
      if (this.chartView === "before") this.chartView = "split";
    } catch (e) {
      this.notify(String(e), "error");
    }
  }

  async openTargetStill(path: string) {
    try {
      this.chartTarget = await api.chartLoad(path);
    } catch (e) {
      this.notify(String(e), "error");
    }
  }

  toast = $state<{ text: string; kind: "ok" | "error" } | null>(null);
  showAbout = $state(false);
  dragging = $state(false);

  private toastTimer: ReturnType<typeof setTimeout> | undefined;

  notify(text: string, kind: "ok" | "error" = "ok") {
    this.toast = { text, kind };
    clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => this.dismissToast(), kind === "error" ? 15000 : 4000);
  }
  dismissToast() {
    clearTimeout(this.toastTimer);
    this.toast = null;
  }

  /** The LUT, spaces and settings a match would use now. */
  odrtSetup(): string {
    return JSON.stringify([this.lut?.path, this.input, this.output, this.match]);
  }

  async openLut(path: string) {
    this.loadingLut = true;
    try {
      const l = await api.loadLut(path);
      this.lut = l;
      this.input = l.input;
      this.output = l.output;
      this.analysis = null;
      this.analysisError = null;
      this.lastDir = dirName(path);
      if (this.odrtForLut !== path) {
        this.odrt = null;
        this.odrtError = null;
      }
    } catch (e) {
      this.notify(String(e), "error");
    } finally {
      this.loadingLut = false;
    }
  }

  /** Load the batch and follow its progress events (once, at start-up). */
  async initBatch() {
    try {
      this.batch = await api.batchState();
    } catch (e) {
      this.notify(String(e), "error");
    }
    await onBatchPair((p) => {
      if (this.batch) this.batch.results = [...this.batch.results.filter((r) => r.name !== p.pair.name), p.pair];
      if (this.batchProgress) this.batchProgress = { ...this.batchProgress, done: p.done, total: p.total, last: p.pair.name };
    });
    await onRefitOne((p) => {
      this.refit.results = { ...this.refit.results, [p.result.name]: p.result };
      if (this.refit.progress) this.refit.progress = { ...this.refit.progress, done: p.done, total: p.total };
    });
  }

  async addToBatch(paths: string[], stage: "negative" | "print" | "full" | null = null) {
    const luts = paths.filter((p) => LUT_RE.test(p));
    if (!luts.length) {
      this.notify("Drop .cube, .3dl or .dat LUTs", "error");
      return;
    }
    try {
      this.batch = await api.batchAdd(luts, stage);
      this.lastDir = dirName(luts[0]);
    } catch (e) {
      this.notify(String(e), "error");
      this.batch = await api.batchState();
    }
  }

  async importPresets(paths: string[]) {
    try {
      const names = await api.presetImport(paths, false);
      this.notify(`Imported ${names.join(", ")}`);
    } catch (e) {
      const msg = String(e);
      if (msg.includes("already exists") && (await confirmAsk(`${msg}. Replace existing presets with the imported ones?`, "Import presets", "Replace"))) {
        try {
          const names = await api.presetImport(paths, true);
          this.notify(`Imported ${names.join(", ")}`);
        } catch (e2) {
          this.notify(String(e2), "error");
        }
      } else this.notify(msg, "error");
    }
    await this.refreshPresets();
  }

  async refreshPresets() {
    try {
      this.presets = await api.presetsList();
    } catch (e) {
      this.notify(String(e), "error");
    }
  }

  /** What is remembered between sessions. */
  prefsSnapshot() {
    return {
      version: 1,
      view: this.view,
      settings: $state.snapshot(this.settings),
      match: $state.snapshot(this.match),
      chartFit: $state.snapshot(this.chart.fit),
      chartEdition: this.chart.edition,
      chartHighlights: $state.snapshot(this.chart.highlights),
      chartGamut: $state.snapshot(this.chart.gamut),
      chartWhiteBalance: this.chart.white_balance,
      chartDisplay: this.chartDisplay,
      odrtChart: $state.snapshot(this.odrtChart),
      batchPrintFeed: this.batchPrintFeed,
      batchCineonGamut: this.batchCineonGamut,
      batchFitMismatched: this.batchFitMismatched,
      batchShowSettings: this.batchShowSettings,
      presetsExcluded: [...this.presetsExcluded],
      lutFolders: $state.snapshot(this.lutFolders),
      autoUpdate: updates.auto,
      through: this.through ? $state.snapshot(this.through) : null,
      lastDir: this.lastDir,
    };
  }

  applyPrefs(p: unknown) {
    if (!p || typeof p !== "object") return;
    const prefs = p as Record<string, unknown>;
    if (["matrix", "opendrt", "chart", "batch", "presets"].includes(prefs.view as string)) this.view = prefs.view as View;
    if (typeof prefs.autoUpdate === "boolean") updates.auto = prefs.autoUpdate;
    if (prefs.chartFit && typeof prefs.chartFit === "object")
      this.chart.fit = { ...structuredClone(defaultChartFit), ...(prefs.chartFit as Partial<ChartFitSettings>) };
    if (prefs.chartEdition === "after2014" || prefs.chartEdition === "before2014") this.chart.edition = prefs.chartEdition;
    if (prefs.chartHighlights && typeof prefs.chartHighlights === "object")
      this.chart.highlights = { ...structuredClone(defaultHighlights), ...(prefs.chartHighlights as Partial<HighlightSettings>) };
    if (prefs.chartGamut && typeof prefs.chartGamut === "object")
      this.chart.gamut = { ...structuredClone(defaultGamut), ...(prefs.chartGamut as Partial<GamutSettings>) };
    if (typeof prefs.chartWhiteBalance === "boolean") this.chart.white_balance = prefs.chartWhiteBalance;
    if (prefs.chartDisplay === "simple" || prefs.chartDisplay === "opendrt") this.chartDisplay = prefs.chartDisplay;
    if (prefs.odrtChart && typeof prefs.odrtChart === "object")
      this.odrtChart = { ...structuredClone(defaultOdrtChart), ...(prefs.odrtChart as Partial<OdrtChartSettings>) };
    if (prefs.settings && typeof prefs.settings === "object")
      this.settings = { ...structuredClone(defaultSettings), ...(prefs.settings as Partial<Settings>) };
    if (prefs.match && typeof prefs.match === "object")
      // Only known keys: settings that were removed (e.g. Neutralize Gray, 0.13) are dropped.
      this.match = Object.fromEntries(
        Object.entries({ ...structuredClone(defaultMatchSettings), ...(prefs.match as Partial<MatchSettings>) }).filter(
          ([k]) => k in defaultMatchSettings,
        ),
      ) as unknown as MatchSettings;
    if (prefs.through && typeof prefs.through === "object") this.through = prefs.through as Through;
    if (["cineon", "adx10", "film_log"].includes(prefs.batchPrintFeed as string)) this.batchPrintFeed = prefs.batchPrintFeed as FeedKind;
    if (["rec709", "p3_d65", "rec2020", "da_vinci_wide_gamut", "arri_wide_gamut3"].includes(prefs.batchCineonGamut as string))
      this.batchCineonGamut = prefs.batchCineonGamut as CineonGamut;
    if (typeof prefs.batchFitMismatched === "boolean") this.batchFitMismatched = prefs.batchFitMismatched;
    if (typeof prefs.batchShowSettings === "boolean") this.batchShowSettings = prefs.batchShowSettings;
    const strings = (v: unknown) => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []);
    this.presetsExcluded = new Set(strings(prefs.presetsExcluded));
    this.lutFolders = strings(prefs.lutFolders);
    if (typeof prefs.lastDir === "string") this.lastDir = prefs.lastDir;
  }
}

function freshChartSettings(
  fit: ChartFitSettings,
  edition: ChartSettings["edition"],
  highlights: HighlightSettings,
  gamut: GamutSettings,
  white_balance: boolean,
): ChartSettings {
  return { edition, space: null, orientation: null, corners: null, sample_size: 0.4, exclude: [], clip_fraction: 0.02, mirrors: false, fit, highlights, gamut, white_balance };
}

export const app = new AppState();

export function curveKey(c: { curve: string; ei?: number }): string {
  return c.curve + (c.ei ? `:${c.ei}` : "");
}

/* ---------- display helpers ---------- */

export function metricLabel(m: string): string {
  return m === "delta_e_itp" ? "ΔE ITP" : "ΔE2000";
}

export function transferLabel(o: OutputSpace): string {
  return o.transfer.kind === "pq" ? `PQ ${o.transfer.peak_nits} nits` : `Gamma ${o.transfer.gamma.toFixed(1)}`;
}

export function gamutLabel(g: string, catalog: Catalog | null): string {
  return catalog?.gamuts.find(([id]) => id === g)?.[1] ?? g;
}

export function cameraName(i: InputSpace, catalog: Catalog | null): string {
  const c = catalog?.cameras.find((c) => c.id === i.id);
  if (!c) return i.id;
  if (c.has_gamuts) return `${c.name} / ${catalog?.cineon_gamuts.find(([id]) => id === (i.cineon_gamut ?? "rec709"))?.[1] ?? ""}`;
  return c.has_ei ? `${c.name} (EI ${i.arri_ei})` : c.name;
}

export function fmt(n: number, d = 2): string {
  return Number.isFinite(n) ? n.toFixed(d) : "—";
}
