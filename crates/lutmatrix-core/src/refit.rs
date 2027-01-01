//! Fitting saved presets again (DECISIONS.md D74): where a preset's LUT files are, whether they
//! are still the LUTs it was fitted to, and the old and the new fit measured alike.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::film::{Feed, FeedKind, FeedPrint, Stack, Stage, StockNames};
use crate::gray_axis::{GrayAxis, GrayPoint};
use crate::lut::{Interpolation, Lut, Transform};
use crate::math::Vec3;
use crate::opendrt_match::{match_opendrt, score_look, MatchError, MatchSettings, OpenDrtMatch, Safety, Score};
use crate::preset_store::{PresetStore, StoreError, StoredPreset};
use crate::spaces::{CameraSpaceId, InputSpace, OutputSpace};

/// One LUT file of a preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceLut {
    pub path: String,
    pub stage: Stage,
}

/// What a preset was fitted to: a full LUT, a print on its own, or a negative and a print.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetSource {
    /// In the order they are applied.
    pub luts: Vec<SourceLut>,
    /// A print on its own: the film log it was fed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feed: Option<Feed>,
    pub input: InputSpace,
    pub output: OutputSpace,
}

impl PresetSource {
    pub fn full(path: &str, input: InputSpace, output: OutputSpace) -> Self {
        PresetSource { luts: vec![SourceLut { path: path.into(), stage: Stage::Full }], feed: None, input, output }
    }

    /// Which LUTs, for telling presets of the same LUTs apart from others.
    pub fn key(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// A preset's LUTs, loaded.
pub struct OpenedSource {
    stack: Stack,
    feed: Option<FeedKind>,
}

impl OpenedSource {
    pub fn open(s: &PresetSource, cache: &mut LutCache) -> Result<Self, String> {
        let stages = s.luts.iter().map(|l| cache.get(&l.path).map(|l| (*l).clone())).collect::<Result<Vec<_>, _>>()?;
        if stages.is_empty() {
            return Err("no LUT files".into());
        }
        Ok(OpenedSource { stack: Stack { stages }, feed: s.feed.map(|f| f.kind) })
    }

    fn fed(&self) -> Option<FeedPrint<'_>> {
        Some(FeedPrint { print: &self.stack.stages[0], kind: self.feed? })
    }
}

impl Transform for OpenedSource {
    fn apply_rgb(&self, rgb: &Vec3, interp: Interpolation) -> Vec3 {
        match self.fed() {
            Some(f) => f.apply_rgb(rgb, interp),
            None => self.stack.apply_rgb(rgb, interp),
        }
    }
    fn in_domain_rgb(&self, rgb: &Vec3) -> bool {
        match self.fed() {
            Some(f) => f.in_domain_rgb(rgb),
            None => self.stack.in_domain_rgb(rgb),
        }
    }
    fn output_max(&self) -> Option<[f64; 3]> {
        self.stack.output_max()
    }
}

/// LUTs already read, by path.
#[derive(Default)]
pub struct LutCache(HashMap<String, Result<Arc<Lut>, String>>);

impl LutCache {
    fn get(&mut self, path: &str) -> Result<Arc<Lut>, String> {
        self.0.entry(path.to_string()).or_insert_with(|| Lut::load(Path::new(path)).map(Arc::new).map_err(|e| e.to_string())).clone()
    }
}

/// Folders deeper than this, and files past this many, aren't looked at.
const MAX_DEPTH: usize = 10;
const MAX_FILES: usize = 50_000;
/// Pairings tried for one preset.
const MAX_TRIES: usize = 60;
/// Grays closer than this in L*, a* and b* are the same LUT's (reports keep them in full).
const SAME_GRAY: f64 = 0.2;

fn file_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn stem_of(file: &str) -> &str {
    file.rsplit_once('.').map_or(file, |s| s.0)
}

/// The LUT files under some folders, by name.
#[derive(Default)]
pub struct LutIndex {
    files: Vec<String>,
}

impl LutIndex {
    pub fn scan(folders: &[PathBuf]) -> Self {
        let mut files = Vec::new();
        let mut todo: Vec<(PathBuf, usize)> = folders.iter().rev().map(|f| (f.clone(), 0)).collect();
        while let Some((dir, depth)) = todo.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let (path, Ok(kind)) = (e.path(), e.file_type()) else {
                    continue;
                };
                // Links aren't followed, so a folder can't lead back to itself.
                if kind.is_dir() && depth < MAX_DEPTH {
                    todo.push((path, depth + 1));
                } else if kind.is_file() && path.extension().is_some_and(|x| ["cube", "3dl", "dat"].iter().any(|k| x.eq_ignore_ascii_case(k))) {
                    files.push(path.to_string_lossy().into_owned());
                    if files.len() >= MAX_FILES {
                        return Self::of(files);
                    }
                }
            }
        }
        Self::of(files)
    }

    /// From paths chosen by hand.
    pub fn of(mut files: Vec<String>) -> Self {
        let mut seen = std::collections::HashSet::new();
        files.retain(|f| seen.insert(f.clone()));
        LutIndex { files }
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    fn named(&self, name: &str) -> impl Iterator<Item = &String> {
        let want = name.to_lowercase();
        self.files.iter().filter(move |f| {
            let file = file_of(f).to_lowercase();
            file == want || stem_of(&file) == want
        })
    }
}

/// Where a preset's LUTs are.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    /// The same LUTs; `proved` when their grays were compared with the preset's report.
    Yes { source: PresetSource, proved: bool },
    /// Files of that name, but their grays differ from what the preset was fitted to.
    Different { source: PresetSource },
    /// No such file.
    Missing,
    /// Why this preset can't be fitted again (a chart preset, or one with no report).
    Never(&'static str),
}

/// The files a saved batch run used for the result called `name`: (negative, print). The newest
/// run counts.
pub fn batch_files(batches: &Path, name: &str) -> Option<(String, String)> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(batches).ok()?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    dirs.iter().rev().find_map(|d| {
        let t = std::fs::read_to_string(d.join(format!("{}.json", name.replace(['/', '\\', ':'], "-")))).ok()?;
        let v: serde_json::Value = serde_json::from_str(&t).ok()?;
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Some((s("negative_file"), s("print_file"))).filter(|f| !f.1.is_empty())
    })
}

/// A print fitted on its own, from its report.
fn feed_of(p: &StoredPreset) -> Option<Feed> {
    let r = p.report.as_ref()?;
    if !r.notes.iter().any(|n| n.starts_with("print matched on its own")) {
        return None;
    }
    Some(match r.input.id {
        CameraSpaceId::Adx10 => Feed { kind: FeedKind::Adx10, ..Feed::default() },
        CameraSpaceId::CineonFilmLog => Feed { kind: FeedKind::Cineon, cineon_gamut: r.input.cineon_gamut },
        _ => Feed { kind: FeedKind::FilmLog, ..Feed::default() },
    })
}

/// Are these the grays the preset was fitted to? None if its report has none to compare.
fn same_grays(p: &StoredPreset, s: &PresetSource, t: &OpenedSource) -> Option<bool> {
    let want = &p.report.as_ref()?.gray_axis;
    if want.len() < 5 {
        return None;
    }
    let now = GrayAxis::measure(t, &s.input, &s.output, Interpolation::default()).whole_stops();
    let close = |a: &GrayPoint, b: &GrayPoint| (a.l - b.l).abs() < SAME_GRAY && (a.a - b.a).abs() < SAME_GRAY && (a.b - b.b).abs() < SAME_GRAY;
    Some(now.len() == want.len() && now.iter().zip(want).all(|(a, b)| a.stops == b.stops && close(a, b)))
}

/// Finds the LUTs `p` was fitted to: where they were, else by file name in `index`, else the
/// negative and print whose names make up the preset's LUT name.
pub fn find(p: &StoredPreset, index: &LutIndex, names: &StockNames, batches: Option<&Path>, cache: &mut LutCache) -> Found {
    if p.chart.is_some() {
        return Found::Never("fitted to a colour chart");
    }
    let Some(r) = &p.report else {
        return Found::Never("saved without a fit report, so its colour spaces aren't known");
    };
    let feed = p.luts.as_ref().map_or_else(|| feed_of(p), |s| s.feed);
    let source = |luts: Vec<(&str, Stage)>| PresetSource {
        luts: luts.into_iter().map(|(path, stage)| SourceLut { path: path.into(), stage }).collect(),
        feed,
        input: r.input,
        output: r.output,
    };
    let alone = if feed.is_some() { Stage::Print } else { Stage::Full };
    let mut tries: Vec<PresetSource> = Vec::new();
    let pairs = |neg: Vec<&String>, print: Vec<&String>| -> Vec<PresetSource> {
        neg.iter().flat_map(|n| print.iter().map(|q| source(vec![(n.as_str(), Stage::Negative), (q.as_str(), Stage::Print)]))).collect()
    };
    if let Some(s) = &p.luts {
        if s.luts.iter().all(|l| Path::new(&l.path).is_file()) {
            tries.push(s.clone());
        }
        // Moved: the same file names elsewhere.
        match s.luts.as_slice() {
            [a] => tries.extend(index.named(file_of(&a.path)).map(|f| source(vec![(f, a.stage)]))),
            [a, b] => tries.extend(pairs(index.named(file_of(&a.path)).collect(), index.named(file_of(&b.path)).collect())),
            _ => {}
        }
    }
    let target = r.lut_name.clone().unwrap_or_else(|| p.source_lut.clone());
    if let Some((n, q)) = batches.and_then(|b| batch_files(b, &target)) {
        if n.is_empty() {
            tries.extend(index.named(&q).map(|f| source(vec![(f, alone)])));
        } else {
            tries.extend(pairs(index.named(&n).collect(), index.named(&q).collect()));
        }
    }
    if !target.is_empty() {
        tries.extend(index.named(&target).map(|f| source(vec![(f, alone)])));
        // The batch's own names: a full LUT's or a print's, or negative_print.
        let want = target.to_lowercase();
        let by = |stage| -> HashMap<String, Vec<&String>> {
            let mut m: HashMap<String, Vec<&String>> = HashMap::new();
            for f in &index.files {
                m.entry(names.name_for(stage, file_of(f)).to_lowercase()).or_default().push(f);
            }
            m
        };
        let prints = by(Stage::Print);
        let one = if alone == Stage::Print { prints.get(&want).cloned() } else { by(Stage::Full).get(&want).cloned() };
        tries.extend(one.into_iter().flatten().map(|f| source(vec![(f, alone)])));
        if feed.is_none() {
            let negatives = by(Stage::Negative);
            for (i, _) in want.match_indices('_') {
                if let (Some(n), Some(q)) = (negatives.get(&want[..i]), prints.get(&want[i + 1..])) {
                    tries.extend(pairs(n.clone(), q.clone()));
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    tries.retain(|t| seen.insert(t.key()));
    let mut named = None;
    for s in tries.into_iter().take(MAX_TRIES) {
        let Ok(t) = OpenedSource::open(&s, cache) else {
            continue;
        };
        match same_grays(p, &s, &t) {
            Some(true) => return Found::Yes { source: s, proved: true },
            Some(false) => named = named.or(Some(Found::Different { source: s })),
            None => return Found::Yes { source: s, proved: false },
        }
    }
    named.unwrap_or(Found::Missing)
}

/// A preset as saved, measured as a new fit is.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Before {
    pub score: Score,
    pub safety: Safety,
}

pub fn measure_saved(p: &StoredPreset, s: &PresetSource, t: &OpenedSource, settings: &MatchSettings) -> Result<Before, MatchError> {
    let (score, safety) = score_look(t, s.input, s.output, settings, p.look, p.grey_nits, p.tone_tint, p.hue_shape)?;
    Ok(Before { score, safety })
}

/// Fits the preset's LUTs again, with the notes the batch gives.
pub fn refit(p: &StoredPreset, s: &PresetSource, t: &OpenedSource, settings: &MatchSettings) -> Result<OpenDrtMatch, MatchError> {
    let name = p.report.as_ref().and_then(|r| r.lut_name.clone()).unwrap_or_else(|| p.source_lut.clone());
    let mut m = match_opendrt(t, Some(name.clone()), s.input, s.output, settings)?;
    m.notes.extend(m.white.as_ref().and_then(|w| w.0.against_name(&name)));
    if let Some(f) = s.feed {
        m.notes.push(format!("print matched on its own, fed {}", f.label()));
    }
    Ok(m)
}

/// What to do with a new fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveAs {
    /// Take the old preset's name and place in the menu; the old one is backed up.
    Replace,
    /// A new preset, "name 2", at the end of the menu.
    Copy,
}

/// Saves a new fit of the preset `name`; gives the name it has now.
pub fn save(store: &PresetStore, name: &str, m: &OpenDrtMatch, s: &PresetSource, how: SaveAs) -> Result<String, StoreError> {
    let to = match how {
        SaveAs::Replace => {
            store.back_up(name)?;
            name.to_string()
        }
        SaveAs::Copy => store.free_name(name)?,
    };
    let mut p = StoredPreset::from_match(m, Some(&to))?;
    p.luts = Some(s.clone());
    store.save(&p, how == SaveAs::Replace)?;
    Ok(p.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lut::FnTransform;
    use crate::spaces::{DisplayGamut, DisplayTransfer};
    use lutmatrix_opendrt::LookParams;

    /// A small .cube of `f`.
    fn cube(path: &Path, f: impl Fn(f64) -> f64) {
        let n = 5;
        let mut t = format!("LUT_3D_SIZE {n}\n");
        for i in 0..n * n * n {
            let v = |k: usize| f(k as f64 / (n - 1) as f64);
            t += &format!("{:.6} {:.6} {:.6}\n", v(i % n), v(i / n % n), v(i / n / n));
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, t).unwrap();
    }

    fn spaces() -> (InputSpace, OutputSpace) {
        (InputSpace::new(CameraSpaceId::ArriLogC3Awg3), OutputSpace::new(DisplayGamut::Rec709, DisplayTransfer::Gamma { gamma: 2.4 }))
    }

    /// A preset of a made-up fit of `t`, called as the batch would.
    fn preset(name: &str, lut_name: &str, t: &dyn Transform) -> StoredPreset {
        let (input, output) = spaces();
        let s = MatchSettings { max_iterations: 2, starts: 1, hue_shape: false, fold_guard: false, ..MatchSettings::default() };
        let m = match_opendrt(t, Some(lut_name.into()), input, output, &s).unwrap();
        StoredPreset::from_match(&m, Some(name)).unwrap()
    }

    #[test]
    fn finds_the_luts_a_preset_was_fitted_to() {
        let dir = std::env::temp_dir().join(format!("lutmatrix-refit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (neg, print) = (|x: f64| 0.1 + 0.8 * x, |x: f64| (x * x).min(1.0));
        cube(&dir.join("neg/Camera_5219.cube"), neg);
        cube(&dir.join("neg/Camera_5207.cube"), |x| 0.15 + 0.7 * x);
        cube(&dir.join("prints/deep/PRINT_A.cube"), print);
        cube(&dir.join("full/Look B.cube"), |x| x.powf(1.5));
        let names = StockNames::default();
        let index = LutIndex::scan(std::slice::from_ref(&dir));
        assert_eq!(index.len(), 4);
        let load = |p: &str| Lut::load(&dir.join(p)).unwrap();
        let pair = Stack { stages: vec![load("neg/Camera_5219.cube"), load("prints/deep/PRINT_A.cube")] };
        let (mut cache, none) = (LutCache::default(), LutIndex::default());

        // A pair, by the batch's name for it.
        let mut p = preset("My Look", "5219_PRINT_A", &pair);
        let Found::Yes { source, proved: true } = find(&p, &index, &names, None, &mut cache) else { panic!() };
        assert!(source.luts[0].path.ends_with("Camera_5219.cube") && source.luts[1].path.ends_with("PRINT_A.cube"));
        assert_eq!((source.luts[0].stage, source.luts[1].stage), (Stage::Negative, Stage::Print));
        assert_eq!(find(&p, &none, &names, None, &mut cache), Found::Missing);
        // Remembered: no folder needed. Moved: found by its file names.
        p.luts = Some(source.clone());
        assert_eq!(find(&p, &none, &names, None, &mut cache), Found::Yes { source, proved: true });
        for l in &mut p.luts.as_mut().unwrap().luts {
            l.path = l.path.replace("lutmatrix-refit", "gone");
        }
        assert!(matches!(find(&p, &index, &names, None, &mut cache), Found::Yes { proved: true, .. }));

        // Another LUT under the same name isn't taken for it.
        let q = preset("My Look", "5207_PRINT_A", &pair);
        assert!(matches!(find(&q, &index, &names, None, &mut cache), Found::Different { .. }));
        // A name given by hand, from the saved batch run.
        let r = preset("My Look", "hero_night", &pair);
        assert_eq!(find(&r, &index, &names, None, &mut cache), Found::Missing);
        let run = dir.join("batches/batch-1");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("hero_night.json"), r#"{"negative_file":"Camera_5219.cube","print_file":"PRINT_A.cube"}"#).unwrap();
        assert!(matches!(find(&r, &index, &names, Some(&dir.join("batches")), &mut cache), Found::Yes { proved: true, .. }));

        // A full LUT, by file name with or without its extension.
        for n in ["Look B.cube", "look b"] {
            let f = preset("B", n, &load("full/Look B.cube"));
            let Found::Yes { source, proved: true } = find(&f, &index, &names, None, &mut cache) else { panic!() };
            assert_eq!(source.luts[0].stage, Stage::Full);
        }
        // Never: no report.
        let bare = StoredPreset::new("x", "Look B.cube", LookParams::preset(0).unwrap(), 10.0).unwrap();
        assert!(matches!(find(&bare, &index, &names, None, &mut cache), Found::Never(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_exported_preset_leaves_the_lut_folder_out() {
        let (input, output) = spaces();
        let mut p = StoredPreset::new("Mine", "x.cube", lutmatrix_opendrt::Config::default().look, 10.0).unwrap();
        p.luts = Some(PresetSource::full("/home/me/Secret Show/x.cube", input, output));
        assert!(serde_json::to_string(&p).unwrap().contains("Secret Show"));
        assert!(!p.export_json().contains("Secret Show"));
    }

    #[test]
    fn a_saved_fit_measures_as_it_did_and_keeps_its_place() {
        let (input, output) = spaces();
        let lut = FnTransform(|c: &Vec3| c.map(|v| v.clamp(0.0, 1.0).powf(1.4)));
        let mut p = preset("Look", "a.cube", &lut);
        let was = p.report.as_ref().unwrap().fitted;
        let (score, _) =
            score_look(&lut, input, output, &MatchSettings::default(), p.look, p.grey_nits, p.tone_tint, p.hue_shape).unwrap();
        assert!((score.mean - was.mean).abs() < 1e-9 && (score.p95 - was.p95).abs() < 1e-9, "{score:?} {was:?}");

        let dir = std::env::temp_dir().join(format!("lutmatrix-refit-save-{}", std::process::id())).join("opendrt-presets");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        let store = PresetStore::at(&dir);
        p.created_unix_ms = 1000;
        store.save(&p, false).unwrap();
        let (src, m) = (PresetSource::full("/luts/a.cube", input, output), p.report.clone().unwrap());
        assert_eq!(save(&store, "Look", &m, &src, SaveAs::Copy).unwrap(), "Look 2");
        assert_eq!(save(&store, "Look", &m, &src, SaveAs::Replace).unwrap(), "Look");
        let all = store.list().unwrap().0;
        assert_eq!(all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Look", "Look 2"]);
        assert_eq!((all[0].created_unix_ms, all[0].luts.as_ref()), (1000, Some(&src)));
        assert!(all[0].updated_unix_ms.unwrap() > 1000);
        // The old one is kept, and can be imported.
        let kept: Vec<_> = std::fs::read_dir(dir.with_file_name("opendrt-presets-replaced")).unwrap().flatten().collect();
        assert_eq!(kept.len(), 1);
        assert!(crate::preset_store::import_file(&kept[0].path(), None).unwrap().luts.is_none());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
