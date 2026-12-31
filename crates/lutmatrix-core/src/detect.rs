//! Guess a LUT's input (camera log) and output (display) spaces.
//!
//! Evidence comes from the filename, the TITLE line and the header's comments, scored with
//! the keyword tables in `spaces::camera` and below. **Which side** a space is on counts
//! (DECISIONS.md D62):
//! - header lines that name it ("Input: Cineon Log", "Display: DCI-P3, Gamma 2.6") count
//!   double, for that side only;
//! - "X to Y" (file names, titles, "Gamma : Canon Log 2 to Cineon") puts X on the input and
//!   Y on the output side;
//! - anything else counts for either.
//!
//! Two cheap data checks add to it:
//! - **Gray probe:** each candidate camera space's 18% gray is pushed through the
//!   LUT; a candidate whose gray lands near display middle gray gains a little
//!   evidence. This catches e.g. a LogC4 LUT mislabelled LogC3 (≈1.6 stops apart).
//! - **Output range:** a LUT whose output never exceeds ~0.8 is likely PQ, and the
//!   peak it reaches estimates the PQ mastering peak.
//!
//! The result says how confident each guess is and why; the UI lets the user override.

use regex::Regex;
use serde::Serialize;

use std::sync::OnceLock;

use crate::lut::{Interpolation, Lut};
use crate::math::{whites, Vec3};
use crate::spaces::camera::{Keyword, CAMERA_SPACES};
use crate::spaces::curves::ARRI_LOGC3_EIS;
use crate::spaces::display::{
    default_display_middle_gray_nits, pq_eotf, BT2408_GREY_NITS, BT2408_REF_WHITE_NITS, PQ_PEAK_PRESETS,
};
use crate::spaces::{CameraSpaceId, DisplayGamut, DisplayTransfer, InputSpace, LogCurve, OutputSpace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    None,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Serialize)]
pub struct Guess<T> {
    pub value: T,
    pub confidence: Confidence,
    /// 0–1, grows with the evidence margin over the runner-up.
    pub certainty: f64,
    pub reasons: Vec<String>,
    /// Other candidates with evidence, best first: (value, score).
    pub alternatives: Vec<(T, f64)>,
}

/// Where the detected spaces put 18% gray.
#[derive(Debug, Clone, Serialize)]
pub struct GrayProbe {
    pub input_code: f64,
    pub output_code: [f64; 3],
    pub output_nits: f64,
    pub expected_nits: f64,
    /// log2(output / expected display middle gray).
    pub stops_from_expected: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Detection {
    pub input: Guess<InputSpace>,
    pub output_gamut: Guess<DisplayGamut>,
    pub output_transfer: Guess<DisplayTransfer>,
    pub probe: Option<GrayProbe>,
    /// Suggested display middle gray (cd/m²) when the name states a diffuse-white level
    /// (e.g. ARRI "DW100"): diffuse white × 26/203, the BT.2408 gray/white ratio.
    pub middle_gray_hint: Option<(f64, String)>,
    pub notes: Vec<String>,
}

impl Detection {
    pub fn output_space(&self) -> OutputSpace {
        OutputSpace::new(self.output_gamut.value, self.output_transfer.value)
    }
}

/// What a LUT's name and header say, by side.
#[derive(Default)]
struct Sides {
    /// Header lines that name the input or the output.
    said_in: Vec<String>,
    said_out: Vec<String>,
    /// Left and right of a "to".
    left: Vec<String>,
    right: Vec<String>,
    /// Everything else.
    any: Vec<String>,
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("a valid pattern"))
}

/// Splits a header line at its "Input:", "Output colour space =", "Display:"… labels:
/// the text before the first, then (is an input, value) for each.
fn labelled(line: &str) -> (String, Vec<(bool, String)>) {
    static LABEL: OnceLock<Regex> = OnceLock::new();
    let label = re(
        &LABEL,
        r"(?i)(?:^|[\s,;|/(\[])((?:lut[ _]?)?(input|source|src|from|in|output|display|target|destination|dest|monitor|out|to)(?:[ _\-]?(?:colou?r[ _\-]?space|space|gamut|gamma|primaries|transfer(?:[ _\-]?function)?|curve|encoding|eotf|oetf|log|format|descriptor|device|profile|camera))*)\s*[:=]",
    );
    let found: Vec<_> = label.captures_iter(line).collect();
    let Some(first) = found.first() else { return (line.to_string(), vec![]) };
    let mut out = Vec::new();
    for (i, c) in found.iter().enumerate() {
        let end = found.get(i + 1).map_or(line.len(), |n| n.get(0).unwrap().start());
        let input = matches!(c[2].to_ascii_lowercase().as_str(), "input" | "source" | "src" | "from" | "in");
        out.push((input, line[c.get(0).unwrap().end()..end].trim().to_string()));
    }
    (line[..first.get(0).unwrap().start()].trim().to_string(), out)
}

/// "X to Y", "X->Y", "XToY" → (X, Y), when Y names a space this app knows. With several,
/// the input is before the first and the output after the last. "LumToZero" and white moves
/// ("D65toD60") name no space, so they don't split.
fn split_to(s: &str) -> Option<(String, String)> {
    static TO: OnceLock<Regex> = OnceLock::new();
    // A "to" between separators, an arrow, or a camel-case "To".
    let to = re(&TO, r"(?i:[\s_\-.]+to[\s_\-.]+)|\s*(?:->|=>|→)\s*|To");
    let camel = |m: &regex::Match| {
        let (a, b) = (s[..m.start()].chars().next_back(), s[m.end()..].chars().next());
        a.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) && b.is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    };
    let cuts: Vec<(usize, usize)> = to.find_iter(s).filter(|m| m.as_str() != "To" || camel(m)).map(|m| (m.start(), m.end())).collect();
    let ends = cuts.iter().skip(1).map(|c| c.0).chain([s.len()]);
    let valid: Vec<(usize, usize)> = cuts.iter().zip(ends).filter(|(c, end)| names_a_space(&s[c.1..*end])).map(|(c, _)| *c).collect();
    Some((s[..valid.first()?.0].to_string(), s[valid.last()?.1..].to_string()))
}

fn names_a_space(s: &str) -> bool {
    let t = Text::new([s]);
    CAMERA_SPACES.iter().map(|c| t.score(c.keywords).0).any(|v| v >= 1.0)
        || GAMUT_KEYWORDS.iter().map(|k| t.score(k.1).0).any(|v| v >= 1.5)
        || TRANSFER_KEYWORDS.iter().map(|k| t.score(k.1).0).any(|v| v >= 1.5)
}

impl Sides {
    fn new(lut: &Lut) -> Sides {
        let mut s = Sides::default();
        if let Some(f) = &lut.filename {
            // Without the extension.
            s.add(f.rsplit_once('.').map_or(f.as_str(), |(a, _)| a), None);
        }
        for line in lut.title.iter().chain(&lut.comments) {
            let (before, found) = labelled(line);
            s.add(&before, None);
            for (input, value) in found {
                s.add(&value, Some(input));
            }
        }
        s
    }

    /// `said`: the header names the side (true: input).
    fn add(&mut self, text: &str, said: Option<bool>) {
        if text.trim().is_empty() {
            return;
        }
        match (split_to(text), said) {
            // "Input: LogC3 to Rec.709" names both.
            (Some((a, b)), Some(_)) => {
                self.said_in.push(a);
                self.said_out.push(b);
            }
            (Some((a, b)), None) => {
                self.left.push(a);
                self.right.push(b);
            }
            (None, Some(true)) => self.said_in.push(text.into()),
            (None, Some(false)) => self.said_out.push(text.into()),
            (None, None) => self.any.push(text.into()),
        }
    }
}

/// Keyword evidence for one side.
struct Evidence {
    /// Header lines for this side (counted double), and names on it or on no side.
    said: Text,
    side: Text,
}

impl Evidence {
    fn new(said: &[String], side: &[String], any: &[String]) -> Evidence {
        Evidence { said: Text::new(said), side: Text::new(side.iter().chain(any)) }
    }

    fn score(&self, kws: &[Keyword]) -> (f64, Vec<String>) {
        let (a, wa) = self.said.score(kws);
        let (b, wb) = self.side.score(kws);
        let why = wa.into_iter().map(|w| format!("{w} in the file's own input/output info"));
        (2.0 * a + b, why.chain(wb.into_iter().map(|w| format!("{w} in name/metadata"))).collect())
    }
}

/// Normalised text forms used for matching.
struct Text {
    lower: String,
    /// lower-case, only [a-z0-9], pieces apart: "ARRI_LogC4-to-Gamma24" → "arrilogc4togamma24"
    squashed: String,
    tokens: Vec<String>,
}

impl Text {
    fn new<S: AsRef<str>>(pieces: impl IntoIterator<Item = S>) -> Self {
        let mut lower = String::new();
        // Pieces stay apart, so no keyword forms across two of them.
        let mut squashed = String::new();
        for p in pieces {
            // "davinci3d" is Resolve's export-format name, not a colour space.
            let p = p.as_ref().to_lowercase().replace("davinci3d", " ").replace("generated by resolve", " ");
            squashed.extend(p.chars().filter(|c| c.is_ascii_alphanumeric()));
            squashed.push(' ');
            lower.push_str(&p);
            lower.push(' ');
        }
        let tokens = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect();
        Self { lower, squashed, tokens }
    }

    /// Keyword text starting with '=' must match a whole token; otherwise a substring
    /// of the squashed text.
    fn has(&self, k: &str) -> bool {
        match k.strip_prefix('=') {
            Some(t) => self.tokens.iter().any(|x| x == t),
            None => self.squashed.contains(k),
        }
    }

    /// Sum of matched keyword weights. A keyword that is a substring of another
    /// matched keyword in the same list is not counted twice ("709" inside "rec709").
    fn score(&self, kws: &[Keyword]) -> (f64, Vec<String>) {
        let matched: Vec<&Keyword> = kws
            .iter()
            .filter(|k| self.has(k.text) && !k.unless.iter().any(|u| self.has(u)))
            .collect();
        let mut total = 0.0;
        let mut why = Vec::new();
        for k in &matched {
            let bare = k.text.trim_start_matches('=');
            let shadowed = matched.iter().any(|o| {
                let ob = o.text.trim_start_matches('=');
                ob != bare && ob.contains(bare)
            });
            if !shadowed {
                total += k.weight;
                why.push(format!("“{bare}”"));
            }
        }
        (total, why)
    }
}

const fn kw(text: &'static str, weight: f64) -> Keyword {
    Keyword { text, weight, unless: &[] }
}
const fn kwu(text: &'static str, weight: f64, unless: &'static [&'static str]) -> Keyword {
    Keyword { text, weight, unless }
}

static GAMUT_KEYWORDS: &[(DisplayGamut, &[Keyword])] = &[
    (
        DisplayGamut::Rec709,
        &[kw("rec709", 4.0), kw("bt709", 4.0), kw("itu709", 4.0), kw("r709", 3.0), kw("709", 2.0), kw("srgb", 2.0), kw("video", 0.5)],
    ),
    (
        DisplayGamut::P3D65,
        &[kw("p3d65", 5.0), kw("d65p3", 5.0), kw("displayp3", 4.0), kwu("p3", 1.5, &["dci", "d60", "d55"])],
    ),
    (DisplayGamut::P3D60, &[kw("p3d60", 5.0), kw("dcip3d60", 5.0), kw("d60p3", 5.0)]),
    (DisplayGamut::P3Dci, &[kw("p3dci", 5.0), kwu("dcip3", 5.0, &["dcip3d65", "p3dcid65", "dcip3d60"]), kwu("dci", 3.0, &["d65", "dcip3d60"])]),
    (
        DisplayGamut::Rec2020,
        &[
            kw("rec2020", 4.0),
            kw("bt2020", 4.0),
            kw("rec2100", 4.0),
            kw("bt2100", 4.0),
            kw("2100", 2.0),
            kw("=2020", 1.5),
        ],
    ),
];

#[derive(Clone, Copy, PartialEq)]
enum Tf {
    G22,
    G24,
    G26,
    Pq,
}

static TRANSFER_KEYWORDS: &[(Tf, &[Keyword])] = &[
    (Tf::Pq, &[kw("st2084", 5.0), kw("smpte2084", 5.0), kw("2084", 4.0), kw("=pq", 4.0), kw("pqp3", 4.0), kw("pqrec2020", 4.0), kw("pqxyz", 4.0), kw("hdr10", 3.0)]),
    (Tf::G24, &[kw("gamma24", 5.0), kw("=g24", 3.0), kw("709g24", 3.0), kw("bt1886", 4.0), kw("1886", 3.0)]),
    (Tf::G26, &[kw("gamma26", 5.0), kw("=g26", 3.0)]),
    (Tf::G22, &[kw("gamma22", 5.0), kw("=g22", 3.0), kw("709g22", 3.0), kw("srgb", 2.0)]),
];

fn level(top: f64, second: f64) -> (Confidence, f64) {
    let margin = top - second;
    let certainty = if top <= 0.0 { 0.0 } else { (1.0 - (-margin / 2.5).exp()).clamp(0.0, 1.0) };
    let c = if top >= 4.0 && margin >= 2.0 {
        Confidence::High
    } else if top >= 2.5 && margin >= 1.0 {
        Confidence::Medium
    } else if top > 0.0 {
        Confidence::Low
    } else {
        Confidence::None
    };
    (c, certainty)
}

fn rank<T: Copy>(mut scored: Vec<(T, f64, Vec<String>)>, default: T, what: &str) -> Guess<T> {
    // Stable sort keeps registry order for ties.
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let top = scored.first().map(|s| s.1).unwrap_or(0.0);
    let second = scored.get(1).map(|s| s.1).unwrap_or(0.0);
    let (confidence, certainty) = level(top, second);
    if top <= 0.0 {
        return Guess {
            value: default,
            confidence,
            certainty,
            reasons: vec![format!("no {what} information found; using the default — please confirm")],
            alternatives: vec![],
        };
    }
    let best = &scored[0];
    let alternatives = scored[1..].iter().filter(|s| s.1 > 0.0).map(|s| (s.0, s.1)).collect();
    Guess { value: best.0, confidence, certainty, reasons: best.2.clone(), alternatives }
}

/// Scores as given, or, when nothing scored, the other side's at half.
fn or_other_side<T: Copy>(scored: Vec<(T, f64, Vec<String>)>, other: impl Fn(T) -> (f64, Vec<String>)) -> Vec<(T, f64, Vec<String>)> {
    if scored.iter().any(|s| s.1 > 0.0) {
        return scored;
    }
    scored
        .into_iter()
        .map(|(v, ..)| {
            let (s, why) = other(v);
            (v, 0.5 * s, why.into_iter().map(|w| format!("{w} on the input side of the name")).collect())
        })
        .collect()
}

/// What the name and header say about the input that the user should know.
fn input_notes(sides: &Sides, from: &Evidence, to: &Evidence, known: bool) -> Vec<String> {
    let mut notes = Vec::new();
    let best = |f: &dyn Fn(&[Keyword]) -> f64| {
        let v: Vec<(&str, f64)> = CAMERA_SPACES.iter().map(|c| (c.name, f(c.keywords))).filter(|v| v.1 >= 2.0).collect();
        v.into_iter().fold(None, |m: Option<(&str, f64)>, v| if m.is_none_or(|m| v.1 > m.1) { Some(v) } else { m })
    };
    // The header against the file name.
    if let (Some(a), Some(b)) = (best(&|k| from.said.score(k).0), best(&|k| from.side.score(k).0)) {
        if a.0 != b.0 {
            notes.push(format!("The header says the input is {}, the name says {}: using the header.", a.0, b.0));
        }
    }
    // An input the header names but the app doesn't know.
    let plain = |s: &&String| {
        let l = s.to_lowercase();
        l.chars().any(|c| c.is_ascii_alphabetic()) && !["floating", "range", "point", "bit", "full", "legal", "size", "mesh"].iter().any(|w| l.contains(w))
    };
    // "Look_DciP3_Profile_To_…" names a look's own profile, not its input.
    let left_is_display = sides.left.iter().any(|l| names_a_space(l) && !["look", "profile"].iter().any(|w| l.to_lowercase().contains(w)));
    if !known {
        if let Some(s) = sides.said_in.iter().find(plain) {
            notes.push(format!("The file says its input is “{}”, which isn't in the input list: choose the closest.", s.trim()));
        } else if left_is_display {
            notes.push("The name puts a display space on the input side; this app expects a log or scene-linear input.".into());
        }
    }
    if from.said.has("adx16") || from.side.has("adx16") {
        notes.push("The name says ADX16, whose codes are scaled differently from ADX10: not supported as an input.".into());
    }
    // The output is a log space: not a look for a display.
    let out = |k: &[Keyword]| to.said.score(k).0 + Text::new(&sides.right).score(k).0;
    let display = GAMUT_KEYWORDS.iter().map(|g| out(g.1)).fold(0.0, f64::max) + TRANSFER_KEYWORDS.iter().map(|t| out(t.1)).fold(0.0, f64::max);
    if let (Some(o), true) = (best(&out), display < 1.5) {
        notes.push(format!("The output looks like {}, a log space and not a display: matching a look to it won't mean much.", o.0));
    }
    notes
}

/// Gray probe for one input/output pairing.
pub fn gray_probe(lut: &Lut, input: &InputSpace, output: &OutputSpace, interp: Interpolation) -> GrayProbe {
    let code = input.curve().encode(0.18);
    let out = lut.apply(&Vec3::new(code, code, code), interp);
    let lin = output.decode(&out);
    let nits = (output.rgb_to_xyz() * lin).y;
    let expected = default_display_middle_gray_nits(output);
    GrayProbe {
        input_code: code,
        output_code: [out.x, out.y, out.z],
        output_nits: nits,
        expected_nits: expected,
        stops_from_expected: (nits.max(1e-6) / expected).log2(),
    }
}

pub fn detect(lut: &Lut) -> Detection {
    let sides = Sides::new(lut);
    // Everything, for settings no side changes (peak, diffuse white, EI, ranges).
    let all = || lut.filename.iter().map(|f| f.rsplit_once('.').map_or(f.as_str(), |(a, _)| a)).chain(lut.title.iter().chain(&lut.comments).map(String::as_str));
    let text = Text::new(all());
    let from = Evidence::new(&sides.said_in, &sides.left, &sides.any);
    let to = Evidence::new(&sides.said_out, &sides.right, &sides.any);
    // Used when the output side says nothing ("P3D65_look_to_PQ"): the other side, at half.
    let other = Text::new(&sides.left);
    let out_score = |kws: &[Keyword]| to.score(kws);
    let mut notes = Vec::new();

    // ---------------- output gamut ----------------
    let gamut_scored: Vec<_> = GAMUT_KEYWORDS
        .iter()
        .map(|(g, kws)| {
            let (s, why) = out_score(kws);
            (*g, s, why)
        })
        .collect();
    let gamut_scored = or_other_side(gamut_scored, |g| other.score(GAMUT_KEYWORDS.iter().find(|k| k.0 == g).unwrap().1));
    let mut output_gamut = rank(gamut_scored, DisplayGamut::Rec709, "display gamut");

    // ---------------- output transfer ----------------
    let bare_gamma = |a: char, b: char| {
        Regex::new(&format!(r"(?:^|[^0-9.]){a}[.\-]{b}(?:$|[^0-9.])"))
            .unwrap()
            .is_match(&format!("{} {}", to.said.lower, to.side.lower))
    };
    let (_, out_max) = lut.output_extent();
    let mut tf_scored: Vec<(Tf, f64, Vec<String>)> = TRANSFER_KEYWORDS
        .iter()
        .map(|(t, kws)| {
            let (s, why) = out_score(kws);
            (*t, s, why)
        })
        .collect();
    if output_gamut.confidence != Confidence::None {
        // Only a name without any output transfer falls back to its other side.
        tf_scored = or_other_side(tf_scored, |t| other.score(TRANSFER_KEYWORDS.iter().find(|k| k.0 == t).unwrap().1));
    }
    for (tf, a, b) in [(Tf::G22, '2', '2'), (Tf::G24, '2', '4'), (Tf::G26, '2', '6')] {
        if bare_gamma(a, b) {
            let e = tf_scored.iter_mut().find(|e| e.0 == tf).unwrap();
            e.1 += 3.0;
            e.2.push(format!("“{a}.{b}” / “{a}-{b}” in name"));
        }
    }
    if out_max < 0.80 {
        let e = tf_scored.iter_mut().find(|e| e.0 == Tf::Pq).unwrap();
        e.1 += 2.0;
        e.2.push(format!("LUT output never exceeds {out_max:.3} (≈{:.0} nits if PQ)", pq_eotf(out_max)));
    }
    // Weak priors from the gamut when the name says nothing about the transfer.
    let tf_top = tf_scored.iter().map(|e| e.1).fold(0.0, f64::max);
    if tf_top == 0.0 {
        let (tf, why) = match output_gamut.value {
            DisplayGamut::Rec709 => (Tf::G24, "Rec.709 deliverables are usually gamma 2.4 (BT.1886)"),
            DisplayGamut::P3Dci => (Tf::G26, "P3-DCI implies cinema gamma 2.6"),
            DisplayGamut::P3D60 => (Tf::G26, "P3-D60 implies cinema gamma 2.6"),
            DisplayGamut::P3D65 => (Tf::G26, "P3-D65 is most often gamma 2.6"),
            DisplayGamut::Rec2020 => (Tf::Pq, "Rec.2020/2100 is most often PQ"),
        };
        let e = tf_scored.iter_mut().find(|e| e.0 == tf).unwrap();
        e.1 += 1.0;
        e.2.push(why.to_string());
    }

    let pq_peak = detect_pq_peak(&text, out_max);
    let to_transfer = |t: Tf| match t {
        Tf::G22 => DisplayTransfer::Gamma { gamma: 2.2 },
        Tf::G24 => DisplayTransfer::Gamma { gamma: 2.4 },
        Tf::G26 => DisplayTransfer::Gamma { gamma: 2.6 },
        Tf::Pq => DisplayTransfer::Pq { peak_nits: pq_peak.0 },
    };
    let tf_guess = rank(tf_scored, Tf::G24, "display transfer");
    let mut output_transfer = Guess {
        value: to_transfer(tf_guess.value),
        confidence: tf_guess.confidence,
        certainty: tf_guess.certainty,
        reasons: tf_guess.reasons,
        alternatives: tf_guess.alternatives.into_iter().map(|(t, s)| (to_transfer(t), s)).collect(),
    };
    if output_transfer.value.is_hdr() {
        output_transfer.reasons.push(pq_peak.1.clone());
    } else if out_max < 0.80 {
        notes.push(format!(
            "Output never exceeds {out_max:.3} although the name suggests gamma — check the output transfer."
        ));
    }
    if text.has("hlg") || text.has("=b67") {
        notes.push("Name mentions HLG, which is not supported; choose the closest output manually.".into());
    }

    // "P3 D60" can also mean a D60 white shown on a DCI projector: the LUT's own white tells.
    if output_gamut.value == DisplayGamut::P3D60 && lut.is_3d() {
        let top = lut.apply(&Vec3::repeat(1.0), Interpolation::Tetrahedral);
        let off = |g| {
            let o = OutputSpace::new(g, output_transfer.value);
            let x = o.rgb_to_xyz() * o.decode(&top);
            let s = x.sum();
            (x.x / s - whites::ACES.x).hypot(x.y / s - whites::ACES.y)
        };
        if off(DisplayGamut::P3Dci) < 0.002 && off(DisplayGamut::P3D60) > 0.004 {
            output_gamut.value = DisplayGamut::P3Dci;
            output_gamut.reasons.push("its white is D60 on a DCI projector, not on a P3-D60 display".into());
        }
    }
    if text.has("p3d55") {
        output_gamut.confidence = Confidence::Low;
        notes.push("The name says P3 with a D55 white, which isn't in the output list: colours will read too cool or green.".into());
    }
    let output = OutputSpace::new(output_gamut.value, output_transfer.value);

    // ---------------- input (camera) ----------------
    let ei = detect_ei(&text);
    let mut cam_scored: Vec<(InputSpace, f64, Vec<String>)> = CAMERA_SPACES
        .iter()
        .map(|cs| {
            let (s, why) = from.score(cs.keywords);
            let mut input = InputSpace::new(cs.id);
            if let (LogCurve::ArriLogC3 { .. }, Some(ei)) = (cs.curve, ei) {
                input.arri_ei = ei;
            }
            (input, s, why)
        })
        .collect();
    let any_text = cam_scored.iter().any(|c| c.1 > 0.0);
    if lut.is_3d() {
        for c in cam_scored.iter_mut() {
            if any_text && c.1 <= 0.0 {
                continue;
            }
            let p = gray_probe(lut, &c.0, &output, Interpolation::Tetrahedral);
            let w = 1.5 * (1.0 - p.stops_from_expected.abs() / 1.5).max(0.0);
            if w > 0.0 {
                c.1 += w;
                c.2.push(format!(
                    "its 18% gray lands {:+.2} stops from display middle gray",
                    p.stops_from_expected
                ));
            } else if any_text {
                c.2.push(format!(
                    "but its 18% gray lands {:+.2} stops from display middle gray",
                    p.stops_from_expected
                ));
            }
        }
    }
    let mut input = rank(cam_scored, InputSpace::new(CameraSpaceId::ArriLogC4Awg4), "camera");
    notes.extend(input_notes(&sides, &from, &to, any_text));
    if !any_text {
        input.confidence = Confidence::None;
        input.reasons.insert(
            0,
            "no camera named in file name or metadata; best guess from where 18% gray lands — please confirm".into(),
        );
    }
    if let (LogCurve::ArriLogC3 { .. }, Some(ei)) = (input.value.def().curve, ei) {
        input.reasons.push(format!("EI {ei} in name"));
    } else if matches!(input.value.def().curve, LogCurve::ArriLogC3 { .. }) {
        input.reasons.push("EI not stated; assuming EI 800".into());
    }

    // ---------------- range notes ----------------
    if text.squashed.contains("fullinfullout") || text.squashed.contains("fullrange") {
        notes.push("Metadata says full-range in/out.".into());
    }
    if text.squashed.contains("legal") || text.squashed.contains("videorange") || text.squashed.contains("smpterange") {
        notes.push("Metadata mentions legal/video range — check the range setting.".into());
    }
    notes.extend(lut.warnings.iter().cloned());
    if !lut.is_3d() {
        notes.push("1D LUT: it cannot change colour beyond per-channel curves; the fit will be near-diagonal in camera RGB.".into());
    }

    let middle_gray_hint = detect_diffuse_white(&text).map(|dw| {
        let g = dw * BT2408_GREY_NITS / BT2408_REF_WHITE_NITS;
        (g, format!("“DW{dw:.0}” in name: diffuse white {dw:.0} nits → middle gray ≈ {g:.1} nits"))
    });

    let probe = lut.is_3d().then(|| gray_probe(lut, &input.value, &output, Interpolation::Tetrahedral));

    Detection { input, output_gamut, output_transfer, probe, middle_gray_hint, notes }
}

fn detect_diffuse_white(text: &Text) -> Option<f64> {
    let re = Regex::new(r"(?:^|[^a-z])dw[\s_\-]?(\d{2,4})(?:$|[^0-9])").unwrap();
    let v: f64 = re.captures(&text.lower)?[1].parse().ok()?;
    (50.0..=1000.0).contains(&v).then_some(v)
}

fn detect_ei(text: &Text) -> Option<u16> {
    let re = Regex::new(r"(?:^|[^a-z])ei[\s_\-]?(\d{3,4})|(\d{3,4})[\s_\-]?ei(?:$|[^a-z])").unwrap();
    let found = re.captures_iter(&text.lower).find_map(|c| {
        let v: u16 = c.get(1).or(c.get(2))?.as_str().parse().ok()?;
        ARRI_LOGC3_EIS.contains(&v).then_some(v)
    });
    found
}

/// (peak nits, reason)
fn detect_pq_peak(text: &Text, out_max: f64) -> (f64, String) {
    let nits = Regex::new(r"(\d{3,5})[\s_\-]?nits?").unwrap();
    if let Some(c) = nits.captures(&text.lower) {
        if let Ok(v) = c[1].parse::<f64>() {
            if (100.0..=10000.0).contains(&v) {
                return (v, format!("peak {v:.0} nits from name"));
            }
        }
    }
    // "HDR_150-1000": diffuse white and peak.
    let pair = Regex::new(r"(?:hdr(?:2xy|xy2)?|pqp3d65|pqrec2020)[\s_\-](\d{2,4})-(\d{3,5})(?:$|[^0-9])").unwrap();
    if let Some(v) = pair.captures(&text.lower).and_then(|c| c[2].parse::<f64>().ok()) {
        if (100.0..=10000.0).contains(&v) {
            return (v, format!("peak {v:.0} nits from “white-peak” in name"));
        }
    }
    let k = Regex::new(r"(?:2084|pq|hdr)[\s_\-]*(\d{1,2}(?:\.\d)?)k(?:$|[^a-z0-9])").unwrap();
    if let Some(c) = k.captures(&text.lower) {
        if let Ok(v) = c[1].parse::<f64>() {
            let v = v * 1000.0;
            if (100.0..=10000.0).contains(&v) {
                return (v, format!("peak {v:.0} nits from “{}k” in name", &c[1]));
            }
        }
    }
    let est = pq_eotf(out_max.min(1.0));
    let snapped = PQ_PEAK_PRESETS
        .iter()
        .copied()
        .min_by(|a, b| (a - est).abs().partial_cmp(&(b - est).abs()).unwrap())
        .unwrap();
    if (snapped - est).abs() / snapped < 0.15 {
        (snapped, format!("peak ≈{est:.0} nits from LUT output range → {snapped:.0}"))
    } else {
        (1000.0, format!("peak not stated; LUT reaches ≈{est:.0} nits; assuming 1000"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lut::{Lut, Lut3D, LutFormat};

    fn named(name: &str) -> Lut {
        Lut {
            format: LutFormat::Cube,
            filename: Some(name.into()),
            title: None,
            comments: vec![],
            shaper: None,
            cube: Some(Lut3D::from_fn(2, |v| v)),
            warnings: vec![],
        }
    }

    #[test]
    fn arri_official_names() {
        let d = detect(&named("ARRI_LogC4-to-Gamma24_Rec709-D65_v1-65.cube"));
        assert_eq!(d.input.value.id, CameraSpaceId::ArriLogC4Awg4);
        assert_eq!(d.input.confidence, Confidence::High);
        assert_eq!(d.output_gamut.value, DisplayGamut::Rec709);
        assert_eq!(d.output_transfer.value, DisplayTransfer::Gamma { gamma: 2.4 });

        let d = detect(&named("ARRI_LogC4-to-Gamma26_P3-DCI_v1-65.cube"));
        assert_eq!(d.output_gamut.value, DisplayGamut::P3Dci);
        assert_eq!(d.output_transfer.value, DisplayTransfer::Gamma { gamma: 2.6 });

        let d = detect(&named("ARRI_LogC4-to-St2084_1K_Rec2100-D65_DW100_v1_65.cube"));
        assert_eq!(d.output_gamut.value, DisplayGamut::Rec2020);
        assert_eq!(d.output_transfer.value, DisplayTransfer::Pq { peak_nits: 1000.0 });
        assert!((d.middle_gray_hint.unwrap().0 - 100.0 * 26.0 / 203.0).abs() < 1e-9);

        let d = detect(&named("ARRI_LogC4-to-St2084-1K_P3-D65_DW100_v1-65.cube"));
        assert_eq!(d.output_gamut.value, DisplayGamut::P3D65);
        assert_eq!(d.output_transfer.value, DisplayTransfer::Pq { peak_nits: 1000.0 });
    }

    #[test]
    fn other_vendors() {
        let cases = [
            ("SLog3SGamut3.Cine_To_Rec709.cube", CameraSpaceId::SonySLog3SGamut3Cine),
            ("S-Log3_S-Gamut3_to_709.cube", CameraSpaceId::SonySLog3SGamut3),
            ("RWG_Log3G10 to REC709_BT1886.cube", CameraSpaceId::RedLog3G10Rwg),
            ("CanonLog3_CinemaGamut_to_BT709.cube", CameraSpaceId::CanonLog3CinemaGamut),
            ("Canon Log 2 to 709.cube", CameraSpaceId::CanonLog2CinemaGamut),
            ("VLog_to_V709.cube", CameraSpaceId::PanasonicVLogVGamut),
            ("Blackmagic Gen 5 Film to Video.cube", CameraSpaceId::BmdFilmGen5),
            ("F-Log2_to_BT709.cube", CameraSpaceId::FujiFLog2FGamut),
            ("F-Log_to_BT709.cube", CameraSpaceId::FujiFLogFGamut),
            ("DWG_DI_to_Rec709.cube", CameraSpaceId::DaVinciIntermediateDwg),
            ("ACEScct_to_P3D65.cube", CameraSpaceId::AcesCctAp1),
            ("ACES2065_to_Print_709G24.cube", CameraSpaceId::Aces2065Ap0),
            ("ACES2065-1_AP0_to_Rec709.cube", CameraSpaceId::Aces2065Ap0),
            ("AlexaV3_LookA_LogC2Video_Rec709_EE_davinci3d.cube", CameraSpaceId::ArriLogC3Awg3),
        ];
        for (name, want) in cases {
            assert_eq!(detect(&named(name)).input.value.id, want, "{name}");
        }
    }

    fn with_header(name: &str, header: &[&str]) -> Lut {
        Lut { comments: header.iter().map(|s| s.to_string()).collect(), ..named(name) }
    }

    /// Resolve's film looks say it all in the header.
    #[test]
    fn labelled_headers() {
        for (name, display, gamut, gamma) in [
            ("DCI-P3 Kodak 2383 D65.cube", "Display: DCI-P3, Gamma 2.6", DisplayGamut::P3Dci, 2.6),
            ("Rec709 Fujifilm 3513DI D55.cube", "Display: ITU-Rec.709, Gamma 2.4", DisplayGamut::Rec709, 2.4),
            ("renamed.cube", "Display: DCI-P3, Gamma 2.6", DisplayGamut::P3Dci, 2.6),
        ] {
            let d = detect(&with_header(
                name,
                &[
                    "Resolve Film Look LUT",
                    "Input: Cineon Log",
                    ": floating point data (range 0.0 - 1.0)",
                    "Output: Kodak 2383 film stock 'look' with D65 White Point",
                    ": floating point data (range 0.0 - 1.0)",
                    display,
                ],
            ));
            assert_eq!((d.input.value.id, d.input.confidence), (CameraSpaceId::CineonFilmLog, Confidence::High), "{name}");
            assert_eq!((d.output_gamut.value, d.output_gamut.confidence), (gamut, Confidence::High), "{name}: {:?}", d.output_gamut);
            assert_eq!(d.output_transfer.value, DisplayTransfer::Gamma { gamma });
            assert!(d.notes.is_empty(), "{:?}", d.notes);
        }
        // Other ways to write it: one line, "=", colour space / gamma on their own lines.
        for header in [
            &["Input: ARRI LogC4 / AWG4 | Output: P3-D65 / ST2084"][..],
            &["INPUT_COLORSPACE = LogC4, OUTPUT_COLORSPACE = P3-D65 PQ"],
            &["Source Gamut: AWG4", "Source Gamma: LogC4", "Target Gamut: P3-D65", "Target Gamma: PQ"],
            &["inputDescriptor: LogC4", "outputDescriptor: P3-D65 ST2084"],
        ] {
            let d = detect(&with_header("look.cube", header));
            assert_eq!(d.input.value.id, CameraSpaceId::ArriLogC4Awg4, "{header:?}");
            assert_eq!(d.output_gamut.value, DisplayGamut::P3D65, "{header:?}");
            assert!(d.output_transfer.value.is_hdr(), "{header:?}");
        }
        // The header wins over the name, and says so.
        let d = detect(&with_header("LogC3_look.cube", &["Input: S-Log3 / S-Gamut3.Cine", "Output: Rec.709"]));
        assert_eq!(d.input.value.id, CameraSpaceId::SonySLog3SGamut3Cine);
        assert!(d.notes.iter().any(|n| n.contains("using the header")), "{:?}", d.notes);
        // An input the app has no entry for is reported, not guessed at.
        let d = detect(&with_header("look.cube", &["Input: Panalog", "Output: Rec.709"]));
        assert_eq!(d.input.confidence, Confidence::None);
        assert!(d.notes.iter().any(|n| n.contains("“Panalog”")), "{:?}", d.notes);
    }

    /// "X to Y": X is the input, Y the output.
    #[test]
    fn sides_of_to() {
        let d = detect(&with_header("wide.cube", &["Gamut : Cinema Gamut to BT.709", "Gamma : Canon Log 2 to Wide DR", "Range : Full in / Full out"]));
        assert_eq!(d.input.value.id, CameraSpaceId::CanonLog2CinemaGamut);
        assert_eq!(d.output_gamut.value, DisplayGamut::Rec709);
        // Log out: the output's space isn't taken for the input, and is pointed out.
        for (name, want) in [
            ("CanonLog2_10-to-Cineon_FF.cube", CameraSpaceId::CanonLog2CinemaGamut),
            ("SonySLog3SGamut3Cine_to_ARRILogC3.cube", CameraSpaceId::SonySLog3SGamut3Cine),
            ("REDLog3G10WGRGB_to_ADX.cube", CameraSpaceId::RedLog3G10Rwg),
            ("SLog3SGamut3CineToLogC4.cube", CameraSpaceId::SonySLog3SGamut3Cine),
        ] {
            let d = detect(&named(name));
            assert_eq!(d.input.value.id, want, "{name}");
            assert!(d.input.confidence >= Confidence::Medium, "{name}");
            assert!(d.notes.iter().any(|n| n.contains("a log space")), "{name}: {:?}", d.notes);
        }
        let d = detect(&named("Rec709_to_ACEScct.cube"));
        assert_eq!(d.input.confidence, Confidence::None);
        assert!(d.notes.iter().any(|n| n.contains("display space on the input side")), "{:?}", d.notes);
        // Black handling and white moves are not a "to"; the last display is the output.
        let d = detect(&named("AlexaV3_LogC2Video_Rec709_Profile_To_DciP3_2-6_G1_D65toD60_Bradford_LumToZero.cube"));
        assert_eq!(d.input.value.id, CameraSpaceId::ArriLogC3Awg3);
        assert_eq!(d.output_gamut.value, DisplayGamut::P3Dci);
        assert_eq!(d.output_transfer.value, DisplayTransfer::Gamma { gamma: 2.6 });
        let d = detect(&named("LogC34_Look1_To_DciP3_D65_2-6_LumToZero.cube"));
        assert_eq!((d.output_gamut.value, d.output_gamut.confidence), (DisplayGamut::P3D65, Confidence::High));
    }

    #[test]
    fn p3_whites() {
        for (name, g) in [
            ("Look4-N_gn_Profile_To_DciP3_D60_2-6_G1_Og1_P1_LumToZero.dat", DisplayGamut::P3D60),
            ("Look4-N_gn_Profile_To_DciP3_D65_2-6_G1_Og1_P1_LumToZero.dat", DisplayGamut::P3D65),
            ("Look4-N_gn_Profile_To_DciP3_2-6_G1_Og1_P1_LumToZero.dat", DisplayGamut::P3Dci),
            ("Look4-N_gn_Profile_To_DciP3_2-6_G1_Og1_D55toD60_Bradford_P1_LumToZero.dat", DisplayGamut::P3Dci),
            ("ACEScct_to_P3DCI_D60Sim_48nits_Gamma2_6.cube", DisplayGamut::P3Dci),
            ("Look4-N_gn_Profile_To_sRGB_2-2_G1.dat", DisplayGamut::Rec709),
        ] {
            let d = detect(&named(name));
            assert_eq!(d.output_gamut.value, g, "{name}");
            assert!(d.output_gamut.confidence >= Confidence::Low, "{name}");
        }
        // A D60 white rendered in DCI codes, called "P3_D60".
        let dci = OutputSpace::new(DisplayGamut::P3Dci, DisplayTransfer::Gamma { gamma: 2.6 });
        let w = dci.encode(&(dci.xyz_to_rgb() * whites::ACES.to_xyz() * 88.0));
        let mut l = named("LogC2Video_P3_D60lumfit.cube");
        l.cube = Some(Lut3D::from_fn(2, |v| v.component_mul(&w)));
        assert_eq!(detect(&l).output_gamut.value, DisplayGamut::P3Dci);
    }

    #[test]
    fn large_format_is_not_f_log() {
        let d = detect(&named("ASC_LF_LogC_RmpP3_ff.cube"));
        assert_eq!(d.input.value.id, CameraSpaceId::ArriLogC3Awg3);
    }

    #[test]
    fn pq_run_into_the_gamut() {
        for name in ["show_LogC_PQP3D65_HDR_150-1000.cube", "LogC33_Look1_To_DciP3_2-6_G1_LumToZero_PQP3D65_HDR2xy_150-1000.cube"] {
            let d = detect(&named(name));
            assert_eq!(d.output_gamut.value, DisplayGamut::P3D65, "{name}");
            assert_eq!(d.output_transfer.value, DisplayTransfer::Pq { peak_nits: 1000.0 }, "{name}");
        }
        let d = detect(&named("Look1_Vision_DciP3_Profile_To_Rec709_2-4_G1.dat"));
        assert_eq!(d.output_gamut.value, DisplayGamut::Rec709);
        assert!(d.notes.is_empty(), "a look's own profile is not its input: {:?}", d.notes);
    }

    #[test]
    fn film_logs() {
        let d = detect(&named("Cineon_look_Rec709.cube"));
        assert_eq!((d.input.value.id, d.input.confidence), (CameraSpaceId::CineonFilmLog, Confidence::High));
        for name in ["ADX10_to_P3D65.cube", "ADX_look_Rec709.cube"] {
            assert_eq!(detect(&named(name)).input.value.id, CameraSpaceId::Adx10, "{name}");
        }
        let d = detect(&named("ADX16_to_Rec709.cube"));
        assert!(d.notes.iter().any(|n| n.contains("ADX16")), "{:?}", d.notes);
    }

    #[test]
    fn ei_and_ambiguity() {
        let d = detect(&named("LogC3_EI1280_to_709.cube"));
        assert_eq!(d.input.value.arri_ei, 1280);
        let d = detect(&named("SLog3_to_709.cube"));
        assert!(d.input.confidence <= Confidence::Low, "S-Log3 alone is ambiguous between gamuts");
        let d = detect(&named("mylook_v2.cube"));
        assert_eq!(d.input.confidence, Confidence::None);
    }
}
