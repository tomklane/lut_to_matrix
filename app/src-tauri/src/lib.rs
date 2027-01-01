//! LUT Matrix desktop app: Tauri commands over `lutmatrix-core`.
//!
//! The web front end (app/src) does layout and state; everything colour-related runs here.
//! Long jobs (analysis, OpenDRT fitting) run on a blocking thread so the window stays live.

mod chart;
mod refit;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lutmatrix_core::analysis::{analyze_with, Analysis, Reference};
use lutmatrix_core::batch::{self, BatchOptions, Full, Negative, PairCheck, PairResult, Print};
use lutmatrix_core::dctl;
use lutmatrix_core::detect::{detect, Detection};
use lutmatrix_core::film::{detect_feed, Feed, FeedKind, measure_stage, Stage, StageMeasure, StockNames};
use lutmatrix_core::lut::Lut;
use lutmatrix_core::opendrt_match::{match_opendrt, MatchSettings, NoiseReport, OpenDrtMatch};
use lutmatrix_core::preset_store::{data_dir, import_file, PresetStore, StoredPreset};
use lutmatrix_core::refit::PresetSource;
use lutmatrix_core::sample::Settings;
use lutmatrix_core::spaces::camera::CAMERA_SPACES;
use lutmatrix_core::spaces::curves::{LogCurve, ARRI_LOGC3_EIS};
use lutmatrix_core::spaces::display::PQ_PEAK_PRESETS;
use lutmatrix_core::spaces::{CameraSpaceId, CineonGamut, DisplayGamut, InputSpace, OutputSpace};
use lutmatrix_opendrt::writer::lut_match_dctl;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

type CmdResult<T> = Result<T, String>;

#[derive(Default)]
struct AppState {
    luts: Mutex<HashMap<String, Arc<Lut>>>,
    /// The analysis on screen (what Export / Copy use) and the LUT file it came from.
    analysis: Mutex<Option<(String, Analysis)>>,
    /// The OpenDRT fit on screen (what Save as Preset uses).
    odrt: Mutex<Option<(PresetSource, OpenDrtMatch)>>,
    /// A LUT passed on the command line / via "Open With".
    initial_file: Mutex<Option<String>>,
    /// The batch (negatives × prints).
    batch: Mutex<BatchState>,
    batch_cancel: Arc<AtomicBool>,
}

/// LUTs in the batch and the latest results.
#[derive(Default)]
struct BatchState {
    next_id: u32,
    items: Vec<BatchItem>,
    results: Vec<PairResult>,
    running: bool,
    /// Where the current/last run is written.
    folder: Option<PathBuf>,
    /// The last run on disk was looked for (once, at first use).
    restored: bool,
}

struct BatchItem {
    id: u32,
    stage: Stage,
    path: String,
    file: String,
    name: String,
    /// The user typed this name (keep it when the stock names change).
    name_edited: bool,
    lut: Arc<Lut>,
    input: InputSpace,
    output: OutputSpace,
    include: bool,
    /// What the LUT measured as (D37), whatever stage it is now set to.
    measured: StageMeasure,
    /// The film log it says it takes, if it is a print (D63).
    feed: Option<FeedKind>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn load_cached(state: &AppState, path: &str) -> CmdResult<Arc<Lut>> {
    if let Some(l) = state.luts.lock().unwrap().get(path) {
        return Ok(l.clone());
    }
    let lut = Arc::new(Lut::load(Path::new(path)).map_err(|e| format!("{}: {e}", file_name(path)))?);
    state.luts.lock().unwrap().insert(path.to_string(), lut.clone());
    Ok(lut)
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/* ---------- app info and catalog ---------- */

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    os: &'static str,
    data_dir: Option<String>,
    presets_dir: Option<String>,
}

#[tauri::command]
fn app_info() -> AppInfo {
    AppInfo {
        version: lutmatrix_core::VERSION,
        os: std::env::consts::OS,
        data_dir: data_dir().ok().map(|d| d.display().to_string()),
        presets_dir: PresetStore::default_dir().ok().map(|d| d.display().to_string()),
    }
}

#[derive(Serialize)]
struct CameraEntry {
    id: serde_json::Value,
    name: &'static str,
    gamut_name: &'static str,
    has_ei: bool,
    /// Cineon: the primaries are a choice (`Catalog::cineon_gamuts`).
    has_gamuts: bool,
}

#[derive(Serialize)]
struct Catalog {
    cameras: Vec<CameraEntry>,
    gamuts: Vec<(DisplayGamut, &'static str)>,
    arri_eis: Vec<u16>,
    cineon_gamuts: Vec<(CineonGamut, &'static str)>,
    pq_peaks: Vec<f64>,
}

#[tauri::command]
fn catalog() -> Catalog {
    Catalog {
        cameras: CAMERA_SPACES
            .iter()
            .map(|c| CameraEntry {
                id: serde_json::to_value(c.id).unwrap(),
                name: c.name,
                gamut_name: c.gamut_name,
                has_ei: matches!(c.curve, LogCurve::ArriLogC3 { .. }),
                has_gamuts: c.id == CameraSpaceId::CineonFilmLog,
            })
            .collect(),
        gamuts: DisplayGamut::ALL.iter().map(|g| (*g, g.name())).collect(),
        arri_eis: ARRI_LOGC3_EIS.to_vec(),
        cineon_gamuts: CineonGamut::ALL.iter().map(|g| (*g, g.name())).collect(),
        pq_peaks: PQ_PEAK_PRESETS.to_vec(),
    }
}

/* ---------- LUT loading ---------- */

#[derive(Serialize)]
struct LoadedLut {
    path: String,
    file_name: String,
    describe: String,
    title: Option<String>,
    output_range: (f64, f64),
    warnings: Vec<String>,
    detection: Detection,
    /// Detected input and output with names, ready to use.
    input: InputSpace,
    input_name: String,
    output: OutputSpace,
}

#[tauri::command]
fn load_lut(path: String, state: State<AppState>) -> CmdResult<LoadedLut> {
    // Always re-read from disk on an explicit load (the file may have changed).
    state.luts.lock().unwrap().remove(&path);
    let lut = load_cached(&state, &path)?;
    if !lut.is_3d() && lut.shaper.is_none() {
        return Err(format!("{} has no LUT data", file_name(&path)));
    }
    let d = detect(&lut);
    Ok(LoadedLut {
        file_name: file_name(&path),
        describe: lut.describe(),
        title: lut.title.clone(),
        output_range: lut.output_extent(),
        warnings: lut.warnings.clone(),
        input: d.input.value,
        input_name: d.input.value.name(),
        output: d.output_space(),
        detection: d,
        path,
    })
}

#[tauri::command]
fn initial_file(state: State<AppState>) -> Option<String> {
    state.initial_file.lock().unwrap().take()
}

/* ---------- matrix analysis ---------- */

#[derive(Deserialize)]
struct ThroughRequest {
    path: String,
    input: InputSpace,
    output: OutputSpace,
}

#[derive(Deserialize)]
struct AnalyzeRequest {
    path: String,
    input: InputSpace,
    output: OutputSpace,
    settings: Settings,
    middle_gray_hint: Option<f64>,
    through: Option<ThroughRequest>,
}

#[tauri::command]
async fn analyze(req: AnalyzeRequest, state: State<'_, AppState>) -> CmdResult<Analysis> {
    let lut = load_cached(&state, &req.path)?;
    let through = match &req.through {
        Some(t) => Some((load_cached(&state, &t.path)?, t)),
        None => None,
    };
    let through = through.map(|(l, t)| (l, file_name(&t.path), t.input, t.output));
    let (input, output, settings, hint) = (req.input, req.output, req.settings, req.middle_gray_hint);
    let a = tauri::async_runtime::spawn_blocking(move || {
        let r = through.as_ref().map(|(l, name, i, o)| Reference { transform: l.as_ref(), name: name.clone(), input: *i, output: *o });
        analyze_with(lut.as_ref(), input, output, &settings, hint, r.as_ref())
    })
    .await
    .map_err(err)?
    .map_err(err)?;
    *state.analysis.lock().unwrap() = Some((req.path.clone(), a.clone()));
    Ok(a)
}

#[derive(Serialize)]
struct Exported {
    dctl: String,
    json: String,
    txt: String,
}

#[tauri::command]
fn default_dctl_name(path: String) -> String {
    dctl::dctl_file_name(&file_name(&path))
}

/// Write the on-screen analysis as `dctl_path` plus .json and .txt beside it.
#[tauri::command]
fn export_dctl(dctl_path: String, state: State<AppState>) -> CmdResult<Exported> {
    let guard = state.analysis.lock().unwrap();
    let (lut_path, a) = guard.as_ref().ok_or("nothing to export yet")?;
    let meta = dctl::ExportMeta::from_analysis(a, &file_name(lut_path), &dctl::today_utc());
    let p = PathBuf::from(&dctl_path);
    let p = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dctl")) { p } else { p.with_extension("dctl") };
    let json = p.with_extension("json");
    let txt = p.with_extension("txt");
    for (path, body) in
        [(&p, dctl::generate_dctl(&a.m_xyz, &meta)), (&json, dctl::export_json(a, &meta)), (&txt, dctl::export_text(a, &meta))]
    {
        std::fs::write(path, body).map_err(|e| format!("could not write {}: {e}", path.display()))?;
    }
    let s = |p: &PathBuf| p.display().to_string();
    Ok(Exported { dctl: s(&p), json: s(&json), txt: s(&txt) })
}

/// The on-screen matrix as text for the clipboard.
#[tauri::command]
fn matrix_text(state: State<AppState>) -> CmdResult<String> {
    let guard = state.analysis.lock().unwrap();
    let (_, a) = guard.as_ref().ok_or("no matrix yet")?;
    let m = &a.m_xyz;
    Ok((0..3).map(|r| format!("{:.10} {:.10} {:.10}", m[(r, 0)], m[(r, 1)], m[(r, 2)])).collect::<Vec<_>>().join("\n"))
}

/* ---------- preferences ---------- */

fn prefs_path() -> CmdResult<PathBuf> {
    Ok(data_dir().map_err(err)?.join("prefs.json"))
}

#[tauri::command]
fn load_prefs() -> serde_json::Value {
    prefs_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(serde_json::Value::Null)
}

#[tauri::command]
fn save_prefs(prefs: serde_json::Value) -> CmdResult<()> {
    let p = prefs_path()?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(err)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&prefs).map_err(err)?).map_err(err)?;
    std::fs::rename(&tmp, &p).map_err(err)
}

/* ---------- OpenDRT matching and presets ---------- */

#[derive(Deserialize)]
struct OdrtRequest {
    path: String,
    input: InputSpace,
    output: OutputSpace,
    settings: MatchSettings,
}

#[tauri::command]
async fn opendrt_fit(req: OdrtRequest, state: State<'_, AppState>) -> CmdResult<OpenDrtMatch> {
    let lut = load_cached(&state, &req.path)?;
    let file = file_name(&req.path);
    let name = Some(file.clone());
    let source = PresetSource::full(&req.path, req.input, req.output);
    let mut m = tauri::async_runtime::spawn_blocking(move || match_opendrt(lut.as_ref(), name, req.input, req.output, &req.settings))
        .await
        .map_err(err)?
        .map_err(err)?;
    let words = stock_names().full_name(&file).unwrap_or(file);
    m.notes.extend(m.white.as_ref().and_then(|w| w.0.against_name(&words)));
    *state.odrt.lock().unwrap() = Some((source, m.clone()));
    Ok(m)
}

fn store() -> CmdResult<PresetStore> {
    PresetStore::open_default().map_err(err)
}

#[derive(Serialize)]
struct PresetRow {
    name: String,
    created: String,
    /// It has a fit report, so its LUT can be fitted again.
    refittable: bool,
    source_lut: String,
    grey_nits: f32,
    /// (metric label, fitted mean) when the preset has a fit report.
    error: Option<(String, f64)>,
    stock_error: Option<f64>,
    /// Brightness noise against the LUT's: 95th percentile and worst.
    noise: Option<(f64, f64)>,
    notes: Vec<String>,
}

#[derive(Serialize)]
struct PresetList {
    dir: String,
    presets: Vec<PresetRow>,
    problems: Vec<String>,
}

#[tauri::command]
fn presets_list() -> CmdResult<PresetList> {
    let s = store()?;
    let (all, bad) = s.list().map_err(err)?;
    Ok(PresetList {
        dir: s.dir().display().to_string(),
        presets: all
            .into_iter()
            .map(|p| PresetRow {
                created: p.saved_date(),
                refittable: p.report.is_some(),
                error: p
                    .report
                    .as_ref()
                    .map(|r| (r.metric.label().to_string(), r.fitted.mean))
                    .or_else(|| p.chart.as_ref().map(|c| ("ΔE2000".to_string(), c.after.mean))),
                stock_error: p.report.as_ref().map(|r| r.stock.mean).or_else(|| p.chart.as_ref().map(|c| c.before.mean)),
                noise: p.report.as_ref().and_then(|r| r.noise.as_ref()).map(|n| (n.brightness_p95, n.brightness_max)),
                notes: p
                    .report
                    .as_ref()
                    .map(|r| r.notes.clone())
                    .or_else(|| p.chart.as_ref().map(|c| c.notes.clone()))
                    .unwrap_or_default(),
                name: p.name,
                source_lut: p.source_lut,
                grey_nits: p.grey_nits,
            })
            .collect(),
        problems: bad.into_iter().map(|e| e.to_string()).collect(),
    })
}

#[tauri::command]
fn default_preset_name(path: String) -> String {
    // As the batch names a full LUT (the stock names), else the file name.
    lutmatrix_core::preset_store::auto_preset_name(&file_name(&path))
}

#[tauri::command]
fn preset_exists(name: String) -> CmdResult<bool> {
    Ok(store()?.get(&name).is_ok())
}

/// Save the on-screen OpenDRT fit to the library.
#[tauri::command]
fn preset_save(name: String, replace: bool, state: State<AppState>) -> CmdResult<String> {
    let guard = state.odrt.lock().unwrap();
    let (source, m) = guard.as_ref().ok_or("no OpenDRT fit to save")?;
    let mut p = StoredPreset::from_match(m, Some(&name)).map_err(err)?;
    p.luts = Some(source.clone());
    store()?.save(&p, replace).map_err(err)?;
    Ok(p.name)
}

#[tauri::command]
fn preset_remove(name: String) -> CmdResult<()> {
    store()?.remove(&name).map_err(err)
}

#[tauri::command]
fn preset_rename(name: String, new_name: String) -> CmdResult<String> {
    let s = store()?;
    let mut p = s.get(&name).map_err(err)?;
    let clean = lutmatrix_opendrt::writer::sanitize_name(&new_name);
    if clean.is_empty() {
        return Err("that name has nothing a DCTL menu can show".into());
    }
    if clean.to_lowercase() != p.name.to_lowercase() && s.get(&clean).is_ok() {
        return Err(format!("a preset called '{clean}' already exists"));
    }
    s.remove(&p.name).map_err(err)?;
    p.name = clean.clone();
    s.save(&p, true).map_err(err)?;
    Ok(clean)
}

#[tauri::command]
fn preset_import(paths: Vec<String>, replace: bool) -> CmdResult<Vec<String>> {
    let s = store()?;
    let mut names = Vec::new();
    for path in paths {
        let p = import_file(Path::new(&path), None).map_err(err)?;
        s.save(&p, replace).map_err(err)?;
        names.push(p.name);
    }
    Ok(names)
}

#[tauri::command]
fn preset_export(name: String, path: String) -> CmdResult<()> {
    let p = store()?.get(&name).map_err(err)?;
    std::fs::write(&path, p.export_json()).map_err(err)
}

/// Write OpenDRT with the named presets (menu order as given) to `path`. Off the main thread:
/// the no-fold proofs take a fraction of a second a preset.
#[tauri::command(async)]
fn opendrt_build(names: Vec<String>, path: String) -> CmdResult<String> {
    let s = store()?;
    let presets = names.iter().map(|n| s.get(n).map(|p| p.to_writer()).map_err(err)).collect::<CmdResult<Vec<_>>>()?;
    if presets.is_empty() {
        return Err("choose at least one preset".into());
    }
    let src = lut_match_dctl(&presets, "").map_err(err)?;
    std::fs::write(&path, src).map_err(|e| format!("could not write {path}: {e}"))?;
    Ok(path)
}

/* ---------- batch: every negative × every print ---------- */

#[derive(Serialize)]
struct BatchItemView {
    id: u32,
    stage: Stage,
    path: String,
    file: String,
    name: String,
    name_edited: bool,
    input: InputSpace,
    output: OutputSpace,
    include: bool,
    /// What the LUT measured as, and why (D37).
    measured: StageMeasure,
    /// The film log a print says it takes (None: nothing says).
    feed: Option<FeedKind>,
    /// The name this LUT would get from the stock names (before a hand-typed name).
    auto_name: String,
    /// Print variant code / flags / revision from the stock-names table (for filtering).
    variant: Option<String>,
    variant_word: Option<String>,
    flags: Vec<String>,
}

/// One pair's result, without the full fit (fetch that with `batch_result`).
#[derive(Serialize, Clone)]
struct PairSummary {
    name: String,
    negative: String,
    print: String,
    full: bool,
    /// A print matched on its own: what it was fed.
    print_input: Option<String>,
    check: PairCheck,
    error: Option<String>,
    metric: Option<String>,
    stock: Option<f64>,
    best_preset: Option<f64>,
    fitted: Option<f64>,
    p95: Option<f64>,
    gray: Option<f64>,
    grey_nits: Option<f32>,
    start: Option<String>,
    safety_ok: Option<bool>,
    noise: Option<NoiseReport>,
    notes: Vec<String>,
}

impl From<&PairResult> for PairSummary {
    fn from(r: &PairResult) -> Self {
        let m = r.result.as_ref();
        PairSummary {
            name: r.name.clone(),
            negative: r.negative.clone(),
            print: r.print.clone(),
            full: r.full,
            print_input: r.print_input.clone(),
            check: r.check.clone(),
            error: r.error.clone(),
            metric: m.map(|m| m.metric.label().to_string()),
            stock: m.map(|m| m.stock.mean),
            best_preset: m.map(|m| m.best_preset.mean),
            fitted: m.map(|m| m.fitted.mean),
            p95: m.map(|m| m.fitted.p95),
            gray: m.map(|m| m.fitted.gray_mean),
            grey_nits: m.map(|m| m.config.grey_nits),
            start: m.map(|m| m.start.description.clone()),
            safety_ok: m.map(|m| m.safety.ok()),
            noise: m.and_then(|m| m.noise.clone()),
            notes: m.map(|m| m.notes.clone()).unwrap_or_default(),
        }
    }
}

#[derive(Serialize)]
struct BatchView {
    items: Vec<BatchItemView>,
    results: Vec<PairSummary>,
    running: bool,
    folder: Option<String>,
    names_path: Option<String>,
}

fn stock_names() -> StockNames {
    StockNames::default_path().map(|p| StockNames::load(&p).unwrap_or_default()).unwrap_or_default()
}

fn batch_root() -> CmdResult<PathBuf> {
    Ok(data_dir().map_err(err)?.join("batches"))
}

/// Results of the latest run saved on disk (so a closed app keeps its batch).
fn restore_last(b: &mut BatchState) {
    if b.restored {
        return;
    }
    b.restored = true;
    let Ok(root) = batch_root() else { return };
    let Ok(rd) = std::fs::read_dir(&root) else {
        return;
    };
    let Some(last) = rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).max() else {
        return;
    };
    let mut results: Vec<PairResult> = std::fs::read_dir(&last)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok())
        .collect();
    results.sort_by(|a, b| a.name.cmp(&b.name));
    if !results.is_empty() {
        b.results = results;
        b.folder = Some(last);
    }
}

fn batch_view(b: &BatchState) -> BatchView {
    let names = stock_names();
    BatchView {
        items: b
            .items
            .iter()
            .map(|i| {
                let pn = if i.stage != Stage::Negative { names.print_name(&i.file) } else { None };
                BatchItemView {
                    id: i.id,
                    stage: i.stage,
                    path: i.path.clone(),
                    file: i.file.clone(),
                    name: i.name.clone(),
                    name_edited: i.name_edited,
                    input: i.input,
                    output: i.output,
                    include: i.include,
                    measured: i.measured.clone(),
                    feed: i.feed,
                    auto_name: auto_name(i.stage, &i.file, &names),
                    variant_word: pn.as_ref().and_then(|p| p.variant.as_ref().and_then(|v| names.variants.get(v).cloned())),
                    variant: pn.as_ref().and_then(|p| p.variant.clone()),
                    flags: pn.map(|p| p.flags).unwrap_or_default(),
                }
            })
            .collect(),
        results: b.results.iter().map(PairSummary::from).collect(),
        running: b.running,
        folder: b.folder.as_ref().map(|f| f.display().to_string()),
        names_path: StockNames::default_path().map(|p| p.display().to_string()),
    }
}

fn auto_name(stage: Stage, file: &str, names: &StockNames) -> String {
    names.name_for(stage, file)
}

/// Letter repeated names within each list (a, b, c…), keeping hand-typed names as typed.
fn dedupe_items(b: &mut BatchState, names: &StockNames) {
    for stage in [Stage::Negative, Stage::Print, Stage::Full] {
        let idx: Vec<usize> = (0..b.items.len()).filter(|&k| b.items[k].stage == stage && !b.items[k].name_edited).collect();
        let mut n: Vec<String> = idx.iter().map(|&k| auto_name(stage, &b.items[k].file, names)).collect();
        lutmatrix_core::film::dedupe(&mut n);
        for (k, name) in idx.into_iter().zip(n) {
            b.items[k].name = name;
        }
    }
}

#[tauri::command]
fn batch_state(state: State<AppState>) -> BatchView {
    let mut b = state.batch.lock().unwrap();
    restore_last(&mut b);
    batch_view(&b)
}

/// Add LUT files; each goes to the list its name suggests (`stage` forces one).
#[tauri::command]
async fn batch_add(paths: Vec<String>, stage: Option<Stage>, state: State<'_, AppState>) -> CmdResult<BatchView> {
    let names = stock_names();
    let mut problems = Vec::new();
    let mut loaded = Vec::new();
    for path in paths {
        if state.batch.lock().unwrap().items.iter().any(|i| i.path == path) {
            continue;
        }
        let p2 = path.clone();
        match tauri::async_runtime::spawn_blocking(move || Lut::load(Path::new(&p2))).await.map_err(err)? {
            Ok(lut) => {
                let d = detect(&lut);
                let file = file_name(&path);
                let lut2 = Arc::new(lut);
                let l3 = lut2.clone();
                let measured = tauri::async_runtime::spawn_blocking(move || measure_stage(&l3)).await.map_err(err)?;
                let stage = stage.unwrap_or(measured.stage);
                loaded.push((path, file, stage, d.input.value, d.output_space(), lut2, measured));
            }
            Err(e) => problems.push(format!("{}: {e}", file_name(&path))),
        }
    }
    let mut b = state.batch.lock().unwrap();
    for (path, file, stage, input, output, lut, measured) in loaded {
        b.next_id += 1;
        let name = auto_name(stage, &file, &names);
        let id = b.next_id;
        let feed = detect_feed(&lut, &path);
        b.items.push(BatchItem { id, stage, path, file, name, name_edited: false, lut, input, output, include: true, measured, feed });
    }
    dedupe_items(&mut b, &names);
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    Ok(batch_view(&b))
}

#[derive(Deserialize)]
struct BatchItemUpdate {
    id: u32,
    name: Option<String>,
    stage: Option<Stage>,
    input: Option<InputSpace>,
    output: Option<OutputSpace>,
    include: Option<bool>,
}

#[tauri::command]
fn batch_update(updates: Vec<BatchItemUpdate>, state: State<AppState>) -> CmdResult<BatchView> {
    let names = stock_names();
    let mut b = state.batch.lock().unwrap();
    for u in updates {
        let Some(i) = b.items.iter_mut().find(|i| i.id == u.id) else {
            continue;
        };
        if let Some(st) = u.stage {
            if st != i.stage {
                i.stage = st;
                if !i.name_edited {
                    i.name = auto_name(st, &i.file, &names);
                }
            }
        }
        if let Some(n) = u.name {
            let n = n.trim().to_string();
            if n.is_empty() {
                i.name = auto_name(i.stage, &i.file, &names);
                i.name_edited = false;
            } else {
                i.name = n;
                i.name_edited = true;
            }
        }
        if let Some(x) = u.input {
            i.input = x;
        }
        if let Some(x) = u.output {
            i.output = x;
        }
        if let Some(x) = u.include {
            i.include = x;
        }
    }
    dedupe_items(&mut b, &names);
    Ok(batch_view(&b))
}

#[tauri::command]
fn batch_remove(ids: Vec<u32>, state: State<AppState>) -> BatchView {
    let mut b = state.batch.lock().unwrap();
    b.items.retain(|i| !ids.contains(&i.id));
    dedupe_items(&mut b, &stock_names());
    batch_view(&b)
}

#[tauri::command]
fn stock_names_get() -> StockNames {
    stock_names()
}

/// Save the stock-names table and rename the LUTs whose names were not typed by hand.
#[tauri::command]
fn stock_names_set(names: StockNames, state: State<AppState>) -> CmdResult<BatchView> {
    let path = StockNames::default_path().ok_or("no data folder")?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(err)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(&names).map_err(err)? + "\n").map_err(err)?;
    let mut b = state.batch.lock().unwrap();
    dedupe_items(&mut b, &names);
    Ok(batch_view(&b))
}

#[tauri::command]
fn stock_names_import(path: String) -> CmdResult<StockNames> {
    let t = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&t).map_err(|e| format!("{}: not a stock-names file ({e})", file_name(&path)))
}

#[derive(Deserialize)]
struct BatchRunRequest {
    settings: MatchSettings,
    check_only: bool,
    fit_mismatched: bool,
    /// Prints on their own: the film log for all of them (None: what each LUT says, else Cineon).
    #[serde(default)]
    print_feed: Option<FeedKind>,
    #[serde(default)]
    cineon_gamut: CineonGamut,
}

#[derive(Serialize, Clone)]
struct BatchProgress {
    done: usize,
    total: usize,
    pair: PairSummary,
}

/// Run the batch on the included LUTs. Emits `batch-pair` as each pair finishes; the
/// results also go to a new folder under `batches/` in the data folder.
#[tauri::command]
async fn batch_run(req: BatchRunRequest, app: AppHandle, state: State<'_, AppState>) -> CmdResult<BatchView> {
    if app.state::<refit::RefitState>().running.load(Ordering::SeqCst) {
        return Err("presets are being refitted; run the batch when that is done".into());
    }
    let (negatives, prints, fulls, folder) = {
        let mut b = state.batch.lock().unwrap();
        if b.running {
            return Err("a batch is already running".into());
        }
        let negatives: Vec<Negative> = b
            .items
            .iter()
            .filter(|i| i.include && i.stage == Stage::Negative)
            .map(|i| Negative { name: i.name.clone(), file: i.file.clone(), path: i.path.clone(), lut: (*i.lut).clone(), input: i.input })
            .collect();
        let prints: Vec<Print> = b
            .items
            .iter()
            .filter(|i| i.include && i.stage == Stage::Print)
            .map(|i| Print {
                name: i.name.clone(),
                file: i.file.clone(),
                path: i.path.clone(),
                lut: (*i.lut).clone(),
                output: i.output,
                feed: Feed { kind: req.print_feed.or(i.feed).unwrap_or_default(), cineon_gamut: req.cineon_gamut },
            })
            .collect();
        let fulls: Vec<Full> = b
            .items
            .iter()
            .filter(|i| i.include && i.stage == Stage::Full)
            .map(|i| Full { name: i.name.clone(), file: i.file.clone(), path: i.path.clone(), lut: (*i.lut).clone(), input: i.input, output: i.output })
            .collect();
        // Negatives alone make nothing to match.
        if prints.is_empty() && fulls.is_empty() {
            return Err("add at least one print or full LUT, and tick it".into());
        }
        let folder = if req.check_only {
            None
        } else {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let f = batch_root()?.join(format!("batch-{secs}"));
            std::fs::create_dir_all(&f).map_err(err)?;
            Some(f)
        };
        b.running = true;
        b.results.clear();
        if folder.is_some() {
            b.folder = folder.clone();
        }
        (negatives, prints, fulls, folder)
    };
    state.batch_cancel.store(false, Ordering::Relaxed);
    let cancel = state.batch_cancel.clone();
    let opts = BatchOptions { settings: req.settings, fit_mismatched: req.fit_mismatched, check_only: req.check_only };
    let app2 = app.clone();
    let folder2 = folder.clone();
    let results = tauri::async_runtime::spawn_blocking(move || {
        batch::run(&negatives, &prints, &fulls, &opts, &cancel, |done, total, r| {
            if let Some(f) = &folder2 {
                let path = f.join(format!("{}.json", r.name.replace(['/', '\\', ':'], "-")));
                let _ = std::fs::write(path, serde_json::to_string_pretty(r).unwrap_or_default() + "\n");
            }
            let st = app2.state::<AppState>();
            st.batch.lock().unwrap().results.push(r.clone());
            let _ = app2.emit("batch-pair", BatchProgress { done, total, pair: PairSummary::from(r) });
        })
    })
    .await;
    let mut b = state.batch.lock().unwrap();
    b.running = false;
    let results = results.map_err(err)?;
    if let Some(f) = &folder {
        let _ = std::fs::write(f.join("batch.csv"), batch::csv(&results));
    }
    Ok(batch_view(&b))
}

#[tauri::command]
fn batch_cancel(state: State<AppState>) {
    state.batch_cancel.store(true, Ordering::Relaxed);
}

/// Save fitted pairs to the preset library under their pair names.
#[tauri::command]
fn batch_save(names: Vec<String>, replace: bool, state: State<AppState>) -> CmdResult<Vec<String>> {
    let s = store()?;
    let b = state.batch.lock().unwrap();
    let mut saved = Vec::new();
    let mut existing = Vec::new();
    for n in &names {
        let Some((r, m)) = b.results.iter().find(|r| &r.name == n).and_then(|r| Some((r, r.result.as_ref()?))) else {
            continue;
        };
        let mut p = StoredPreset::from_match(m, Some(n)).map_err(err)?;
        p.luts = r.luts.clone();
        if !replace && s.get(&p.name).is_ok() {
            existing.push(p.name);
            continue;
        }
        s.save(&p, replace).map_err(err)?;
        saved.push(p.name);
    }
    if !existing.is_empty() {
        return Err(format!("already in your library (not replaced): {}", existing.join(", ")));
    }
    Ok(saved)
}

#[tauri::command]
fn batch_existing(names: Vec<String>) -> CmdResult<Vec<String>> {
    let s = store()?;
    Ok(names.into_iter().filter(|n| s.get(n).is_ok()).collect())
}

#[tauri::command]
fn batch_export_csv(path: String, state: State<AppState>) -> CmdResult<()> {
    let b = state.batch.lock().unwrap();
    std::fs::write(&path, batch::csv(&b.results)).map_err(|e| format!("could not write {path}: {e}"))
}

pub fn run() {
    let state = AppState::default();
    // A LUT given on the command line (or by "Open With").
    if let Some(arg) = std::env::args().skip(1).find(|a| !a.starts_with('-')) {
        *state.initial_file.lock().unwrap() = Some(arg);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(state)
        .manage(chart::ChartState::default())
        .manage(refit::RefitState::default())
        .invoke_handler(tauri::generate_handler![
            app_info,
            catalog,
            load_lut,
            initial_file,
            analyze,
            default_dctl_name,
            export_dctl,
            matrix_text,
            load_prefs,
            save_prefs,
            opendrt_fit,
            presets_list,
            default_preset_name,
            preset_exists,
            preset_save,
            preset_remove,
            preset_rename,
            preset_import,
            preset_export,
            opendrt_build,
            batch_state,
            batch_add,
            batch_update,
            batch_remove,
            stock_names_get,
            stock_names_set,
            stock_names_import,
            batch_run,
            batch_cancel,
            batch_save,
            batch_existing,
            batch_export_csv,
            refit::refit_find,
            refit::refit_run,
            refit::refit_cancel,
            refit::refit_save,
            chart::chart_catalog,
            chart::chart_load,
            chart::chart_analyze,
            chart::chart_preview,
            chart::chart_default_dctl_name,
            chart::chart_export_dctl,
            chart::chart_matrix_text,
            chart::chart_opendrt_fit,
            chart::chart_default_preset_name,
            chart::chart_preset_save,
        ])
        .run(tauri::generate_context!())
        .expect("error while running LUT Matrix");
}
