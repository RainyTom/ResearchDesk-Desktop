use super::Job;
use crate::desk::Desk;
use rd_core::{PaperId, Revision};
use rd_store::Table;
use std::collections::BTreeMap;

pub(crate) type Owners = BTreeMap<Revision, Option<PaperId>>;

/// A digest with multiple owners cannot supply a citation key. Live keys come from Library.
pub(crate) fn restore(cx: &Desk, ctx: &egui::Context) -> Job<Owners> {
    let store = cx.store.clone();
    let scope = format!("{}/library", cx.workspace_key());
    Job::blocking(cx, ctx, move || {
        let mut owners = Owners::new();
        for (id, version) in
            store.list::<(PaperId, rd_library::Version)>(Table::PaperVersion, &scope)?
        {
            let owner = owners.entry(version.sha).or_insert(Some(id));
            if *owner != Some(id) {
                *owner = None;
            }
        }
        Ok(owners)
    })
}
