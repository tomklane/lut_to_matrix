//! Refit (DECISIONS.md D74): find the LUTs saved presets were fitted to, fit them again, compare,
//! and save.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lutmatrix_core::opendrt_match::{MatchSettings, OpenDrtMatch, Safety, Score};
use lutmatrix_core::preset_store::data_dir;
use lutmatrix_core::refit::{self, Before, Found, LutCache, LutIndex, OpenedSource, PresetSource, SaveAs};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{err, file_name, stock_names, store, AppState, CmdResult};

#[derive(Default)]
pub struct RefitState {
    /// The LUTs found for each preset.
    sources: Mutex<HashMap<String, PresetSource>>,
    results: Mutex<HashMap<String, (PresetSource, OpenDrtMatch)>>,
    pub running: AtomicBool,
    cancel: Arc<AtomicBool>,
}

/// Where one preset's LUTs are.
#[derive(Serialize)]
pub struct RefitRow {
    name: String,
    /// "ready", "different", "missing" or "never".
    status: &'static str,
    /// Why never.
    why: Option<String>,
    /// The LUT files, in the order they are applied.
    paths: Vec<String>,
    files: Vec<String>,
    /// The LUTs' grays were compared with the preset's report.
    proved: bool,
    /// Presets with the same key are of the same LUTs, so their new fits are the same.
    key: Option<String>,
}

fn row(name: &str, f: &Found) -> RefitRow {
    let (status, why, source, proved) = match f {
        Found::Yes { source, proved } => ("ready", None, Some(source), *proved),
        Found::Different { source } => ("different", None, Some(source), false),
        Found::Missing => ("missing", None, None, false),
        Found::Never(why) => ("never", Some(why.to_string()), None, false),
    };
    let paths: Vec<String> = source.map(|s| s.luts.iter().map(|l| l.path.clone()).collect()).unwrap_or_default();
    RefitRow { name: name.into(), status, why, files: paths.iter().map(|p| file_name(p)).collect(), paths, proved, key: source.map(|s| s.key()) }
}

/// Look for the LUTs of `names` (empty: every preset) where they were, in `folders`, and by the
/// names of `files`.
#[tauri::command]
pub async fn refit_find(names: Vec<String>, folders: Vec<String>, files: Vec<String>, state: State<'_, RefitState>) -> CmdResult<Vec<RefitRow>> {
    let found = tauri::async_runtime::spawn_blocking(move || -> CmdResult<Vec<(String, Found)>> {
        let (all, _) = store()?.list().map_err(err)?;
        let index = if files.is_empty() { LutIndex::scan(&folders.iter().map(PathBuf::from).collect::<Vec<_>>()) } else { LutIndex::of(files) };
        let (stock, batches) = (stock_names(), data_dir().ok().map(|d| d.join("batches")));
        let mut cache = LutCache::default();
        let wanted = all.iter().filter(|p| names.is_empty() || names.contains(&p.name));
        Ok(wanted.map(|p| (p.name.clone(), refit::find(p, &index, &stock, batches.as_deref(), &mut cache))).collect())
    })
    .await
    .map_err(err)??;
    let mut sources = state.sources.lock().unwrap();
    Ok(found
        .into_iter()
        .map(|(name, f)| {
            match &f {
                Found::Yes { source, .. } | Found::Different { source } => sources.insert(name.clone(), source.clone()),
                _ => sources.remove(&name),
            };
            row(&name, &f)
        })
        .collect())
}

/// What of a fit the comparison shows.
#[derive(Serialize, Clone)]
struct Side {
    mean: f64,
    p95: f64,
    gray: f64,
    folds: usize,
    /// Every safety check passes.
    safe: bool,
}

fn side(s: &Score, c: &Safety) -> Side {
    let folds = c.folds + c.other_displays.iter().map(|d| d.1).sum::<usize>();
    Side { mean: s.mean, p95: s.p95, gray: s.gray_mean, folds, safe: c.ok() }
}

/// One preset's old and new fit.
#[derive(Serialize, Clone)]
pub struct RefitResult {
    name: String,
    metric: Option<String>,
    before: Option<Side>,
    after: Option<Side>,
    /// Brightness noise against the LUT's (95th percentile) of the new fit.
    noise: Option<f64>,
    seconds: f64,
    notes: Vec<String>,
    error: Option<String>,
}

#[derive(Serialize, Clone)]
struct RefitProgress {
    done: usize,
    total: usize,
    result: RefitResult,
}

/// Fit `names` again with `settings`; `refit-one` is emitted as each finishes. Presets of the same
/// LUTs are fitted once.
#[tauri::command]
pub async fn refit_run(names: Vec<String>, settings: MatchSettings, app: AppHandle, state: State<'_, RefitState>, main: State<'_, AppState>) -> CmdResult<Vec<RefitResult>> {
    if main.batch.lock().unwrap().running {
        return Err("a batch is running; refit when it is done".into());
    }
    if state.running.swap(true, Ordering::SeqCst) {
        return Err("a refit is already running".into());
    }
    state.cancel.store(false, Ordering::Relaxed);
    state.results.lock().unwrap().clear();
    let (sources, cancel) = (state.sources.lock().unwrap().clone(), state.cancel.clone());
    let out = tauri::async_runtime::spawn_blocking(move || {
        let mut cache = LutCache::default();
        let mut fits: HashMap<String, OpenDrtMatch> = HashMap::new();
        let mut out = Vec::new();
        for (i, name) in names.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let mut one = || -> Result<(PresetSource, Before, OpenDrtMatch), String> {
                let p = store()?.get(name).map_err(err)?;
                let s = sources.get(name).cloned().ok_or("its LUT files aren't known")?;
                let t = OpenedSource::open(&s, &mut cache)?;
                let before = refit::measure_saved(&p, &s, &t, &settings).map_err(err)?;
                let m = match fits.get(&s.key()) {
                    Some(m) => m.clone(),
                    None => refit::refit(&p, &s, &t, &settings).map_err(err)?,
                };
                fits.insert(s.key(), m.clone());
                Ok((s, before, m))
            };
            let result = match one() {
                Ok((s, b, m)) => {
                    let r = RefitResult {
                        name: name.clone(),
                        metric: Some(m.metric.label().into()),
                        before: Some(side(&b.score, &b.safety)),
                        after: Some(side(&m.fitted, &m.safety)),
                        noise: m.noise.as_ref().map(|n| n.brightness_p95),
                        seconds: m.seconds,
                        notes: m.notes.clone(),
                        error: None,
                    };
                    app.state::<RefitState>().results.lock().unwrap().insert(name.clone(), (s, m));
                    r
                }
                Err(e) => RefitResult { name: name.clone(), metric: None, before: None, after: None, noise: None, seconds: 0.0, notes: vec![], error: Some(e) },
            };
            let _ = app.emit("refit-one", RefitProgress { done: i + 1, total: names.len(), result: result.clone() });
            out.push(result);
        }
        out
    })
    .await;
    state.running.store(false, Ordering::SeqCst);
    out.map_err(err)
}

#[tauri::command]
pub fn refit_cancel(state: State<RefitState>) {
    state.cancel.store(true, Ordering::Relaxed);
}

#[derive(Serialize)]
pub struct RefitSaved {
    /// (the preset refitted, the name its new fit has now).
    saved: Vec<(String, String)>,
    problems: Vec<String>,
}

/// Save new fits over the old presets (which are backed up) or beside them.
#[tauri::command]
pub fn refit_save(names: Vec<String>, how: SaveAs, state: State<RefitState>) -> CmdResult<RefitSaved> {
    let (store, results) = (store()?, state.results.lock().unwrap());
    let mut out = RefitSaved { saved: vec![], problems: vec![] };
    for n in names {
        let Some((s, m)) = results.get(&n) else {
            continue;
        };
        match refit::save(&store, &n, m, s, how) {
            Ok(to) => out.saved.push((n, to)),
            Err(e) => out.problems.push(format!("{n}: {e}")),
        }
    }
    Ok(out)
}
