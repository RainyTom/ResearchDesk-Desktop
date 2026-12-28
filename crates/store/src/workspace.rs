use rd_core::{DeskError, Result};
use rusqlite::{params, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};

use crate::Store;

mod notes;
mod scoped;

struct Statements {
    put: &'static str,
    get: &'static str,
    list: &'static str,
    descendants: &'static str,
    exists: &'static str,
    remove: &'static str,
}

// Identifiers are compile-time literals. Neither callers nor stored values can
// supply SQL, and each statement has a stable key in the connection's cache.
macro_rules! record_tables {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        /// Persistent record families. The same scope/key may occur in different families.
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Table {
            $($variant),+
        }

        impl Table {
            fn statements(self) -> Statements {
                match self {
                    $(Self::$variant => Statements {
                        put: concat!("INSERT INTO ", $name, " (scope, key, json) VALUES (?1, ?2, ?3) ",
                            "ON CONFLICT(scope, key) DO UPDATE SET json=excluded.json WHERE json <> excluded.json"),
                        get: concat!("SELECT json FROM ", $name, " WHERE scope=?1 AND key=?2"),
                        list: concat!("SELECT json FROM ", $name, " WHERE scope=?1 ORDER BY key"),
                        // '/' and its immediate binary successor '0' bound this subtree.
                        descendants: concat!("SELECT scope, json FROM ", $name,
                            " WHERE scope >= ?1 || '/' AND scope < ?1 || '0' ORDER BY scope, key"),
                        exists: concat!("SELECT EXISTS(SELECT 1 FROM ", $name, " WHERE scope=?1)"),
                        remove: concat!("DELETE FROM ", $name, " WHERE scope=?1 AND key=?2"),
                    }),+
                }
            }
        }
    };
}

record_tables! {
    Workspace => "workspace",
    Project => "project",
    Root => "root",
    Document => "document",
    Paper => "paper",
    PaperVersion => "paper_version",
    ProjectPaper => "project_paper",
    Evidence => "evidence",
    Annotation => "annotation",
    Translation => "translation",
    Provider => "provider",
    ModelRoute => "model_route",
    Task => "task",
    Experiment => "experiment",
    Run => "run",
    Metric => "metric",
    Manuscript => "manuscript",
    Session => "session",
    Draft => "draft",
    Journal => "journal",
}

const INDEX_DOCUMENT: &str = "INSERT INTO search_document(scope, key, body) VALUES (?1, ?2, ?3)
     ON CONFLICT(scope, key) DO UPDATE SET body=excluded.body
     WHERE body <> excluded.body";

/// Ordered record and search writes for one atomic update across scopes and tables.
#[derive(Default)]
pub struct Batch(Vec<(&'static str, [String; 3])>);

impl Batch {
    /// Stage one record, returning serialization errors before involving the database worker.
    pub fn put<T: Serialize + ?Sized>(
        &mut self,
        table: Table,
        scope: &str,
        key: &str,
        value: &T,
    ) -> Result<()> {
        let json = serde_json::to_string(value)?;
        self.0.push((
            table.statements().put,
            [scope.to_owned(), key.to_owned(), json],
        ));
        Ok(())
    }

    /// Stage a searchable document replacement. Index errors roll back the entire batch.
    pub fn index(&mut self, scope: &str, key: impl Into<String>, content: impl Into<String>) {
        self.0.push((
            INDEX_DOCUMENT,
            [scope.to_owned(), key.into(), content.into()],
        ));
    }
}

impl Store {
    /// Apply all staged records in order. Any database error rolls back the whole batch.
    pub fn put_batch(&self, batch: Batch) -> Result<()> {
        self.0.db.call(move |db| {
            // The worker owns the connection and never nests requests.
            let tx = db.unchecked_transaction()?;
            for (statement, row) in batch.0 {
                tx.prepare_cached(statement)?.execute(row)?;
            }
            tx.commit()
        })
    }

    /// Commits one JSON record, replacing only the same table/scope/key.
    /// Serialization and database errors leave the previous record untouched.
    pub fn put<T: Serialize + ?Sized>(
        &self,
        table: Table,
        scope: &str,
        key: &str,
        value: &T,
    ) -> Result<()> {
        let json = serde_json::to_string(value)?;
        let (scope, key) = (scope.to_owned(), key.to_owned());
        self.0.db.call(move |db| {
            db.prepare_cached(table.statements().put)?
                .execute([scope, key, json])?;
            Ok(())
        })
    }

    /// Reads an owned record. Missing keys return `None`; invalid records are errors.
    pub fn get<T: DeserializeOwned>(
        &self,
        table: Table,
        scope: &str,
        key: &str,
    ) -> Result<Option<T>> {
        let (scope, key) = (scope.to_owned(), key.to_owned());
        let json = self.0.db.call(move |db| {
            db.prepare_cached(table.statements().get)?
                .query_row([scope, key], |row| row.get::<_, String>(0))
                .optional()
        })?;
        Ok(json.as_deref().map(serde_json::from_str).transpose()?)
    }

    /// Returns owned records in binary key order, failing on any unreadable row.
    pub fn list<T: DeserializeOwned>(&self, table: Table, scope: &str) -> Result<Vec<T>> {
        let scope = scope.to_owned();
        let rows = self.0.db.call(move |db| {
            db.prepare_cached(table.statements().list)?
                .query_map([scope], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.into_iter()
            .map(|json| Ok(serde_json::from_str(&json)?))
            .collect()
    }

    /// Checks for a record in any listed table at the exact scope without reading payloads.
    pub fn has_records(&self, tables: &'static [Table], scope: &str) -> Result<bool> {
        let scope = scope.to_owned();
        self.0.db.call(move |db| {
            for table in tables {
                if db
                    .prepare_cached(table.statements().exists)?
                    .query_row([&scope], |row| row.get::<_, bool>(0))?
                {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    }

    /// Lists records strictly below a slash-delimited scope in binary scope/key order.
    pub fn list_descendants<T: DeserializeOwned>(
        &self,
        table: Table,
        scope: &str,
    ) -> Result<Vec<(String, T)>> {
        let scope = scope.to_owned();
        let rows = self.0.db.call(move |db| {
            db.prepare_cached(table.statements().descendants)?
                .query_map([scope], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.into_iter()
            .map(|(scope, json)| Ok((scope, serde_json::from_str(&json)?)))
            .collect()
    }

    /// Deletes only the addressed record; a missing key succeeds, SQL errors do not.
    pub fn remove(&self, table: Table, scope: &str, key: &str) -> Result<()> {
        let (scope, key) = (scope.to_owned(), key.to_owned());
        self.0.db.call(move |db| {
            db.prepare_cached(table.statements().remove)?
                .execute([scope, key])?;
            Ok(())
        })
    }

    /// Replaces a searchable document and its trigram postings in one statement.
    /// A failed write preserves the previous projection.
    pub fn index(&self, scope: &str, key: &str, content: &str) -> Result<()> {
        let row = [scope.to_owned(), key.to_owned(), content.to_owned()];
        self.0.db.call(move |db| {
            db.prepare_cached(INDEX_DOCUMENT)?.execute(row)?;
            Ok(())
        })
    }

    /// Returns up to `limit` owned (key, snippet) pairs for a literal substring.
    /// Empty queries return no hits; embedded NUL and SQL failures are errors.
    pub fn search(&self, scope: &str, query: &str, limit: usize) -> Result<Vec<(String, String)>> {
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        if query.contains('\0') {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Remove null characters from the search term and try again.",
                    "检索词含空字符，请移除后重试。"
                )
                .into(),
            ));
        }
        let sql = if query.chars().nth(2).is_some() {
            TRIGRAM_SEARCH
        } else {
            SHORT_SEARCH
        };
        let (scope, query) = (scope.to_owned(), query.to_owned());
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.0.db.call(move |db| {
            db.prepare_cached(sql)?
                .query_map(params![scope, query, limit], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?
                .collect()
        })
    }

    /// Removes one scope's search projection, never its durable records.
    /// The delete and posting updates roll back together on error.
    pub fn clear_index(&self, scope: &str) -> Result<()> {
        let scope = scope.to_owned();
        self.0.db.call(move |db| {
            db.prepare_cached("DELETE FROM search_document WHERE scope=?1")?
                .execute([scope])?;
            Ok(())
        })
    }
}

// A quoted FTS5 phrase makes operators literal. Double every embedded quote,
// including adjacent ones, before letting the FTS parser see the bound value.
const TRIGRAM_SEARCH: &str = r#"
    SELECT d.key, snippet(search_fts, 0, '', '', '…', 48)
    FROM search_fts JOIN search_document AS d ON d.id = search_fts.rowid
    WHERE d.scope = ?1 AND search_fts MATCH ('"' || replace(?2, '"', '""') || '"')
    ORDER BY search_fts.rank, d.key LIMIT ?3"#;

// instr and substr count Unicode characters, not UTF-8 bytes. Keep the match
// in view even when it occurs near the end of a long Chinese document.
const SHORT_SEARCH: &str = "
    SELECT key, substr(body, max(1, instr(lower(body), lower(?2)) - 24), 50)
    FROM search_document
    WHERE scope = ?1 AND instr(lower(body), lower(?2)) > 0
    ORDER BY key LIMIT ?3";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_candidates_filter_keys_and_scope_before_each_literal_limit() -> Result<()> {
        use rd_core::DocumentId;
        use std::collections::HashSet;

        let temp = tempfile::Builder::new().prefix("rd-note-keys-").tempdir()?;
        let store = Store::open(temp.path())?;
        let first: DocumentId = "ffffffff-ffff-ffff-ffff-fffffffffff1".parse()?;
        let second: DocumentId = "ffffffff-ffff-ffff-ffff-fffffffffff2".parse()?;
        let absent = DocumentId::new();
        let mut batch = Batch::default();
        for i in 0..513 {
            batch.index("global", format!("page:{i}:original"), "HNSW");
            batch.index(
                "global",
                format!("note:00000000-0000-0000-0000-{i:012}"),
                "HNSW 图索",
            );
        }
        batch.index("global", format!("note:{first}"), "HNSW 图索 100%_ \"a*b\"");
        batch.index(
            "global",
            format!("note:{second}"),
            "HNSW 图索 100xx \"axb\"",
        );
        batch.index("global", format!("note:{absent}:other"), "HNSW");
        batch.index("global", format!("paper:{absent}"), "HNSW");
        batch.index("private", format!("note:{absent}"), "HNSW");
        store.put_batch(batch)?;

        let allowed = [second, absent, first];
        let find = |scope: &str, term: &str, limit| {
            store.note_candidates(scope, &allowed, &[term.to_owned()], limit, || false)
        };
        assert_eq!(find("global", "hnsw", 512)?, HashSet::from([first, second]));
        assert_eq!(find("global", "HNSW", 1)?, HashSet::from([first]));
        assert_eq!(find("private", "HNSW", 1)?, HashSet::from([absent]));
        assert_eq!(find("global", "图索", 1)?, HashSet::from([first]));
        for literal in ["%_", "100%_", "\"a*b\""] {
            assert_eq!(find("global", literal, 512)?, HashSet::from([first]));
        }
        assert!(find("missing", "HNSW", 1)?.is_empty());
        assert!(find("global", "HNSW", 0)?.is_empty());
        assert!(store
            .note_candidates("global", &[], &["HNSW".into()], 1, || false)?
            .is_empty());
        assert_eq!(
            store.note_candidates(
                "global",
                &allowed,
                &["图索".into(), "axb".into()],
                1,
                || false
            )?,
            HashSet::from([first, second])
        );
        assert!(matches!(
            store.note_candidates("global", &allowed, &["HNSW".into()], 1, || true),
            Err(DeskError::Cancelled)
        ));
        Ok(())
    }

    #[test]
    fn indexed_batch_rolls_back_records_and_search_on_late_index_failure() -> Result<()> {
        let temp = tempfile::Builder::new()
            .prefix("rd-index-batch-")
            .tempdir()?;
        let store = Store::open(temp.path())?;
        store.index("search", "first", "original")?;
        store.0.db.call(|db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER reject_index BEFORE INSERT ON search_document
                 WHEN NEW.key = 'second' BEGIN SELECT RAISE(ABORT, 'index unavailable'); END;",
            )
        })?;
        let mut batch = Batch::default();
        batch.put(Table::Paper, "library", "first", "changed")?;
        batch.index("search", "first", "changed");
        batch.put(Table::Session, "library", "paper-groups", "new group")?;
        batch.index("search", "second", "changed");
        assert!(store.put_batch(batch).is_err());
        assert!(!store.has_records(&[Table::Paper, Table::Session], "library")?);
        assert!(store.search("search", "changed", 1)?.is_empty());
        assert_eq!(store.search("search", "original", 1)?.len(), 1);
        Ok(())
    }

    #[test]
    fn project_batch_rolls_back_earlier_rows_on_a_late_write_error() -> Result<()> {
        let temp = tempfile::Builder::new().prefix("rd-qa-batch-").tempdir()?;
        let store = Store::open(temp.path())?;
        store.0.db.call(|db| {
            db.execute_batch(
                "CREATE TEMP TRIGGER reject_binding BEFORE INSERT ON root
                 BEGIN SELECT RAISE(ABORT, 'binding unavailable'); END;",
            )
        })?;
        let mut batch = Batch::default();
        batch.put(Table::Project, "workspace", "project", "sample")?;
        batch.put(Table::Session, "workspace/project", "research", "settings")?;
        batch.put(Table::Root, "workspace/project", "code", "folder")?;
        assert!(store.put_batch(batch).is_err());
        assert!(!store.has_records(&[Table::Project], "workspace")?);
        assert!(!store.has_records(&[Table::Session], "workspace/project")?);
        Ok(())
    }
}
