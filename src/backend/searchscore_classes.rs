use crate::backend::searchmatch::{
    ALIGNED, EXACT, HIT_SPAN, LOOSE, LOOSE_FALLBACK_PENALTY, MAX_EDITS, NAME, PENDING_ALIGNED,
    PENDING_NAME, PENDING_PATH, PREFIX, SHADOW_TYPO, TYPO, TYPO_EDIT, WORD,
};

pub(crate) const CLASSES: usize = 7;
pub(crate) const TYPO_CLASS: usize = 5;

// The class of a pass-1 score, best first; no prior bonus lets a row outrank a row of an earlier class.
pub(crate) fn class(score: i32) -> usize {
    match score {
        PENDING_ALIGNED => class(ALIGNED),
        PENDING_NAME | PENDING_PATH => class(NAME),
        _ => [
            EXACT,
            PREFIX,
            WORD,
            ALIGNED - HIT_SPAN,
            NAME - HIT_SPAN,
            SHADOW_TYPO - MAX_EDITS as i32 * TYPO_EDIT,
        ]
        .iter()
        .position(|&floor| score >= floor)
        .unwrap_or(CLASSES - 1),
    }
}

// The pass-1 hits of each class, best class first.
pub(crate) fn class_counts(hits: &[(i32, u32)]) -> [usize; CLASSES] {
    let mut counts = [0usize; CLASSES];
    for hit in hits {
        counts[class(hit.0)] += 1;
    }
    counts
}

// The last class the best `window` hits reach; None when the window is empty.
pub(crate) fn boundary(hits: &[(i32, u32)], window: usize) -> Option<usize> {
    last_class(&class_counts(hits), window)
}

pub(crate) fn last_class(counts: &[usize; CLASSES], window: usize) -> Option<usize> {
    let window = window.min(counts.iter().sum());
    if window == 0 {
        return None;
    }
    let mut reached = 0;
    counts.iter().position(|&count| {
        reached += count;
        reached >= window
    })
}

// Shadow rows are never listed; typo rows stay listed below clean matches.
pub(crate) fn hide_typos(
    hits: &mut Vec<(i32, u32)>,
    counts: &mut [usize; CLASSES],
    budget: usize,
) -> usize {
    if budget == 0 || counts[TYPO_CLASS] == 0 {
        return 0;
    }
    // Smart search: typo rows stay listed, ranked below every clean match by their own lower tier;
    // only shadow rows, which no answer lists, are dropped. Upstream tests keep the old rule.
    if crate::backend::searchsession::smart::enabled() {
        let _ = with_loose_fallback;
        let before = hits.len();
        hits.retain(|hit| {
            if class(hit.0) != TYPO_CLASS || hit.0 > SHADOW_TYPO {
                return true;
            }
            counts[TYPO_CLASS] -= 1;
            false
        });
        return before - hits.len();
    }
    let real = counts[..=class(WORD)].iter().any(|&count| count > 0);
    let before = hits.len();
    hits.retain_mut(|hit| {
        if class(hit.0) != TYPO_CLASS {
            return true;
        }
        if !real && hit.0 > SHADOW_TYPO {
            return true;
        }
        counts[TYPO_CLASS] -= 1;
        if real && with_loose_fallback(hit.0) {
            hit.0 = LOOSE;
            counts[CLASSES - 1] += 1;
            return true;
        }
        false
    });
    before - hits.len()
}

// A matched path can fall back to its loose subsequence when an exact basename hides typos.
pub(crate) fn drop_typos(hits: &mut Vec<(i32, u32)>) {
    hits.retain_mut(|hit| {
        if class(hit.0) != TYPO_CLASS {
            return true;
        }
        if !with_loose_fallback(hit.0) {
            return false;
        }
        hit.0 = LOOSE;
        true
    });
}

fn with_loose_fallback(score: i32) -> bool {
    (TYPO - score) % TYPO_EDIT == LOOSE_FALLBACK_PENALTY
}
