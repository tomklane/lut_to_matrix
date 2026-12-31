//! Getting work done once and on all cores (DECISIONS.md D65): sharing a list of jobs
//! between threads, rendering many colours, and remembering finished steps.

use std::any::Any;
use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::{DefaultHasher, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use lutmatrix_opendrt::OpenDrt;
use rayon::prelude::*;

/// `f` of every item, in order. A thread that is done takes work from the others, so slow
/// cores (or slow items) don't hold up the rest.
pub(crate) fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    items.par_iter().map(&f).collect()
}

/// Colours rendered by one job.
const RENDER_BLOCK: usize = 512;

/// The display codes of `pts`.
pub(crate) fn render(d: &OpenDrt, pts: &[[f32; 3]]) -> Vec<[f32; 3]> {
    if pts.len() <= RENDER_BLOCK {
        return d.apply_all(pts);
    }
    let parts: Vec<Vec<[f32; 3]>> = pts.par_chunks(RENDER_BLOCK).map(|p| d.apply_all(p)).collect();
    parts.concat()
}

/// Runs `f` on `n` threads (0: all cores).
pub(crate) fn with_threads<R: Send>(n: usize, f: impl FnOnce() -> R + Send) -> R {
    if n == 0 {
        return f();
    }
    match rayon::ThreadPoolBuilder::new().num_threads(n).build() {
        Ok(p) => p.install(f),
        Err(_) => f(),
    }
}

/// Everything a step's result depends on, as a 128-bit fingerprint.
#[derive(Clone)]
pub(crate) struct Key(DefaultHasher, DefaultHasher);

impl Key {
    pub(crate) fn new(step: &str) -> Key {
        let (a, mut b) = (DefaultHasher::new(), DefaultHasher::new());
        b.write_u8(1);
        Key(a, b).bytes(step.as_bytes())
    }
    fn bytes(mut self, b: &[u8]) -> Key {
        for h in [&mut self.0, &mut self.1] {
            h.write_usize(b.len());
            h.write(b);
        }
        self
    }
    /// Settings and other values, by their `Debug` text (which prints floats exactly).
    pub(crate) fn of(self, v: &impl Debug) -> Key {
        self.bytes(format!("{v:?}").as_bytes())
    }
    pub(crate) fn numbers(self, v: impl Iterator<Item = f64>) -> Key {
        let b: Vec<u8> = v.flat_map(|x| x.to_bits().to_le_bytes()).collect();
        self.bytes(&b)
    }
    fn finish(&self) -> (u64, u64) {
        (self.0.finish(), self.1.finish())
    }
}

type Kept = Arc<dyn Any + Send + Sync>;

/// Finished steps, until the app closes. The oldest make room for new ones.
struct Store {
    kept: HashMap<(u64, u64), (u64, Kept)>,
    clock: u64,
}

/// Steps kept: a few hundred LUTs' worth, some tens of MB at most.
const KEEP: usize = 4000;

fn store() -> &'static Mutex<Store> {
    static S: OnceLock<Mutex<Store>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Store { kept: HashMap::new(), clock: 0 }))
}

/// The result of a step: from before if `key` has been seen, else `make`'s. Also whether it
/// was remembered.
pub(crate) fn remember<T: Send + Sync + Clone + 'static>(key: Key, make: impl FnOnce() -> T) -> (T, bool) {
    let k = key.finish();
    let lock = || store().lock().unwrap_or_else(|e| e.into_inner());
    let hit = {
        let mut s = lock();
        s.clock += 1;
        let now = s.clock;
        s.kept.get_mut(&k).map(|e| {
            e.0 = now;
            e.1.clone()
        })
    };
    if let Some(v) = hit.as_ref().and_then(|v| v.downcast_ref::<T>()) {
        return (v.clone(), true);
    }
    let v = make();
    let mut s = lock();
    if s.kept.len() >= KEEP {
        let mut ages: Vec<u64> = s.kept.values().map(|e| e.0).collect();
        ages.sort_unstable();
        let cut = ages[ages.len() / 4];
        s.kept.retain(|_, e| e.0 > cut);
    }
    s.clock += 1;
    let now = s.clock;
    s.kept.insert(k, (now, Arc::new(v.clone())));
    (v, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_by_everything_in_the_key() {
        let mut runs = 0;
        let mut ask = |a: f64, s: &str| {
            remember(Key::new("work test").of(&s).numbers([a].into_iter()), || {
                runs += 1;
                a * 2.0
            })
        };
        assert_eq!(ask(1.5, "x"), (3.0, false));
        assert_eq!(ask(1.5, "x"), (3.0, true));
        assert_eq!(ask(1.5, "y"), (3.0, false));
        assert!(!ask(f64::from_bits(1.5f64.to_bits() + 1), "x").1);
        assert_eq!(runs, 3);
    }

    #[test]
    fn keeps_order_on_any_number_of_threads() {
        let v: Vec<usize> = (0..10_000).collect();
        for n in [0, 1, 3] {
            assert_eq!(with_threads(n, || parallel_map(&v, |x| x * 3)), v.iter().map(|x| x * 3).collect::<Vec<_>>());
        }
    }
}
