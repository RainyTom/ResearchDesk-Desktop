use rd_core::{PaperId, Revision};
use std::collections::{HashMap, HashSet};
#[cfg(test)]
mod tests;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(crate) struct Found { pub paper: PaperId, pub sha: Revision, pub path: PathBuf }
#[derive(Default)]
pub(crate) struct Report { pub checked: usize, pub skipped: usize, pub unavailable: usize, pub limited: bool, pub found: Vec<Found> }
#[derive(Default)]
pub(crate) struct Restored { pub saved: usize, pub failed: usize, pub cancelled: bool }

const MAX_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 32;

// Never trigger hydration by opening an offline placeholder. Windows also exposes
// junctions and some remote providers as reparse points, not symbolic links.
#[cfg(windows)]
fn unavailable(attributes:u32)->bool {
    const UNSAFE_ATTRIBUTES: u32=0x0002 | 0x0400 | 0x1000 | 0x40000 | 0x400000;
    attributes & UNSAFE_ATTRIBUTES != 0
}
fn excluded(path:&Path,metadata:&std::fs::Metadata)->bool {
    if metadata.file_type().is_symlink() || path.file_name().is_some_and(|s|s.as_encoded_bytes().starts_with(b".")) {return true;}
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        if unavailable(metadata.file_attributes()) {return true;}
    }
    false
}

// Cancellation is checked between chunks of a streamed read.
struct StopReader<'a> { inner: &'a mut File, stop: &'a AtomicBool }

impl Read for StopReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) { return Err(io::Error::other("cancelled")); }
        self.inner.read(buf)
    }
}

// Pin one local file and stream its exact SHA-256.
fn hash_file(path: &Path, stop: &AtomicBool) -> rd_core::Result<Revision> {
    let mut pinned = rd_platform::open_local_file(path)?;
    let mut reader = StopReader { inner: &mut pinned, stop };
    Revision::reader(&mut reader)
}

pub(crate) fn scan(dir:&Path, missing:&[(PaperId,Revision)],stop:&AtomicBool,progress:&AtomicUsize)->rd_core::Result<Report> {
    let mut report=Report::default();
    let mut wanted=HashMap::with_capacity(missing.len());
    for &(id,sha) in missing {
        let owner=wanted.entry(sha).or_insert(Some(id));
        if *owner!=Some(id) { *owner=None; }
    }
    wanted.retain(|_,owner|owner.is_some());
    if wanted.is_empty() {return Ok(report);}
    let root=rd_platform::validate_local_dir(dir)?;
    if excluded(&root,&std::fs::symlink_metadata(&root)?) {
        return Err(rd_core::DeskError::Denied(rd_core::tr!("Choose a local folder that is available offline.","请选择已下载到本机的普通文件夹。").into()));
    }
    let mut best:HashMap<Revision,Found>=HashMap::new();
    let mut stack=vec![(root,0usize)];
    let mut entries=0usize;
    'scan: while let Some((folder,depth))=stack.pop(){
        if stop.load(Ordering::Relaxed){break;}
        if depth>0 && rd_platform::validate_local_dir(&folder).is_err(){report.skipped+=1;continue;}
        let listing=match std::fs::read_dir(&folder){
            Ok(entries)=>entries,
            Err(e) if depth==0=>return Err(e.into()),
            Err(_)=>{report.skipped+=1;continue;}
        };
        for entry in listing {
            if stop.load(Ordering::Relaxed) {break 'scan;}
            if entries>=MAX_ENTRIES {report.limited=true;break 'scan;}
            entries+=1;
            let Ok(entry)=entry else {report.skipped+=1;continue;};
            let path=entry.path();
            let Ok(metadata)=entry.metadata() else {report.skipped+=1;continue;};
            if excluded(&path,&metadata) {report.unavailable+=1;continue;}
            if metadata.is_dir() {
                if depth<MAX_DEPTH {stack.push((path,depth+1));} else {report.limited=true;}
                continue;
            }
            if !metadata.is_file() || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("pdf")) {continue;}
            let sha=match hash_file(&path,stop){
                Ok(sha)=>sha,
                Err(_) if stop.load(Ordering::Relaxed)=>break 'scan,
                Err(_)=>{report.skipped+=1;continue;}
            };
            report.checked+=1;
            progress.store(report.checked,Ordering::Relaxed);
            if let Some(&Some(paper))=wanted.get(&sha) && best.get(&sha).is_none_or(|prior|path<prior.path) {
                best.insert(sha, Found{paper,sha,path});
            }
        }
    }
    report.found=best.into_values().collect();
    report.found.sort_unstable_by(|a,b| a.path.cmp(&b.path));
    Ok(report)
}

fn restore_one(store: &rd_store::Store,scope:&str,found:&Found,stop:&AtomicBool)->rd_core::Result<()> {
    use rd_store::Table;
    let key=format!("{}:{}",found.paper,found.sha);
    let valid=store.get::<(PaperId,rd_library::Version)>(Table::PaperVersion,scope,&key)?
        .is_some_and(|(owner,version)|owner==found.paper && version.sha==found.sha);
    if !valid || store.object_path(found.sha).try_exists()? {
        return Err(rd_core::DeskError::Conflict(rd_core::tr!("Paper versions changed. Refresh and try again.","文献版本有变动，请刷新后重试。").into()));
    }
    let parent=found.path.parent().ok_or(rd_core::DeskError::Cancelled)?;
    rd_platform::validate_local_dir(parent)?;
    if excluded(&found.path,&std::fs::symlink_metadata(&found.path)?) {
        return Err(rd_core::DeskError::Denied(rd_core::tr!("The selected PDF is unavailable.","所选 PDF 不可用。").into()));
    }
    let _guard=rd_platform::open_local_file(&found.path)?;
    store.restore_object(&found.path,found.sha,|| stop.load(Ordering::Relaxed))
}

pub(crate) fn restore(store:&rd_store::Store,scope:&str,selected:&[Found],stop:&AtomicBool,progress:&AtomicUsize)->Restored {
    let mut out=Restored::default();
    let mut seen=HashSet::new();
    for hit in selected {
        if stop.load(Ordering::Relaxed) {out.cancelled=true;break;}
        if !seen.insert(hit.sha) {continue;}
        match restore_one(store,scope,hit,stop) {
            Ok(())=>out.saved+=1,
            Err(rd_core::DeskError::Cancelled)=>{out.cancelled=true;break;},
            Err(_)=>out.failed+=1,
        }
        progress.store(out.saved+out.failed,Ordering::Relaxed);
    }
    out
}
