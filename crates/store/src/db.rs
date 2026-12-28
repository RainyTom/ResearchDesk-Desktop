use std::{
    path::Path,
    sync::mpsc::{self, SyncSender},
    thread::{self, JoinHandle},
};

use rd_core::{DeskError, Result};
use rusqlite::{backup::NO_PROGRESS, Connection, OpenFlags, TransactionBehavior, MAIN_DB};

use crate::{history, open_private_file, private_directory};

const MIGRATIONS: &[&str] = &[include_str!("../migrations/001.sql")];

enum Message {
    Execute(Box<dyn FnOnce(&Connection) + Send>),
    Stop,
}

pub(crate) struct Worker {
    queue: SyncSender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(crate) fn start(root: &Path) -> Result<Self> {
        let root = root.to_owned();
        let (queue, requests) = mpsc::sync_channel(64);
        let (ready, startup) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("rd-store".into())
            .spawn(move || {
                let db = match connect(&root) {
                    Ok(db) => db,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                if ready.send(Ok(())).is_err() {
                    return;
                }
                while let Ok(Message::Execute(request)) = requests.recv() {
                    request(&db);
                }
            })?;
        let worker = Self {
            queue,
            thread: Some(thread),
        };
        startup.recv().map_err(|_| disconnected())??;
        Ok(worker)
    }

    // Only crate-owned SQL runs here. Serde and file/network I/O remain on the
    // caller so a large import or custom serializer cannot block the writer.
    pub(crate) fn call<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T> {
        let (reply, result) = mpsc::sync_channel(1);
        let request = Message::Execute(Box::new(move |db| {
            let _ = reply.send(query(db));
        }));
        self.queue.send(request).map_err(|_| disconnected())?;
        result
            .recv()
            .map_err(|_| disconnected())?
            .map_err(sql_error)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.queue.send(Message::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn disconnected() -> DeskError {
    DeskError::Unavailable(
        rd_core::tr!(
            "Local database service stopped. Keep your drafts and reopen the app.",
            "本地数据库服务已停止，请保留草稿并重新打开应用。"
        )
        .into(),
    )
}

fn sql_error(error: rusqlite::Error) -> DeskError {
    DeskError::Unavailable(rd_core::trf!(
        "Database operation failed ({error}). Keep the original database and check disk space, permissions and database version.",
        "应用数据库操作失败（{error}）。请保留原库并检查磁盘空间、权限和数据库版本。"
    ))
}

fn connect(root: &Path) -> Result<Connection> {
    let path = root.join("desk.sqlite3");
    let main = open_private_file(&path)?;
    let existing = main
        .as_ref()
        .is_some_and(|(_, metadata)| metadata.len() != 0);
    for suffix in ["-wal", "-shm", "-journal"] {
        // SQLite may remove sidecars in the course of normal recovery.
        drop(open_private_file(
            &root.join(format!("desk.sqlite3{suffix}")),
        )?);
    }
    let mut db = Connection::open_with_flags(
        &path,
        OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql_error)?;
    drop(main);
    // Do not change journal mode, migrate, or start recovery on a newer schema.
    let version: i64 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sql_error)?;
    if !(0..=MIGRATIONS.len() as i64).contains(&version) {
        // Even a version query can make us the last WAL connection. Leave
        // uncheckpointed pages at their original location on refusal.
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )
        .map_err(sql_error)?;
        return Err(DeskError::Unavailable(rd_core::trf!(
            "Unsupported database version ({version}). Open the original database with a matching version of ResearchDesk.",
            "不支持此数据库版本（{version}），请使用匹配版本的研舟打开原库。"
        )));
    }
    for dir in ["objects", "runs", "models", "drafts", "exports"] {
        private_directory(&root.join(dir))?;
    }
    db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")
        .map_err(sql_error)?;
    let pending = &MIGRATIONS[version as usize..];
    if !pending.is_empty() {
        if existing {
            backup(&db, root, version)?;
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        for migration in pending {
            tx.execute_batch(migration).map_err(sql_error)?;
        }
        tx.pragma_update(None, "user_version", MIGRATIONS.len() as i64)
            .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
    }
    let mode: String = db
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(sql_error)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(DeskError::Unavailable(
            rd_core::tr!("Cannot enable write-ahead logging. Check write permissions for the local data folder.", "无法启用数据库预写日志，请检查本机数据目录的写入权限。").into(),
        ));
    }
    history::interrupt_unfinished(&mut db).map_err(sql_error)?;
    Ok(db)
}

fn backup(db: &Connection, root: &Path, version: i64) -> Result<()> {
    let dir = root.join("backups");
    private_directory(&dir)?;
    // SQLite's online backup includes committed pages still in the WAL.
    let path = tempfile::Builder::new()
        .prefix(&format!("desk-v{version}-"))
        .suffix(".sqlite3")
        .tempfile_in(dir)?
        .into_temp_path();
    db.backup(MAIN_DB, &path, NO_PROGRESS).map_err(sql_error)?;
    path.keep().map_err(|error| error.error)?;
    Ok(())
}
