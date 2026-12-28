//! Assistant note stewardship: scoped find, read, create, literal edit,
//! reversible trash and restore for library and project notes.
//!
//! The panel owns one request at a time. Resolution and execution run on
//! blocking workers; receipts carry the generation they belong to, and a
//! write executes only after an explicit approval passes a fresh recheck.

mod engine;
mod model;
mod view;

use crate::desk::{Desk, Intent};
use model::{ExecOutcome, Resolution, Review, ReviewKind};
use rd_core::{
    Decision, Effect, ProposalId, RelPath, Result as CoreResult, Scope, TaskId, WorkspaceId,
};
use std::{fmt, sync::mpsc, time::Duration};

#[cfg(test)]
mod tests;

/// One stewardship request, frozen at submit time. Body text stays out of
/// `Debug` output so logs and test failures never echo note contents.
#[derive(Clone)]
pub struct Request {
    pub scope: Scope,
    pub action: Action,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("scope", &self.scope)
            .field("action", &self.action)
            .finish()
    }
}

/// A note operation addressed by title or search phrase, never by raw path.
#[derive(Clone)]
pub enum Action {
    Find {
        query: String,
    },
    Read {
        title: String,
    },
    Create {
        title: String,
        body: String,
    },
    Edit {
        title: String,
        find: String,
        replace: String,
    },
    Trash {
        title: String,
    },
    Restore {
        title: String,
    },
    ListTrash,
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Find { .. } => f.write_str("Find { query: \"<redacted>\" }"),
            Self::Read { .. } => f.write_str("Read { title: \"<redacted>\" }"),
            Self::Create { .. } => {
                f.write_str("Create { title: \"<redacted>\", body: \"<redacted>\" }")
            }
            Self::Edit { .. } => f.write_str(
                "Edit { title: \"<redacted>\", find: \"<redacted>\", replace: \"<redacted>\" }",
            ),
            Self::Trash { .. } => f.write_str("Trash { title: \"<redacted>\" }"),
            Self::Restore { .. } => f.write_str("Restore { title: \"<redacted>\" }"),
            Self::ListTrash => f.write_str("ListTrash"),
        }
    }
}

enum Receipt {
    Resolved {
        generation: u64,
        result: CoreResult<Resolution>,
    },
    Confirmed {
        generation: u64,
        result: CoreResult<()>,
    },
    Executed {
        generation: u64,
        result: CoreResult<ExecOutcome>,
    },
}

enum Phase {
    Loading,
    Ready(Resolution),
    Review {
        review: Box<Review>,
        staged: ProposalId,
    },
    Confirming {
        review: Box<Review>,
        staged: ProposalId,
    },
    Saving {
        review: Box<Review>,
    },
    Finished {
        ok: bool,
        message: String,
    },
}

struct StewardState {
    generation: u64,
    task: TaskId,
    workspace_id: WorkspaceId,
    project_id: rd_core::ProjectId,
    phase: Phase,
    receipts: Option<mpsc::Receiver<Receipt>>,
}

/// Modal stewardship panel. Replaces any previous request when restarted.
#[derive(Default)]
pub(crate) struct Panel {
    state: Option<StewardState>,
    generation: u64,
}

fn no_project(id: rd_core::ProjectId) -> bool {
    id.0.is_nil()
}

fn scope_matches(state: &StewardState, cx: &Desk) -> bool {
    state.workspace_id == cx.workspace_id
        && state.project_id == cx.project_id
        && (no_project(state.project_id) || cx.has_project())
}

fn stale_message() -> String {
    rd_core::tr!(
        "The workspace or project changed. This request was not applied; submit it again in the current scope.",
        "工作区或课题已变更，本次请求未执行；请在当前范围内重新提交"
    )
    .into()
}

fn effect_for(review: &Review) -> CoreResult<Effect> {
    match review.kind {
        ReviewKind::Create | ReviewKind::Edit => review
            .change
            .clone()
            .map(Effect::Save)
            .ok_or_else(|| model::invalid("Missing frozen change")),
        ReviewKind::Trash | ReviewKind::Restore => {
            let revision = review
                .expected_revision
                .ok_or_else(|| model::invalid("Missing frozen revision"))?;
            let item = review
                .item
                .ok_or_else(|| model::invalid("Missing trash item"))?;
            Ok(Effect::NoteTransfer {
                file: review.file.clone(),
                revision,
                item,
                restore: matches!(review.kind, ReviewKind::Restore),
            })
        }
    }
}

/// Portable label for a vault-relative path, using the managed data alias
/// when the vault lives under it.
pub(crate) fn portable_path(cx: &Desk, path: &RelPath) -> String {
    match &cx.vault {
        Some(vault) => cx.display_data_path(&vault.join(path.as_path())),
        None => path.to_string(),
    }
}

/// Frozen owned inputs for one background resolution.
fn resolve_input(cx: &Desk) -> engine::ResolveInput {
    engine::ResolveInput {
        store: cx.store.clone(),
        roots: cx.roots.clone(),
        vault: cx.vault.clone(),
        vault_id: cx.vault_id,
        workspace_id: cx.workspace_id,
        project_id: cx.project_id,
        project_name: cx.has_project().then(|| cx.project_name.clone()),
        papers: cx
            .papers
            .iter()
            .map(|paper| engine::PaperMeta {
                title: paper.title.clone(),
                key: paper.key.clone(),
            })
            .collect(),
    }
}

impl Panel {
    /// Start one request. A request whose scope is no longer current finishes
    /// immediately with an explanation and touches nothing.
    pub(crate) fn start(&mut self, cx: &mut Desk, request: Box<Request>) {
        if self.state.is_some() {
            self.cancel(cx);
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let task = request.scope.task_id;
        let mut state = StewardState {
            generation,
            task,
            workspace_id: request.scope.workspace_id,
            project_id: request.scope.project_id,
            phase: Phase::Loading,
            receipts: None,
        };
        if !scope_matches(&state, cx) {
            state.phase = Phase::Finished {
                ok: false,
                message: stale_message(),
            };
            self.state = Some(state);
            return;
        }
        let input = resolve_input(cx);
        let action = request.action.clone();
        let (tx, rx) = mpsc::channel();
        cx.runtime.spawn_blocking(move || {
            let result = engine::prepare(&input, &action);
            let _ = tx.send(Receipt::Resolved { generation, result });
        });
        state.receipts = Some(rx);
        self.state = Some(state);
    }

    pub(crate) fn active(&self) -> bool {
        self.state.is_some()
    }

    /// True while a confirmation recheck or approved execution is in flight.
    /// Navigation must wait so a scope switch cannot orphan the receipt.
    pub(crate) fn saving(&self) -> bool {
        matches!(
            self.state.as_ref().map(|state| &state.phase),
            Some(Phase::Confirming { .. } | Phase::Saving { .. })
        )
    }

    /// Dismiss the panel: reject an undecided proposal, cancel an in-flight
    /// approved task, and drop any late receipt.
    pub(crate) fn cancel(&mut self, cx: &mut Desk) {
        self.generation = self.generation.wrapping_add(1);
        let Some(state) = self.state.take() else {
            return;
        };
        match &state.phase {
            Phase::Review { staged, .. } | Phase::Confirming { staged, .. } => {
                let _ = cx.gate.decide(*staged, Decision::Reject);
            }
            Phase::Saving { .. } => cx.gate.cancel(state.task),
            _ => {}
        }
    }

    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        cx: &mut Desk,
        library: &crate::ui::library::Panel,
    ) {
        if self.state.is_none() {
            return;
        }
        self.poll(cx, library);
        let event = {
            let Some(state) = &mut self.state else {
                return;
            };
            view::render(ctx, state, cx)
        };
        match event {
            view::ViewEvent::None => {}
            view::ViewEvent::Cancel => self.cancel(cx),
            view::ViewEvent::Close => {
                self.generation = self.generation.wrapping_add(1);
                self.state = None;
            }
            view::ViewEvent::Reject => self.reject(cx),
            view::ViewEvent::Approve => self.approve(cx, library),
            view::ViewEvent::RestoreEntry(item) => self.restore_entry(cx, item),
        }
        if self.saving() || matches!(self.state.as_ref().map(|s| &s.phase), Some(Phase::Loading)) {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// Restore one exact Trash entry by its internal archive identity. The
    /// identity comes from the catalog listing the user just saw; the usual
    /// preview, recheck and approval protections apply unchanged.
    fn restore_entry(&mut self, cx: &mut Desk, item: TaskId) {
        let ready = matches!(
            self.state.as_ref().map(|state| &state.phase),
            Some(Phase::Ready(_))
        );
        if !ready {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let Some(state) = &mut self.state else {
            return;
        };
        if !scope_matches(state, cx) {
            state.phase = Phase::Finished {
                ok: false,
                message: stale_message(),
            };
            return;
        }
        state.generation = generation;
        let input = resolve_input(cx);
        let (tx, rx) = mpsc::channel();
        cx.runtime.spawn_blocking(move || {
            let result = engine::prepare_restore_item(&input, item);
            let _ = tx.send(Receipt::Resolved { generation, result });
        });
        state.receipts = Some(rx);
        state.phase = Phase::Loading;
    }

    fn reject(&mut self, cx: &mut Desk) {
        let Some(state) = &mut self.state else {
            return;
        };
        if let Phase::Review { staged, .. } = &state.phase {
            let _ = cx.gate.decide(*staged, Decision::Reject);
        }
        state.phase = Phase::Finished {
            ok: false,
            message: rd_core::tr!("Rejected. Nothing was changed.", "已拒绝，未作任何修改").into(),
        };
    }

    fn approve(&mut self, cx: &mut Desk, library: &crate::ui::library::Panel) {
        let Some(state) = &mut self.state else {
            return;
        };
        let Phase::Review { review, staged } = &state.phase else {
            return;
        };
        let (review, staged) = ((**review).clone(), *staged);
        let fail = |state: &mut StewardState, message: String| {
            state.phase = Phase::Finished { ok: false, message };
        };
        if !scope_matches(state, cx) {
            let _ = cx.gate.decide(staged, Decision::Reject);
            fail(state, stale_message());
            return;
        }
        if library.pending_edit(Some(&review.file)).is_some() {
            let _ = cx.gate.decide(staged, Decision::Reject);
            fail(
                state,
                rd_core::tr!(
                    "This note has unsaved changes in the editor. Save or discard them first, then try again.",
                    "该笔记在编辑器中有未保存修改，请先保存或放弃后再重试"
                )
                .into(),
            );
            return;
        }
        let generation = state.generation;
        let (tx, rx) = mpsc::channel();
        let roots = cx.roots.clone();
        let workspace_id = state.workspace_id;
        let check = review.clone();
        cx.runtime.spawn_blocking(move || {
            let result = engine::recheck(&roots, workspace_id, &check);
            let _ = tx.send(Receipt::Confirmed { generation, result });
        });
        state.receipts = Some(rx);
        state.phase = Phase::Confirming {
            review: Box::new(review),
            staged,
        };
    }

    fn poll(&mut self, cx: &mut Desk, library: &crate::ui::library::Panel) {
        let receipt = {
            let Some(state) = &mut self.state else {
                return;
            };
            // One-shot lifecycle: take the receiver out before receiving.
            // A delivered receipt clears the slot immediately, so the next
            // frame cannot see the drained channel as Disconnected and
            // clobber the Review/Ready/Finished it just produced. Handlers
            // below install the next receiver (recheck/save) on a clean slot.
            let Some(rx) = state.receipts.take() else {
                return;
            };
            match rx.try_recv() {
                Ok(receipt) => receipt,
                Err(mpsc::TryRecvError::Empty) => {
                    state.receipts = Some(rx);
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    Self::disconnected(cx, state);
                    return;
                }
            }
        };
        let generation_ok = self
            .state
            .as_ref()
            .is_some_and(|state| state.generation == receipt_generation(&receipt));
        if !generation_ok {
            return;
        }
        // A delayed receipt is never displayed under a different owner; the
        // confirm/executed paths re-check scope themselves.
        let stale = self
            .state
            .as_ref()
            .is_some_and(|state| !scope_matches(state, cx));
        match receipt {
            Receipt::Resolved { result, .. } => {
                if stale {
                    self.finish(cx, false, stale_message());
                    return;
                }
                match result {
                    Ok(Resolution::Review(review)) => self.stage_review(cx, *review),
                    Ok(other) => {
                        if let Some(state) = &mut self.state {
                            state.phase = Phase::Ready(other);
                        }
                    }
                    Err(error) => self.finish(cx, false, error.to_string()),
                }
            }
            Receipt::Confirmed { result, .. } => self.confirm(cx, library, result),
            Receipt::Executed { result, .. } => self.executed(cx, result),
        }
    }

    /// The worker channel closed without a receipt: release any approval
    /// instead of spinning, and say so plainly.
    fn disconnected(cx: &mut Desk, state: &mut StewardState) {
        match &state.phase {
            Phase::Review { staged, .. } | Phase::Confirming { staged, .. } => {
                let _ = cx.gate.decide(*staged, Decision::Reject);
            }
            Phase::Saving { .. } => cx.gate.cancel(state.task),
            _ => {}
        }
        state.receipts = None;
        state.phase = Phase::Finished {
            ok: false,
            message: rd_core::tr!(
                "The background task stopped. Nothing was approved; check the note and try again.",
                "后台任务已停止，未批准任何操作；请核对笔记后重试"
            )
            .into(),
        };
    }

    fn stage_review(&mut self, cx: &mut Desk, review: Review) {
        let Some(state) = &mut self.state else {
            return;
        };
        if !scope_matches(state, cx) {
            state.phase = Phase::Finished {
                ok: false,
                message: stale_message(),
            };
            return;
        }
        match effect_for(&review) {
            Ok(effect) => {
                let scope = Scope {
                    workspace_id: state.workspace_id,
                    project_id: state.project_id,
                    task_id: state.task,
                    revisions: Vec::new(),
                };
                let staged = cx.gate.stage(scope, effect);
                state.phase = Phase::Review {
                    review: Box::new(review),
                    staged,
                };
            }
            Err(error) => {
                state.phase = Phase::Finished {
                    ok: false,
                    message: error.to_string(),
                };
            }
        }
    }

    fn confirm(
        &mut self,
        cx: &mut Desk,
        library: &crate::ui::library::Panel,
        result: CoreResult<()>,
    ) {
        let Some(state) = &mut self.state else {
            return;
        };
        let Phase::Confirming { review, staged } = &state.phase else {
            return;
        };
        let (review, staged) = ((**review).clone(), *staged);
        let reject = |cx: &Desk| {
            let _ = cx.gate.decide(staged, Decision::Reject);
        };
        if let Err(error) = result {
            reject(cx);
            state.phase = Phase::Finished {
                ok: false,
                message: error.to_string(),
            };
            return;
        }
        if !scope_matches(state, cx) {
            reject(cx);
            state.phase = Phase::Finished {
                ok: false,
                message: stale_message(),
            };
            return;
        }
        if library.pending_edit(Some(&review.file)).is_some() {
            reject(cx);
            state.phase = Phase::Finished {
                ok: false,
                message: rd_core::tr!(
                    "This note has unsaved changes in the editor. Save or discard them first, then try again.",
                    "该笔记在编辑器中有未保存修改，请先保存或放弃后再重试"
                )
                .into(),
            };
            return;
        }
        // The pending receipt is durable before any move/save can execute.
        let pending = match review.kind {
            ReviewKind::Trash => {
                engine::persist_pending_trash(&cx.store, state.workspace_id, &review)
            }
            ReviewKind::Restore => {
                engine::persist_pending_restore(&cx.store, state.workspace_id, &review)
            }
            ReviewKind::Create => {
                engine::persist_pending_create(&cx.store, state.workspace_id, &review)
            }
            ReviewKind::Edit => Ok(()),
        };
        if let Err(error) = pending {
            reject(cx);
            state.phase = Phase::Finished {
                ok: false,
                message: error.to_string(),
            };
            return;
        }
        match cx.gate.decide(staged, Decision::Approve) {
            Ok(Some(permit)) => {
                let generation = state.generation;
                let (tx, rx) = mpsc::channel();
                let roots = cx.roots.clone();
                let workspace_id = state.workspace_id;
                let job_review = review.clone();
                cx.runtime.spawn_blocking(move || {
                    let result = engine::apply_approved(&roots, workspace_id, &job_review, permit);
                    let _ = tx.send(Receipt::Executed { generation, result });
                });
                state.receipts = Some(rx);
                state.phase = Phase::Saving {
                    review: Box::new(review),
                };
            }
            Ok(None) => {
                state.phase = Phase::Finished {
                    ok: false,
                    message: rd_core::tr!("Task cancelled", "任务已取消").into(),
                };
            }
            Err(error) => {
                state.phase = Phase::Finished {
                    ok: false,
                    message: error.to_string(),
                };
            }
        }
    }

    fn executed(&mut self, cx: &mut Desk, result: CoreResult<ExecOutcome>) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let Phase::Saving { review } = &state.phase else {
            return;
        };
        let review = (**review).clone();
        let workspace_id = state.workspace_id;
        // The write already happened under its frozen scope; record it, but
        // never present its details under a different current owner.
        let stale = !scope_matches(state, cx);
        match result {
            Ok(outcome) => {
                let record_error =
                    engine::finish_record(&cx.store, workspace_id, &review, &outcome).err();
                let message = match &outcome {
                    ExecOutcome::Saved(_) => match review.kind {
                        ReviewKind::Create => {
                            rd_core::tr!("Note created.", "笔记已创建").to_owned()
                        }
                        _ => rd_core::tr!("Note saved.", "笔记已保存").to_owned(),
                    },
                    ExecOutcome::Trashed { .. } => rd_core::tr!(
                        "Moved to trash. You can restore it later.",
                        "已移入回收站，之后可以恢复"
                    )
                    .to_owned(),
                    ExecOutcome::Restored(_) => {
                        rd_core::tr!("Note restored.", "笔记已恢复").to_owned()
                    }
                };
                cx.emit(Intent::Refresh);
                if stale {
                    let message = stale_message();
                    cx.status(message.clone());
                    state.phase = Phase::Finished { ok: false, message };
                } else if let Some(error) = record_error {
                    // The write landed but its catalog receipt did not: this
                    // is a partial result, never a full success. The pending
                    // row written before the move reconciles on next open.
                    let message = rd_core::trf!(
                        "{message} — but its catalog record could not be updated ({error}). It will be reconciled when you reopen it.",
                        "{message} —— 但其目录记录更新失败（{error}），下次打开时将自动修复"
                    );
                    cx.status(message.clone());
                    state.phase = Phase::Finished { ok: false, message };
                } else {
                    cx.status(message.clone());
                    state.phase = Phase::Finished { ok: true, message };
                }
            }
            Err(error) => {
                let message = if stale {
                    stale_message()
                } else {
                    error.to_string()
                };
                cx.status(message.clone());
                state.phase = Phase::Finished { ok: false, message };
            }
        }
    }

    fn finish(&mut self, cx: &mut Desk, ok: bool, message: String) {
        if !ok {
            cx.status(message.clone());
        }
        if let Some(state) = &mut self.state {
            state.phase = Phase::Finished { ok, message };
        }
    }
}

fn receipt_generation(receipt: &Receipt) -> u64 {
    match receipt {
        Receipt::Resolved { generation, .. }
        | Receipt::Confirmed { generation, .. }
        | Receipt::Executed { generation, .. } => *generation,
    }
}
