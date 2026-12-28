//! Read-only queries against the existing native PDF page projection.
use crate::{open_private_file, Store};
use rd_core::{tr, DeskError, Result, Revision};
use rusqlite::{params, Connection, OpenFlags};

#[cfg(test)]
mod tests;

/// Counts refer to distinct authorized revisions, not catalog aliases or page rows.
pub struct NativePages {
    /// At least one indexed native page in the selected scope, possibly incomplete.
    pub indexed: usize,
    /// At least one lexical hit, counted before either shortlist limit.
    pub candidates: usize,
    /// One-based page hints grouped by revision in best-hit order. No indexed text is evidence.
    pub pages: Vec<(Revision, u32)>,
}

// Canonical rd_library::page_key: page:<64 hex chars>:<positive u32>:original.
// Compare the full key: neither translations nor malformed keys count as coverage.
const NATIVE: &str = "CAST(substr(d.key,71) AS INTEGER) BETWEEN 1 AND 4294967295
    AND d.key = printf('page:%s:%d:original',substr(d.key,6,64),CAST(substr(d.key,71) AS INTEGER))";

fn search_error(error: rusqlite::Error) -> DeskError {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        DeskError::Cancelled
    } else {
        index_unavailable()
    }
}

fn index_unavailable() -> DeskError {
    DeskError::Unavailable(
        tr!(
            "Cannot read the local PDF index. Check the data folder and refresh the library.",
            "无法读取本地 PDF 索引，请检查应用数据目录并刷新文献库。"
        )
        .into(),
    )
}

impl Store {
    /// Search only canonical originals in `scope` and `allowed`, using literal OR terms.
    /// Use a separate WAL read snapshot so cancellation cannot interrupt another operation
    /// and a large result set never holds the writer. Fails on unsafe files or SQL errors.
    pub fn native_pages(
        &self,
        scope: &str,
        allowed: &[Revision],
        terms: &[String],
        documents: usize,
        per_document: usize,
        cancelled: impl Fn() -> bool + Send + 'static,
    ) -> Result<NativePages> {
        if cancelled() {
            return Err(DeskError::Cancelled);
        }
        if terms.is_empty()
            || terms
                .iter()
                .any(|s| s.trim().is_empty() || s.contains('\0'))
            || documents == 0
            || per_document == 0
        {
            return Err(DeskError::Invalid(
                tr!(
                    "Specify PDF search terms and limits.",
                    "请指定 PDF 检索词与返回范围。"
                )
                .into(),
            ));
        }
        let mut db = self.native_reader(cancelled)?;
        let tx = db.transaction().map_err(search_error)?;
        // One bound array avoids the SQLite parameter limit and one query per paper.
        // Coverage uses prefix seeks in UNIQUE(scope,key), not scans of every page body.
        let allowed = serde_json::to_string(allowed)?;
        let coverage = format!(
            "SELECT count(DISTINCT a.value) FROM json_each(?2) a WHERE EXISTS (
                SELECT 1 FROM search_document d WHERE d.scope=?1
                AND d.key >= 'page:' || a.value || ':' AND d.key < 'page:' || a.value || ';'
                AND {NATIVE})"
        );
        let indexed = tx
            .query_row(&coverage, params![scope, allowed], |row| {
                row.get::<_, u32>(0)
            })
            .map_err(search_error)? as usize;
        let mut result = NativePages {
            indexed,
            candidates: 0,
            pages: Vec::new(),
        };
        if indexed == 0 {
            return Ok(result);
        }

        // FTS5's trigram tokenizer cannot match fewer than three characters. Only
        // short literal queries need the slower scan of the authorized key ranges.
        let (source, score, predicate, needle) = if terms.iter().all(|s| s.chars().nth(2).is_some())
        {
            let phrases = terms
                .iter()
                .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" OR ");
            (
                "search_fts CROSS JOIN search_document d ON d.id=search_fts.rowid",
                "search_fts.rank",
                "search_fts MATCH ?3 AND substr(d.key,6,64) IN (SELECT value FROM json_each(?2))",
                phrases,
            )
        } else {
            (
                "(SELECT DISTINCT value FROM json_each(?2)) a CROSS JOIN search_document d",
                "0.0",
                "d.key >= 'page:' || a.value || ':' AND d.key < 'page:' || a.value || ';'
                 AND EXISTS (SELECT 1 FROM json_each(?3) t WHERE instr(lower(d.body), lower(t.value)))",
                serde_json::to_string(terms)?,
            )
        };
        // Materialize only identifiers and scores. A prolific paper cannot fill
        // the shortlist, and no global top-k is taken before the authorization join.
        let sql = format!(
            "WITH hits AS MATERIALIZED (
                SELECT substr(d.key,6,64) AS sha, CAST(substr(d.key,71) AS INTEGER) AS page,
                       {score} AS score
                FROM {source} WHERE d.scope=?1 AND {NATIVE} AND {predicate}
            ), ranked AS MATERIALIZED (
                SELECT sha,page,score,row_number() OVER (PARTITION BY sha ORDER BY score,page) AS pos
                FROM hits
            ), shortlist AS (
                SELECT sha,score,count(*) OVER () AS candidates FROM ranked
                WHERE pos=1 ORDER BY score,sha LIMIT ?4
            )
            SELECT s.sha,r.page,s.candidates FROM shortlist s JOIN ranked r ON r.sha=s.sha
            WHERE r.pos<=?5 ORDER BY s.score,s.sha,r.pos"
        );
        let mut statement = tx.prepare(&sql).map_err(search_error)?;
        let documents = i64::try_from(documents).unwrap_or(i64::MAX);
        let per_document = i64::try_from(per_document).unwrap_or(i64::MAX);
        let mut rows = statement
            .query(params![scope, allowed, needle, documents, per_document])
            .map_err(search_error)?;
        while let Some(row) = rows.next().map_err(search_error)? {
            let sha: String = row.get(0).map_err(search_error)?;
            result
                .pages
                .push((sha.parse()?, row.get(1).map_err(search_error)?));
            result.candidates = row.get::<_, u32>(2).map_err(search_error)? as usize;
        }
        Ok(result)
    }

    /// Visit each canonical original once in a separate read snapshot, in unspecified order.
    /// Text is borrowed only for the callback; page numbers are one-based. Unsafe files,
    /// SQL errors, cancellation and visitor errors stop the scan without touching the writer.
    pub fn visit_native_pages(
        &self,
        scope: &str,
        allowed: &[Revision],
        cancelled: impl Fn() -> bool + Clone + Send + 'static,
        mut visit: impl FnMut(Revision, u32, &str) -> Result<()>,
    ) -> Result<()> {
        if cancelled() {
            return Err(DeskError::Cancelled);
        }
        if allowed.is_empty() {
            return Ok(());
        }
        let db = self.native_reader(cancelled.clone())?;
        // Only group the revision list. Prefix seeks stream page bodies directly
        // from the index projection without sorting or buffering the entire corpus.
        let sql = format!(
            "SELECT a.pos, CAST(substr(d.key,71) AS INTEGER), d.body
             FROM (SELECT min(key) AS pos, value FROM json_each(?2) GROUP BY value) a
             CROSS JOIN search_document d
             WHERE d.scope=?1 AND d.key >= 'page:' || a.value || ':'
             AND d.key < 'page:' || a.value || ';' AND {NATIVE}"
        );
        let mut statement = db.prepare(&sql).map_err(search_error)?;
        let revisions = serde_json::to_string(allowed)?;
        let mut rows = statement
            .query(params![scope, revisions])
            .map_err(search_error)?;
        while let Some(row) = rows.next().map_err(search_error)? {
            if cancelled() {
                return Err(DeskError::Cancelled);
            }
            let pos = row.get::<_, u32>(0).map_err(search_error)? as usize;
            let page = row.get(1).map_err(search_error)?;
            let text = row
                .get_ref(2)
                .map_err(search_error)?
                .as_str()
                .map_err(|_| index_unavailable())?;
            visit(allowed[pos], page, text)?;
        }
        if cancelled() {
            return Err(DeskError::Cancelled);
        }
        Ok(())
    }

    fn native_reader(&self, cancelled: impl Fn() -> bool + Send + 'static) -> Result<Connection> {
        let path = self.root().join("desk.sqlite3");
        let main = open_private_file(&path)?;
        for suffix in ["-wal", "-shm", "-journal"] {
            drop(open_private_file(
                &self.root().join(format!("desk.sqlite3{suffix}")),
            )?);
        }
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(search_error)?;
        drop(main);
        db.progress_handler(2000, Some(cancelled))
            .map_err(search_error)?;
        Ok(db)
    }
}
