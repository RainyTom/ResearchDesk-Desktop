//! Corpus-derived lexical cues from the library ranker. Exact index terms stay
//! first; cues only widen a zero-hit fallback or re-score opened passages.
mod tests;

use super::rank::Query;

/// Hard bound for cue terms handed to one local search or scoring pass.
const MAX_CUES: usize = 16;

/// Bounded expansion cues for scoring passages already opened, never evidence.
pub(super) fn expanded(question: &str) -> Vec<String> {
    merge_terms(&[], &rd_library::expansion_terms(question), MAX_CUES)
}

/// Cues not already tried by an exact search, for its zero-hit fallback only.
pub(super) fn fallback_terms(question: &str, tried: &[String]) -> Vec<String> {
    merge_terms(tried, &rd_library::expansion_terms(question), MAX_CUES)
}

/// New sanitized terms from `extra`, case-insensitively disjoint from `base`.
fn merge_terms(base: &[String], extra: &[String], cap: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for term in extra {
        if out.len() == cap {
            break;
        }
        let term = term.trim().to_ascii_lowercase();
        if term.is_empty()
            || term.contains('\0')
            || term.chars().count() > 64
            || base.iter().any(|t| t.eq_ignore_ascii_case(&term))
            || out.iter().any(|t| t.eq_ignore_ascii_case(&term))
        {
            continue;
        }
        out.push(term);
    }
    out
}

/// Attach the bounded cues to `query` scoring; index terms are unchanged.
pub(super) fn cue(query: &mut Query, question: &str) {
    query.add_terms(&expanded(question));
}
