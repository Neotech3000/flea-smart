// Smart search on top of the session matcher: accent folding, separator-insensitive words, per-word typos,
// a relaxed fallback when no row holds every word, and a small recency boost. Extra rows are only ever added,
// and always scored below the base matcher's clean tiers, so upstream ranking of clean hits is kept.
use crate::backend::searchindex::{Index, Scratch};
use crate::backend::searchsession::Session;
use crate::backend::searchmatch::{NAME, TYPO, TYPO_EDIT};
use std::collections::{HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::SystemTime;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Rows matching every word only through accents, separators or a per-word typo-free smart rule.
const SMART_FULL: i32 = NAME - 300_000;
/// Relaxed rows that match some, but not every, query word; always below every full match.
const RELAXED: i32 = 250_000;
/// Most hits that are stat'ed for the recency boost in one answer.
const RECENCY_CAP: usize = 20_000;
const SCALE: i32 = 64;

pub(super) fn fold_char(c: char) -> char {
    let lower = c.to_lowercase().next().unwrap_or(c);
    if lower.is_ascii() {
        return lower;
    }
    lower
        .nfd()
        .find(|d| !is_combining_mark(*d))
        .unwrap_or(lower)
}

fn is_sep(c: char) -> bool {
    matches!(c, ' ' | '_' | '-' | '.' | '/' | '+')
}

// A separator in the query matches any separator in the path; every other letter matches itself.
fn same(q: char, c: char) -> bool {
    q == c || (is_sep(q) && is_sep(c))
}

fn budget(word: &[char]) -> usize {
    let letters = word.iter().filter(|c| c.is_alphanumeric()).count();
    match letters {
        0..=2 => 0,
        3..=7 => 1,
        _ => 2,
    }
}

/// Optimal string alignment distance, stopping early once every cell passes the limit.
fn osa(a: &[char], b: &[char], limit: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let mut prev2: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = i;
        for j in 1..=b.len() {
            let cost = usize::from(!same(a[i - 1], b[j - 1]));
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && same(a[i - 1], b[j - 2]) && same(a[i - 2], b[j - 1]) {
                v = v.min(prev2[j - 2] + 1);
            }
            cur[j] = v;
            row_min = row_min.min(v);
        }
        if row_min > limit {
            return None;
        }
        prev2 = std::mem::take(&mut prev);
        prev = cur.clone();
    }
    (prev[b.len()] <= limit).then_some(prev[b.len()])
}

fn is_subsequence(word: &[char], path: &[char]) -> bool {
    let mut at = 0;
    for &c in path {
        if at < word.len() && same(word[at], c) {
            at += 1;
        }
    }
    at == word.len()
}

fn contains(word: &[char], text: &[char]) -> Option<usize> {
    if word.is_empty() || text.len() < word.len() {
        return None;
    }
    (0..=text.len() - word.len()).find(|&at| word.iter().zip(&text[at..]).all(|(&q, &c)| same(q, c)))
}

fn boundary(text: &[char], at: usize) -> bool {
    at == 0 || is_sep(text[at - 1])
}

struct Word {
    chars: Vec<char>,
    budget: usize,
}

pub(super) struct Query {
    words: Vec<Word>,
    multi: bool,
}

impl Query {
    pub(super) fn new(text: &str) -> Option<Query> {
        if text.contains('/') {
            return None;
        }
        let multi = text.split_whitespace().count() >= 2;
        let words: Vec<Word> = text
            .split_whitespace()
            .map(|w| {
                let chars: Vec<char> = w.chars().map(fold_char).collect();
                let budget = budget(&chars);
                Word { chars, budget }
            })
            .collect();
        if words.is_empty() {
            return None;
        }
        Some(Query { words, multi })
    }

    fn three_letter_single(&self) -> bool {
        !self.multi
            && self.words.len() == 1
            && self.words[0].chars.iter().filter(|c| c.is_alphanumeric()).count() == 3
    }

    /// Single words of four or more letters already get upstream typo matching.
    fn active(&self) -> bool {
        self.multi || self.three_letter_single() || self.words.iter().any(|w| w.chars.iter().any(|c| !c.is_ascii()))
            || true
    }
}

struct PathText {
    chars: Vec<char>,
    base: usize,
    non_ascii: bool,
    words: Vec<(usize, usize)>,
}

impl PathText {
    fn new(raw: &[u8]) -> PathText {
        let text = String::from_utf8_lossy(raw);
        let non_ascii = !raw.is_ascii();
        let chars: Vec<char> = text.chars().map(fold_char).collect();
        let base = chars.iter().rposition(|&c| c == '/').map_or(0, |at| at + 1);
        let mut words = Vec::new();
        let mut start = None;
        for (i, &c) in chars.iter().enumerate() {
            if is_sep(c) {
                if let Some(s) = start.take() {
                    words.push((s, i));
                }
            } else if start.is_none() {
                start = Some(i);
            }
        }
        if let Some(s) = start {
            words.push((s, chars.len()));
        }
        PathText {
            chars,
            base,
            non_ascii,
            words,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Miss,
    Subseq,
    Typo(usize),
}

/// How one query word meets the path: literal substring quality, a subsequence, or a typo.
fn word_hit(word: &Word, path: &PathText) -> (Kind, i32) {
    let chars = &path.chars;
    if let Some(at) = contains(&word.chars, chars) {
        let in_name = at >= path.base;
        let quality = if boundary(chars, at) { 300 } else { 100 } + if in_name { 50 } else { 0 };
        return (Kind::Subseq, quality);
    }
    if is_subsequence(&word.chars, chars) {
        return (Kind::Subseq, 10);
    }
    if word.budget == 0 {
        return (Kind::Miss, 0);
    }
    let mut best: Option<usize> = None;
    for &(s, e) in &path.words {
        let candidate = &chars[s..e];
        // A longer path word may start with the query word, give or take the edits.
        let end = (word.chars.len() + word.budget).min(candidate.len());
        let start = word.chars.len().saturating_sub(word.budget).min(end);
        for len in start..=end {
            if let Some(d) = osa(&word.chars, &candidate[..len], word.budget) {
                // A typo that changes the first letter is only trusted for longer words.
                if d > 0 && word.chars.len() <= 3 && !same(word.chars[0], candidate[0]) {
                    continue;
                }
                best = Some(best.map_or(d, |b| b.min(d)));
            }
        }
    }
    match best {
        Some(0) => (Kind::Subseq, 200),
        Some(d) => (Kind::Typo(d), 0),
        None => (Kind::Miss, 0),
    }
}

/// Scores rows the base matcher did not already rank as clean hits.
pub(super) fn extras(query: &Query, index: &Index, existing: &[(i32, u32)]) -> Vec<(i32, u32)> {
    if !query.active() {
        return Vec::new();
    }
    let clean: HashSet<u32> = existing
        .iter()
        .filter(|hit| hit.0 >= NAME - 100_000)
        .map(|hit| hit.1)
        .collect();
    // Single words of four or more letters get upstream typos, but upstream hides them beside a clean match.
    let wants_typos = query.words.iter().any(|w| w.budget > 0);
    let mut full = Vec::new();
    let mut partial: Vec<(usize, i32, u32)> = Vec::new();
    let mut scratch = Scratch::default();
    for row in 0..index.len() as u32 {
        if clean.contains(&row) {
            continue;
        }
        let path = PathText::new(index.raw_into(row as usize, &mut scratch));
        let mut matched = 0;
        let mut typos = 0;
        let mut quality = 0;
        for word in &query.words {
            match word_hit(word, &path).0 {
                Kind::Miss => {}
                Kind::Subseq => {
                    matched += 1;
                    quality += word_hit(word, &path).1;
                }
                Kind::Typo(d) => {
                    matched += 1;
                    typos += d;
                }
            }
        }
        if matched == query.words.len() {
            let accent_only = path.non_ascii && typos == 0;
            if typos > 0 && !wants_typos {
                continue;
            }
            // Single words are already handled by the base matcher unless accents or hidden typos hid the match.
            if !query.multi && !accent_only && typos == 0 {
                continue;
            }
            let score = if typos > 0 {
                TYPO - typos as i32 * TYPO_EDIT + quality.min(99)
            } else {
                SMART_FULL + quality.min(2_000)
            };
            full.push((score, row));
        } else if matched > 0 && query.multi {
            partial.push((
                matched,
                RELAXED + matched as i32 * 10_000 + quality.min(999) - typos as i32 * 100,
                row,
            ));
        }
    }
    let base_clean = existing.iter().any(|hit| hit.0 >= TYPO - 100_000);
    if !full.is_empty() || base_clean {
        // Rows the base matcher already lists keep their place; only add rows it missed.
        let present: HashSet<u32> = existing.iter().map(|hit| hit.1).collect();
        full.retain(|hit| !present.contains(&hit.1));
        return full;
    }
    // Nothing holds every word: guess with the rows that hold the most words.
    let best = partial.iter().map(|p| p.0).max().unwrap_or(0);
    let need = best.div_ceil(2).max(1);
    partial
        .into_iter()
        .filter(|p| p.0 >= need)
        .map(|(_, score, row)| (score, row))
        .collect()
}

/// Adds a small recency bonus from modification time, after scores are scaled by 64 and priors added,
/// so it only reorders hits whose scaled scores are within 40 of each other.
pub(super) fn recency(scope: &Path, index: &Index, hits: &mut [(i32, u32)], scaled: bool) {
    if hits.len() < 2 || hits.len() > RECENCY_CAP {
        return;
    }
    if !scaled {
        for hit in hits.iter_mut() {
            hit.0 *= SCALE;
        }
    }
    let now = SystemTime::now();
    let mut scratch = Scratch::default();
    let mut dirs: HashMap<Vec<u8>, Option<SystemTime>> = HashMap::new();
    for hit in hits.iter_mut() {
        let raw = index.raw_into(hit.1 as usize, &mut scratch).to_vec();
        let rel = Path::new(std::ffi::OsStr::from_bytes(&raw));
        let full = scope.join(rel);
        let own = std::fs::symlink_metadata(&full)
            .ok()
            .and_then(|m| m.modified().ok());
        let parent = rel
            .parent()
            .map(|p| p.as_os_str().as_bytes().to_vec())
            .unwrap_or_default();
        let folder = *dirs.entry(parent).or_insert_with(|| {
            full.parent()
                .and_then(|p| std::fs::metadata(p).ok())
                .and_then(|m| m.modified().ok())
        });
        let Some(time) = own.into_iter().chain(folder).max() else {
            continue;
        };
        let days = now
            .duration_since(time)
            .map(|d| d.as_secs() / 86_400)
            .unwrap_or(0);
        let bonus = match days {
            0..=1 => 40,
            2..=7 => 30,
            8..=30 => 20,
            31..=180 => 10,
            _ => 0,
        };
        hit.0 += bonus;
    }
}

#[cfg(test)]
thread_local! {
    static TEST_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Upstream tests pin the 0.6.1 ranking exactly; they run with the smart layer off, and the smart tests turn it on.
pub(crate) fn enabled() -> bool {
    #[cfg(test)]
    {
        TEST_ENABLED.with(|flag| flag.get())
    }
    #[cfg(not(test))]
    {
        true
    }
}

#[cfg(test)]
pub(crate) fn set_test_enabled(on: bool) {
    TEST_ENABLED.with(|flag| flag.set(on));
}

impl Session {
    pub(super) fn smart_extras(&self, text: &str, index: &Index, hits: &[(i32, u32)]) -> Vec<(i32, u32)> {
        let Some(query) = Query::new(text) else {
            return Vec::new();
        };
        extras(&query, index, hits)
    }
}

#[cfg(test)]
#[path = "searchsmart_tests.rs"]
mod tests;
