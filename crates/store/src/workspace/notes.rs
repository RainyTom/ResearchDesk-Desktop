//! Search the authorized Markdown projection without returning indexed text.
use crate::{open_private_file, Store};
use rd_core::{tr, DeskError, DocumentId, Result};
use rusqlite::{params, Connection, OpenFlags};
use std::collections::HashSet;

// Resolve canonical note keys once per snapshot via UNIQUE(scope, key). `pos` is the
// array offset in the caller's typed slice, not a value supplied by the index.
const SELECT_NOTES: &str = "
    INSERT OR IGNORE INTO temp.allowed_notes (id, pos, doc)
    SELECT d.id, a.key, a.value FROM json_each(?2) a CROSS JOIN search_document d
    WHERE d.scope = ?1 AND d.key = 'note:' || a.value";

const TRIGRAM: &str = r#"
    SELECT n.pos FROM search_fts CROSS JOIN temp.allowed_notes n ON n.id = search_fts.rowid
    WHERE search_fts MATCH ('"' || replace(?1, '"', '""') || '"')
    ORDER BY search_fts.rank, n.doc LIMIT ?2"#;

const SHORT: &str = "
    SELECT n.pos FROM temp.allowed_notes n CROSS JOIN search_document d ON d.id = n.id
    WHERE instr(lower(d.body), lower(?1)) > 0
    ORDER BY n.doc LIMIT ?2";

fn search_error(error: rusqlite::Error) -> DeskError {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        DeskError::Cancelled
    } else {
        DeskError::Unavailable(
            tr!(
                "Cannot read the local note index. Check the data folder and refresh the library.",
                "无法读取本地笔记索引，请检查应用数据目录并刷新文献库。"
            )
            .into(),
        )
    }
}

impl Store {
    /// Union of up to `per_term` authorized note IDs per nonempty literal in one scope.
    /// Empty selections yield no candidates. NULs, unsafe files, SQL errors and cancellation fail.
    pub fn note_candidates(
        &self,
        scope: &str,
        allowed: &[DocumentId],
        terms: &[String],
        per_term: usize,
        cancelled: impl Fn() -> bool + Clone + Send + 'static,
    ) -> Result<HashSet<DocumentId>> {
        let mut hits = HashSet::new();
        if cancelled() {
            return Err(DeskError::Cancelled);
        }
        if allowed.is_empty() || per_term == 0 || terms.iter().all(String::is_empty) {
            return Ok(hits);
        }
        if terms.iter().any(|term| term.contains('\0')) {
            return Err(DeskError::Invalid(
                tr!(
                    "Remove null characters from the search term and try again.",
                    "检索词含空字符，请移除后重试。"
                )
                .into(),
            ));
        }

        // The cancellable reader owns its progress hook and in-memory authorization table.
        // Never install a task's interrupt handler on the shared writer connection.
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
        db.progress_handler(2000, Some(cancelled.clone()))
            .map_err(search_error)?;
        db.execute_batch(
            "PRAGMA temp_store = MEMORY;
             CREATE TEMP TABLE allowed_notes (id INTEGER PRIMARY KEY, pos INTEGER, doc TEXT);",
        )
        .map_err(search_error)?;
        let tx = db.transaction().map_err(search_error)?;
        let count = tx
            .execute(
                SELECT_NOTES,
                params![scope, serde_json::to_string(allowed)?],
            )
            .map_err(search_error)?;
        let limit = i64::try_from(per_term).unwrap_or(i64::MAX);
        for term in terms.iter().filter(|term| !term.is_empty()) {
            if hits.len() == count || cancelled() {
                break;
            }
            let sql = if term.chars().nth(2).is_some() {
                TRIGRAM
            } else {
                SHORT
            };
            let mut statement = tx.prepare_cached(sql).map_err(search_error)?;
            let positions = statement
                .query_map(params![term, limit], |row| row.get::<_, u32>(0))
                .map_err(search_error)?;
            for pos in positions {
                hits.insert(allowed[pos.map_err(search_error)? as usize]);
            }
        }
        if cancelled() {
            return Err(DeskError::Cancelled);
        }
        Ok(hits)
    }
}
