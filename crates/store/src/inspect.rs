//! Read a standalone SQLite image from an already authorized file handle. SQLite never sees a
//! project pathname, so it cannot create sidecars, follow a replacement or recover a journal.

use rd_core::{tr, DeskError, Result, Revision};
use rusqlite::{config::DbConfig, limits::Limit, types::ValueRef, Connection, PrepFlags, MAIN_DB};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek},
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_TABLES: usize = 256;
const MAX_COLUMNS: usize = 32;
/// Maximum number of rows in one preview page.
pub const PAGE_ROWS: usize = 24;
const NO_VTAB: PrepFlags = PrepFlags::SQLITE_PREPARE_NO_VTAB;

struct PreviewReader {
    file: File,
    digest: Sha256,
}

impl Read for PreviewReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(buf)?;
        self.digest.update(&buf[..n]);
        Ok(n)
    }
}

/// Decode a pinned project file and hash the very bytes consumed, without a second image.
/// Returns an error if the decoder stops before EOF. The caller enforces the format's size cap.
pub fn read_versioned<T>(
    mut file: File,
    decode: impl FnOnce(&mut dyn Read) -> Result<T>,
) -> Result<(T, Revision)> {
    file.rewind()?;
    let mut reader = PreviewReader {
        file,
        digest: Sha256::new(),
    };
    let value = decode(&mut reader)?;
    if reader.file.read(&mut [0])? != 0 {
        return Err(DeskError::Conflict(
            tr!(
                "The preview did not cover the entire file. Select it again.",
                "预览未完整读取文件，请重新选择。"
            )
            .into(),
        ));
    }
    Ok((value, Revision(reader.digest.finalize().into())))
}

/// A read-only in-memory image, owned by a single inspector. Drop to release the image.
pub struct Snapshot {
    db: Connection,
    tables: Vec<String>,
    revision: Revision,
}

/// One stored column, excluding computed and sensitive fields.
pub struct Column {
    pub name: String,
    pub declared_type: String,
    pub primary_key: bool,
}

/// A bounded window in a fixed snapshot. `offset` counts rows from zero.
pub struct Page {
    pub table: String,
    pub columns: Vec<Column>,
    pub omitted_columns: bool,
    pub offset: usize,
    pub rows: Vec<Vec<String>>,
    pub more: bool,
}

fn invalid() -> DeskError {
    DeskError::Invalid(tr!(
        "Cannot preview this SQLite image. Choose a standalone, unencrypted database with a smaller schema or rows.",
        "无法预览此 SQLite 文件。请选择未加密的独立数据库，或缩小表结构与单行大小。"
    ).into())
}

fn sql_error(error: rusqlite::Error) -> DeskError {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) {
        DeskError::Unavailable(
            tr!(
                "Preview work limit reached. Choose a smaller table.",
                "预览超出工作量限制，请选择较小的表。"
            )
            .into(),
        )
    } else {
        // SQLite diagnostics can contain arbitrary schema text or data values.
        invalid()
    }
}

fn budget(db: &mut Connection) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(750);
    let mut ticks = 0;
    db.progress_handler(
        1000,
        Some(move || {
            ticks += 1;
            ticks > 2000 || Instant::now() >= deadline
        }),
    )
    .map_err(sql_error)
}

fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

/// Common private database, table and column names, including browser and app stores.
pub fn private_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase().replace(['_', '-', ' '], "");
    [
        "credentials",
        "password",
        "passwd",
        "secret",
        "privatekey",
        "apikey",
        "accesstoken",
        "refreshtoken",
        "authtoken",
        "logindata",
        "keychain",
        "cookies",
        "webdata",
        "ided25519",
    ]
    .iter()
    .any(|word| name.contains(word))
        || matches!(
            name.split('.').next(),
            Some("credential" | "token" | "tokens" | "auth" | "key4" | "cert9" | "idrsa" | "desk")
        )
}

fn visible(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 256
        && !name.contains(unsafe_char)
        && !private_name(name)
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn catalog(db: &Connection) -> Result<Vec<String>> {
    // Do not ask SQLite to introspect virtual tables: even discovering their column count can
    // instantiate a module. Their backing tables are named with the virtual table's prefix.
    let mut stmt = db.prepare_with_flags(
        "SELECT name, rootpage FROM main.sqlite_schema WHERE type='table' AND name NOT GLOB 'sqlite_*' LIMIT ?1",
        NO_VTAB,
    ).map_err(sql_error)?;
    let mut rows = stmt.query([(MAX_TABLES + 1) as i64]).map_err(sql_error)?;
    let mut names = Vec::new();
    let mut virtual_prefixes = Vec::new();
    let mut count = 0;
    while let Some(row) = rows.next().map_err(sql_error)? {
        count += 1;
        if count > MAX_TABLES {
            return Err(DeskError::Invalid(
                tr!(
                    "Preview supports up to 256 table entries.",
                    "预览最多支持 256 个表条目。"
                )
                .into(),
            ));
        }
        let name: String = row.get(0).map_err(sql_error)?;
        if row.get::<_, i64>(1).map_err(sql_error)? == 0 {
            virtual_prefixes.push(format!("{}_", name.to_ascii_lowercase()));
        } else if visible(&name) {
            names.push(name);
        }
    }
    if !virtual_prefixes.is_empty() {
        names.retain(|name| {
            let lower = name.to_ascii_lowercase();
            !virtual_prefixes
                .iter()
                .any(|prefix| lower.starts_with(prefix))
        });
    }
    names.sort_unstable();
    Ok(names)
}

impl Snapshot {
    /// Read an independently pinned file of at most 64 MiB. The caller must deny pending
    /// journal sidecars. WAL-format images are rejected even if no companion file is present.
    pub fn open(mut file: File) -> Result<Self> {
        let len = file.metadata()?.len();
        if len > MAX_BYTES {
            return Err(DeskError::Invalid(
                tr!(
                    "SQLite preview is limited to 64 MiB. Choose a smaller snapshot.",
                    "SQLite 预览上限为 64 MiB，请选择更小的快照。"
                )
                .into(),
            ));
        }
        let mut header = [0u8; 20];
        file.rewind()?;
        if len < 100
            || file.read_exact(&mut header).is_err()
            || &header[..16] != b"SQLite format 3\0"
        {
            return Err(invalid());
        }
        if header[18..20] != [1, 1] {
            return Err(DeskError::Invalid(tr!("WAL images cannot be previewed in isolation. Choose a standalone SQLite export.", "不能单独预览 WAL 格式文件，请选择独立导出的 SQLite 数据库。").into()));
        }
        let mut db = Connection::open_in_memory().map_err(sql_error)?;
        let ((), revision) = read_versioned(file, |reader| {
            db.deserialize_read_exact(MAIN_DB, reader, len as usize, true)
                .map_err(sql_error)
        })?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
            .map_err(sql_error)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)
            .map_err(sql_error)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
            .map_err(sql_error)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA temp_store=MEMORY;",
        )
        .map_err(sql_error)?;
        for (limit, value) in [
            (Limit::SQLITE_LIMIT_LENGTH, 1024 * 1024),
            (Limit::SQLITE_LIMIT_SQL_LENGTH, 64 * 1024),
            (Limit::SQLITE_LIMIT_COLUMN, 512),
            (Limit::SQLITE_LIMIT_EXPR_DEPTH, 64),
            (Limit::SQLITE_LIMIT_ATTACHED, 0),
            (Limit::SQLITE_LIMIT_VDBE_OP, 50_000),
        ] {
            db.set_limit(limit, value).map_err(sql_error)?;
        }
        budget(&mut db)?;
        let tables = catalog(&db)?;
        Ok(Self {
            db,
            tables,
            revision,
        })
    }

    /// The digest of the original file backing every page in this snapshot.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Ordinary, non-private tables in this snapshot, sorted by exact name.
    pub fn tables(&self) -> &[String] {
        &self.tables
    }

    /// Read up to 24 rows starting at a zero-based offset, restricted to the snapshot catalog.
    /// Text is clipped and controls replaced; binary cells expose their byte count only.
    pub fn page(&mut self, table: &str, offset: usize) -> Result<Page> {
        if !self.tables.iter().any(|name| name == table) || offset > i64::MAX as usize {
            return Err(invalid());
        }
        budget(&mut self.db)?;
        let quoted = quote(table);
        let mut info = self
            .db
            .prepare_with_flags(&format!("PRAGMA main.table_xinfo({quoted})"), NO_VTAB)
            .map_err(sql_error)?;
        let mut fields = info.query([]).map_err(sql_error)?;
        let mut columns = Vec::new();
        let mut omitted_columns = false;
        while let Some(field) = fields.next().map_err(sql_error)? {
            let name: String = field.get(1).map_err(sql_error)?;
            if columns.len() >= MAX_COLUMNS
                || field.get::<_, i64>(6).map_err(sql_error)? != 0
                || !visible(&name)
            {
                omitted_columns = true;
                continue;
            }
            let declared_type: String = field.get(2).map_err(sql_error)?;
            columns.push(Column {
                name,
                declared_type: preview_text(declared_type.as_bytes()),
                primary_key: field.get::<_, i64>(5).map_err(sql_error)? > 0,
            });
        }
        if columns.is_empty() {
            return Err(DeskError::Denied(
                tr!(
                    "This table has no visible stored columns.",
                    "此表没有可预览的普通列。"
                )
                .into(),
            ));
        }
        let projection = columns
            .iter()
            .map(|col| quote(&col.name))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!("SELECT {projection} FROM main.{quoted} NOT INDEXED LIMIT ?1 OFFSET ?2");
        let mut stmt = self
            .db
            .prepare_with_flags(&sql, NO_VTAB)
            .map_err(sql_error)?;
        let mut records = stmt
            .query([(PAGE_ROWS + 1) as i64, offset as i64])
            .map_err(sql_error)?;
        let mut rows = Vec::new();
        let mut more = false;
        while let Some(record) = records.next().map_err(sql_error)? {
            if rows.len() == PAGE_ROWS {
                more = true;
                break;
            }
            let mut row = Vec::with_capacity(columns.len());
            for i in 0..columns.len() {
                row.push(match record.get_ref(i).map_err(sql_error)? {
                    ValueRef::Null => "NULL".into(),
                    ValueRef::Integer(n) => n.to_string(),
                    ValueRef::Real(n) => n.to_string(),
                    ValueRef::Blob(bytes) => format!("BLOB · {} B", bytes.len()),
                    ValueRef::Text(bytes) => preview_text(bytes),
                });
            }
            rows.push(row);
        }
        Ok(Page {
            table: table.to_owned(),
            columns,
            omitted_columns,
            offset,
            rows,
            more,
        })
    }
}

fn preview_text(bytes: &[u8]) -> String {
    let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    let mut chars = prefix.chars();
    let mut text: String = chars
        .by_ref()
        .take(256)
        .map(|c| if unsafe_char(c) { '�' } else { c })
        .collect();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}
