use std::{
    fs::{File, Metadata},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::MutexGuard,
};

use rd_core::{DeskError, Result, Revision};
use rusqlite::Connection;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::{
    checked_metadata, file_options, open_private_file, private_directory, private_metadata,
    regular_metadata, Store,
};

// A lost process cannot own a live job or a valid pending approval. Only touch
// the top-level lifecycle field: manifests, logs and saved checkpoints survive.
// Pending write journals stay intact for the owner's disk-version comparison.
pub(crate) fn interrupt_unfinished(db: &mut Connection) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    for field in ["$.state", "$.status"] {
        tx.execute(
            "UPDATE run SET json = json_set(json, ?1,
                CASE WHEN json_extract(json, ?1) IN ('running','queued')
                     THEN 'interrupted' ELSE 'Interrupted' END)
             WHERE json_extract(json, ?1) IN ('Running','Queued','running','queued')",
            [field],
        )?;
        tx.execute(
            "UPDATE task SET json = json_set(json, ?1,
                CASE WHEN json_extract(json, ?1) IN ('working','awaiting_user','queued','running')
                     THEN 'interrupted' ELSE 'Interrupted' END)
             WHERE json_extract(json, ?1) IN ('Working','AwaitingUser','Queued','Running',
                                              'working','awaiting_user','queued','running')",
            [field],
        )?;
    }
    tx.commit()
}

impl Store {
    /// Returns the private path of a digest without testing existence.
    /// Consumers must treat the file as read-only and never move it.
    pub fn object_path(&self, sha: Revision) -> PathBuf {
        self.root().join("objects").join(sha.to_string())
    }

    /// Streams a selected local file into private storage and returns its SHA-256.
    /// The source is never moved or linked. I/O failures and a corrupt existing
    /// digest fail the import without replacing the existing object.
    pub fn put_object(&self, path: &Path) -> Result<Revision> {
        self.publish_local(path, None, || false)
    }

    /// Restore exactly the historical bytes the user reviewed. A changed input is discarded
    /// while it is still a private temporary file, never published under another digest.
    pub fn restore_object(
        &self,
        path: &Path,
        expected: Revision,
        cancelled: impl Fn() -> bool,
    ) -> Result<()> {
        self.publish_local(path, Some(expected), cancelled)
            .map(|_| ())
    }

    fn publish_local(
        &self,
        path: &Path,
        expected: Option<Revision>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Revision> {
        if cancelled() {
            return Err(DeskError::Cancelled);
        }
        if !checked_metadata(path)?.is_some_and(|entry| entry.is_file()) {
            return Err(DeskError::Invalid(
                rd_core::tr!(
                    "Import failed. Choose an existing regular file on this computer.",
                    "导入对象失败，请重新选择已存在的本机普通文件。"
                )
                .into(),
            ));
        }
        let mut source = file_options().open(path)?;
        regular_metadata(&source)?;
        let objects = self.root().join("objects");
        private_directory(&objects)?;
        let mut staged = NamedTempFile::new_in(&objects)?;
        let mut digest = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            if cancelled() {
                return Err(DeskError::Cancelled);
            }
            let count = match source.read(&mut buffer) {
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                result => result?,
            };
            if count == 0 {
                break;
            }
            staged.write_all(&buffer[..count])?;
            digest.update(&buffer[..count]);
        }
        let sha = Revision(digest.finalize().into());
        if expected.is_some_and(|wanted| wanted != sha) {
            return Err(DeskError::Conflict(
                rd_core::tr!(
                    "The selected PDF changed after scanning. Scan again.",
                    "所选 PDF 在扫描后发生了变化，请重新扫描。"
                )
                .into(),
            ));
        }
        let target = objects.join(sha.to_string());
        // Snapshot the handle and its attributes only after any in-flight
        // publication has finished. Neither digest pass holds a stripe.
        let existing = {
            let _publication = self.lock_publication(sha)?;
            open_private_file(&target)?
        };
        if let Some(existing) = existing {
            return verify_existing(existing, sha);
        }

        staged.as_file().sync_all()?;
        let publication = self.lock_publication(sha)?;
        if cancelled() {
            return Err(DeskError::Cancelled);
        }
        let published = match staged.persist_noclobber(&target) {
            Ok(file) => file,
            Err(error) => {
                // Windows can report access denied for a read-only destination.
                if matches!(
                    error.error.kind(),
                    ErrorKind::AlreadyExists | ErrorKind::PermissionDenied
                ) {
                    if let Some(existing) = open_private_file(&target)? {
                        drop(publication);
                        return verify_existing(existing, sha);
                    }
                }
                return Err(error.error.into());
            }
        };
        let mut permissions = private_metadata(&published)?.permissions();
        permissions.set_readonly(true);
        published.set_permissions(permissions)?;
        published.sync_all()?;
        #[cfg(unix)]
        File::open(objects)?.sync_all()?;
        Ok(sha)
    }

    fn lock_publication(&self, sha: Revision) -> Result<MutexGuard<'_, ()>> {
        let stripes = &self.0.publications;
        stripes[usize::from(sha.0[0]) % stripes.len()]
            .lock()
            .map_err(|_| {
                DeskError::Unavailable(rd_core::tr!("Object publication interrupted. Reopen the workspace and check the original.", "对象发布已中断，请重新打开工作区检查原件。").into())
            })
    }
}

fn verify_existing((file, metadata): (File, Metadata), expected: Revision) -> Result<Revision> {
    if !metadata.permissions().readonly() {
        return Err(DeskError::Conflict(rd_core::trf!(
            "Object {expected} is still writable and cannot serve as a historical version. Check backups and move residual files out before retrying.",
            "对象 {expected} 仍可写，不能作为历史版本复用。请核对备份并移出残留文件后重试。"
        )));
    }
    // Hash the same handle whose type, attributes and link count were checked.
    if Revision::reader(file)? != expected {
        return Err(DeskError::Conflict(rd_core::trf!(
            "Object {expected} failed hash verification. Original retained. Check backups before reimporting.",
            "对象 {expected} 的内容与摘要不符，已保留原件。请核对备份后重新导入。"
        )));
    }
    Ok(expected)
}
