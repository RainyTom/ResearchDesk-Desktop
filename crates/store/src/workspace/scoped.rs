//! Scope-restricted literal hits over the local search projection.
//!
//! The caller supplies the exact keys and revisions that may be read. Keys and
//! terms are always bound parameters, the allowed predicate runs before
//! `LIMIT`, and only a bounded snippet is returned per hit.
use std::collections::{BTreeMap, BTreeSet};

use rd_core::{DeskError, DocumentId, PaperId, Result, Revision};
use rusqlite::params;

use crate::Store;

// Canonical page keys are `page:<64 hex>:<positive u32>:original|translation`.
// The round trip through printf rejects page 0, leading zeros, non-numeric
// pages, extra suffixes and pages above u32::MAX that a prefix seek would
// otherwise accept from a malformed projection row. The fragments are inlined
// in each single-literal statement: `concat!` cannot splice const identifiers.

// ?1 scope, ?2 exact keys, ?3/?4/?5 page-kind SHA-256 hex, ?6 quoted FTS
// phrase, ?7 limit. The FTS index supplies candidates; the allowed predicate
// still runs before the limit so excluded hits never consume top-k slots.
const SCOPED_TRIGRAM: &str = r#"
    SELECT d.key, snippet(search_fts, 0, '', '', '…', 48)
    FROM search_fts JOIN search_document AS d ON d.id = search_fts.rowid
    WHERE d.scope = ?1 AND search_fts MATCH ?6 AND (
        d.key IN (SELECT value FROM json_each(?2))
        OR (substr(d.key, 6, 64) IN (SELECT value FROM json_each(?3))
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND (d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
                 OR d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))))
        OR (substr(d.key, 6, 64) IN (SELECT value FROM json_each(?4))
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER)))
        OR (substr(d.key, 6, 64) IN (SELECT value FROM json_each(?5))
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))))
    ORDER BY search_fts.rank, d.key LIMIT ?7"#;

// Short terms cannot use the trigram index, so candidate keys are driven by
// the allowed set itself: point lookups for exact keys and prefix range seeks
// for page revisions. Each branch emits keys only; the short-term EXISTS runs
// inside the branch on that row, and bodies are fetched by key afterwards for
// matching rows only. The EXISTS first tries case-sensitive instr, which is
// exact for CJK and other caseless text; ASCII case folding engages only for
// terms containing an ASCII letter (?8), guarded by CASE so lower(body) is
// never evaluated for caseless terms. The hits CTE materializes matching rows
// only, computing lower(body) once per row (?9) for the snippet and matched
// expressions below. Literal branches are disjoint by construction (see
// normalize_allowed), so UNION ALL between them cannot duplicate a key.
// ?1 scope, ?2 exact, ?3/?4/?5 page-kind hex, ?6 all terms, ?7 short terms,
// ?8 short-term ASCII fold, ?9 all-terms ASCII fold, ?10 limit.
const SCOPED_SHORT: &str = r#"
    WITH candidate_keys AS (
        SELECT d.key AS key FROM (SELECT DISTINCT value AS k FROM json_each(?2)) e
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key = e.k
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
        UNION ALL
        SELECT d.key FROM (SELECT DISTINCT value AS sha FROM json_each(?3)) a
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key >= 'page:' || a.sha || ':' AND d.key < 'page:' || a.sha || ';'
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND (d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
                 OR d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER)))
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
        UNION ALL
        SELECT d.key FROM (SELECT DISTINCT value AS sha FROM json_each(?4)) a
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key >= 'page:' || a.sha || ':' AND d.key < 'page:' || a.sha || ';'
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
        UNION ALL
        SELECT d.key FROM (SELECT DISTINCT value AS sha FROM json_each(?5)) a
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key >= 'page:' || a.sha || ':' AND d.key < 'page:' || a.sha || ';'
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
    ), hits AS MATERIALIZED (
        SELECT d.key AS key, d.body AS body,
            CASE WHEN ?9 THEN lower(d.body) ELSE d.body END AS lowered
        FROM candidate_keys k JOIN search_document d ON d.scope = ?1 AND d.key = k.key
    )
    SELECT key,
        substr(body, max(1, coalesce((SELECT min(instr(lowered, lower(t.value))) FROM json_each(?6) t WHERE instr(lowered, lower(t.value)) > 0), 1) - 24), 50) AS snippet,
        (SELECT count(*) FROM json_each(?6) t WHERE instr(lowered, lower(t.value)) > 0) AS matched
    FROM hits
    ORDER BY matched DESC, key LIMIT ?10"#;

// Mixed queries keep the trigram path for long terms and add only the
// short-term literal keys, merged and deduped by key before ranking; the
// literal branches and hits CTE work exactly as in SCOPED_SHORT.
// ?1 scope, ?2 exact, ?3/?4/?5 page-kind hex, ?6 all terms, ?7 short terms,
// ?8 short-term ASCII fold, ?9 all-terms ASCII fold, ?10 quoted long phrase,
// ?11 limit.
const SCOPED_MIXED: &str = r#"
    WITH literal_keys AS (
        SELECT d.key AS key FROM (SELECT DISTINCT value AS k FROM json_each(?2)) e
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key = e.k
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
        UNION ALL
        SELECT d.key FROM (SELECT DISTINCT value AS sha FROM json_each(?3)) a
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key >= 'page:' || a.sha || ':' AND d.key < 'page:' || a.sha || ';'
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND (d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
                 OR d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER)))
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
        UNION ALL
        SELECT d.key FROM (SELECT DISTINCT value AS sha FROM json_each(?4)) a
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key >= 'page:' || a.sha || ':' AND d.key < 'page:' || a.sha || ';'
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
        UNION ALL
        SELECT d.key FROM (SELECT DISTINCT value AS sha FROM json_each(?5)) a
        CROSS JOIN search_document d
        WHERE d.scope = ?1 AND d.key >= 'page:' || a.sha || ':' AND d.key < 'page:' || a.sha || ';'
            AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
            AND d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
            AND EXISTS (SELECT 1 FROM json_each(?7) t WHERE instr(d.body, t.value) > 0 OR CASE WHEN ?8 THEN instr(lower(d.body), lower(t.value)) > 0 ELSE 0 END)
    ), candidate_keys AS (
        SELECT key FROM literal_keys
        UNION
        SELECT d.key FROM search_fts JOIN search_document AS d ON d.id = search_fts.rowid
        WHERE d.scope = ?1 AND search_fts MATCH ?10 AND (
            d.key IN (SELECT value FROM json_each(?2))
            OR (substr(d.key, 6, 64) IN (SELECT value FROM json_each(?3))
                AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
                AND (d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))
                     OR d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))))
            OR (substr(d.key, 6, 64) IN (SELECT value FROM json_each(?4))
                AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
                AND d.key = printf('page:%s:%d:original', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER)))
            OR (substr(d.key, 6, 64) IN (SELECT value FROM json_each(?5))
                AND CAST(substr(d.key, 71) AS INTEGER) BETWEEN 1 AND 4294967295
                AND d.key = printf('page:%s:%d:translation', substr(d.key, 6, 64), CAST(substr(d.key, 71) AS INTEGER))))
    ), hits AS MATERIALIZED (
        SELECT d.key AS key, d.body AS body,
            CASE WHEN ?9 THEN lower(d.body) ELSE d.body END AS lowered
        FROM candidate_keys k JOIN search_document d ON d.scope = ?1 AND d.key = k.key
    )
    SELECT key,
        substr(body, max(1, coalesce((SELECT min(instr(lowered, lower(t.value))) FROM json_each(?6) t WHERE instr(lowered, lower(t.value)) > 0), 1) - 24), 50) AS snippet,
        (SELECT count(*) FROM json_each(?6) t WHERE instr(lowered, lower(t.value)) > 0) AS matched
    FROM hits
    ORDER BY matched DESC, key LIMIT ?11"#;

struct Allowed {
    exact: Vec<String>,
    page_any: Vec<String>,
    page_original: Vec<String>,
    page_translation: Vec<String>,
}

impl Allowed {
    fn is_empty(&self) -> bool {
        self.exact.is_empty()
            && self.page_any.is_empty()
            && self.page_original.is_empty()
            && self.page_translation.is_empty()
    }
}

fn canonical_revision(text: &str) -> Option<String> {
    let revision = text.parse::<Revision>().ok()?;
    (revision.to_string() == text).then(|| text.to_owned())
}

fn has_ascii_letter(term: &str) -> bool {
    term.bytes().any(|b| b.is_ascii_alphabetic())
}

fn canonical_page(text: &str) -> bool {
    text.parse::<u32>()
        .is_ok_and(|page| page > 0 && page.to_string() == text)
}

/// Keep only canonical allowed forms. Invalid entries contribute nothing:
/// page revisions must be one unambiguous lowercase SHA-256, exact paper and
/// note keys must round-trip through their typed identifiers, and exact page
/// keys already covered by a page prefix are dropped so rows cannot repeat.
fn normalize_allowed(allowed: &[String]) -> Allowed {
    const ORIGINAL: u8 = 1;
    const TRANSLATION: u8 = 2;
    let mut exact = BTreeSet::new();
    let mut exact_pages: Vec<(String, String, u8)> = Vec::new();
    let mut pages: BTreeMap<String, u8> = BTreeMap::new();
    for key in allowed {
        if let Some(rest) = key.strip_prefix("paper:") {
            let mut parts = rest.split(':');
            if let (Some(id), Some(field), None) = (parts.next(), parts.next(), parts.next())
                && matches!(field, "title" | "authors" | "note" | "metadata")
                && id
                    .parse::<PaperId>()
                    .is_ok_and(|parsed| parsed.to_string() == id)
            {
                exact.insert(key.clone());
            }
        } else if let Some(rest) = key.strip_prefix("note:") {
            if rest
                .parse::<DocumentId>()
                .is_ok_and(|parsed| parsed.to_string() == rest)
            {
                exact.insert(key.clone());
            }
        } else if let Some(rest) = key.strip_prefix("page:") {
            let mut parts = rest.split(':');
            let (Some(sha), Some(kind_or_page)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Some(sha) = canonical_revision(sha) else {
                continue;
            };
            match (kind_or_page, parts.next(), parts.next()) {
                // `page:<sha>:` covers both kinds; `page:<sha>:original` and
                // `page:<sha>:translation` cover one kind.
                ("", None, None) => {
                    *pages.entry(sha).or_default() |= ORIGINAL | TRANSLATION;
                }
                ("original", None, None) => {
                    *pages.entry(sha).or_default() |= ORIGINAL;
                }
                ("translation", None, None) => {
                    *pages.entry(sha).or_default() |= TRANSLATION;
                }
                (page, Some("original"), None) if canonical_page(page) => {
                    exact_pages.push((key.clone(), sha, ORIGINAL));
                }
                (page, Some("translation"), None) if canonical_page(page) => {
                    exact_pages.push((key.clone(), sha, TRANSLATION));
                }
                _ => {}
            }
        }
    }
    for (key, sha, bit) in exact_pages {
        if pages.get(&sha).is_none_or(|mask| mask & bit == 0) {
            exact.insert(key);
        }
    }
    let mut allowed = Allowed {
        exact: exact.into_iter().collect(),
        page_any: Vec::new(),
        page_original: Vec::new(),
        page_translation: Vec::new(),
    };
    for (sha, mask) in pages {
        if mask == ORIGINAL | TRANSLATION {
            allowed.page_any.push(sha);
        } else {
            if mask & ORIGINAL != 0 {
                allowed.page_original.push(sha.clone());
            }
            if mask & TRANSLATION != 0 {
                allowed.page_translation.push(sha);
            }
        }
    }
    allowed
}

impl Store {
    /// Returns up to `limit` `(key, snippet)` pairs in `scope` whose body
    /// contains at least one literal term and whose key is allowed.
    ///
    /// Each allowed entry is an exact canonical `paper:<id>:<field>` or
    /// `note:<id>` key, an exact canonical page key, or a page prefix
    /// `page:<sha>:`, `page:<sha>:original` or `page:<sha>:translation`
    /// covering only canonical positive-page keys of that revision and kind.
    /// Allowed filtering runs before `limit`; invalid entries match nothing.
    /// Terms of three or more characters use quoted FTS5 phrases ordered by
    /// rank then key. Any shorter (or whitespace-only) term uses a literal
    /// scan of the allowed candidates; when long terms are also present they
    /// still go through FTS5 and the two key sets are merged and deduped
    /// before ranking by matched term count then key. Literal branches emit
    /// keys only and test short terms with case-sensitive `instr` first —
    /// exact for caseless text such as CJK — engaging ASCII case folding only
    /// when a term contains an ASCII letter; matching bodies are fetched by
    /// key afterwards with the folded body computed once per row. Empty
    /// allowed/terms and `limit == 0` return no
    /// hits, duplicate entries never duplicate a hit, and NUL terms are errors.
    pub fn scoped_hits(
        &self,
        scope: &str,
        allowed: &[String],
        terms: &[String],
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        if limit == 0 || allowed.is_empty() {
            return Ok(Vec::new());
        }
        let terms: BTreeSet<String> = terms
            .iter()
            .filter(|term| !term.is_empty())
            .cloned()
            .collect();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        if terms.iter().any(|term| term.contains('\0')) {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Remove null characters from the search term and try again.",
                    "检索词含空字符，请移除后重试。"
                )
                .into(),
            ));
        }
        let allowed = normalize_allowed(allowed);
        if allowed.is_empty() {
            return Ok(Vec::new());
        }
        let scope = scope.to_owned();
        let exact = serde_json::to_string(&allowed.exact)?;
        let page_any = serde_json::to_string(&allowed.page_any)?;
        let page_original = serde_json::to_string(&allowed.page_original)?;
        let page_translation = serde_json::to_string(&allowed.page_translation)?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        // The trigram tokenizer needs three characters and at least one token;
        // whitespace-only terms stay literal so their MATCH phrase is never empty.
        let (short, long): (Vec<String>, Vec<String>) = terms.iter().cloned().partition(|term| {
            term.chars().nth(2).is_none() || term.chars().all(|c| c.is_whitespace())
        });
        // One bound parameter holds the whole quoted OR phrase; doubling
        // embedded quotes keeps operators and punctuation literal.
        let quote = |terms: &[String]| {
            terms
                .iter()
                .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" OR ")
        };
        if short.is_empty() {
            let phrase = quote(&long);
            self.0.db.call(move |db| {
                db.prepare_cached(SCOPED_TRIGRAM)?
                    .query_map(
                        params![
                            scope,
                            exact,
                            page_any,
                            page_original,
                            page_translation,
                            phrase,
                            limit
                        ],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?
                    .collect()
            })
        } else if long.is_empty() {
            // Pure short query: both fold flags describe the same term set.
            let folded = i64::from(terms.iter().any(|t| has_ascii_letter(t)));
            let terms = serde_json::to_string(&terms)?;
            self.0.db.call(move |db| {
                db.prepare_cached(SCOPED_SHORT)?
                    .query_map(
                        params![
                            scope,
                            exact,
                            page_any,
                            page_original,
                            page_translation,
                            terms.clone(),
                            terms,
                            folded,
                            folded,
                            limit
                        ],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?
                    .collect()
            })
        } else {
            let short_fold = i64::from(short.iter().any(|t| has_ascii_letter(t)));
            let all_fold = i64::from(terms.iter().any(|t| has_ascii_letter(t)));
            let all = serde_json::to_string(&terms)?;
            let short = serde_json::to_string(&short)?;
            let phrase = quote(&long);
            self.0.db.call(move |db| {
                db.prepare_cached(SCOPED_MIXED)?
                    .query_map(
                        params![
                            scope,
                            exact,
                            page_any,
                            page_original,
                            page_translation,
                            all,
                            short,
                            short_fold,
                            all_fold,
                            phrase,
                            limit
                        ],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )?
                    .collect()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // INDEX_DOCUMENT's `WHERE body <> excluded.body` must keep an unchanged
    // rewrite from firing the FTS update trigger at all. Count UPDATEs at the
    // database level instead of trusting the statement text.
    #[test]
    fn unchanged_body_skips_search_update_trigger() -> Result<()> {
        let temp = tempfile::Builder::new()
            .prefix("rd-scoped-trigger-")
            .tempdir()?;
        let store = Store::open(temp.path())?;
        let key = "note:ffffffff-ffff-ffff-ffff-fffffffffff1";
        store.index("ws", key, "stable body text")?;
        store.0.db.call(|db| {
            db.execute_batch(
                "CREATE TEMP TABLE scoped_update_count (n INTEGER NOT NULL);
                 INSERT INTO scoped_update_count VALUES (0);
                 CREATE TEMP TRIGGER scoped_count_update AFTER UPDATE OF body ON search_document
                 BEGIN UPDATE scoped_update_count SET n = n + 1; END;",
            )
        })?;
        let updates = |store: &Store| {
            store.0.db.call(|db| {
                db.query_row("SELECT n FROM scoped_update_count", [], |row| {
                    row.get::<_, i64>(0)
                })
            })
        };
        store.index("ws", key, "stable body text")?;
        assert_eq!(updates(&store)?, 0);
        let mut batch = crate::Batch::default();
        batch.index("ws", key, "stable body text");
        store.put_batch(batch)?;
        assert_eq!(updates(&store)?, 0);
        store.index("ws", key, "changed body text")?;
        assert_eq!(updates(&store)?, 1);
        assert_eq!(store.search("ws", "changed", 1)?.len(), 1);
        assert!(store.search("ws", "stable", 1)?.is_empty());
        Ok(())
    }
}
