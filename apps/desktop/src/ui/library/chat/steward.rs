//! A validated suggestion stays attached to its own turn. Reviewing it
//! rechecks the workspace/project identity and the frozen route stamp.
use super::*;
use crate::ui::conversation::{
    selector,
    steward::{emit, StewardCall},
};

/// Frozen with the completed answer; never promoted by a later scope change.
/// A bare `Scope` cannot be stored for comparison because construction
/// assigns a fresh task id, so the identities are kept separately.
#[derive(Clone)]
pub(super) struct Proposal {
    pub(super) call: StewardCall,
    pub(super) workspace: rd_core::WorkspaceId,
    pub(super) project: ProjectId,
    pub(super) stamp: Option<selector::RouteStamp>,
}

impl Chat {
    /// Explicit local command from the composer. Slash forms always stay
    /// local; natural forms go to a configured model first and are handled
    /// locally only when no model is configured. The draft and the current
    /// scope are preserved either way.
    pub(super) fn steward_command(&mut self, cx: &mut Desk) -> rd_core::Result<bool> {
        let Some(call) = crate::ui::conversation::steward::parse(&self.query)? else {
            return Ok(false);
        };
        if !crate::ui::conversation::steward::is_slash_command_text(&self.query)
            && selector::available(cx, &self.route, true)
        {
            return Ok(false);
        }
        emit(cx, &call);
        self.info = tr!(
            "Review the suggested action to continue. Nothing has been changed yet.",
            "请核对建议的操作后继续。尚未做任何更改。"
        )
        .into();
        self.error.clear();
        Ok(true)
    }

    /// Emit the proposal for one turn only when its workspace/project and
    /// frozen route stamp still match the current selection.
    pub(super) fn review_proposal(&mut self, cx: &mut Desk, index: usize) {
        let Some(proposal) = self.proposals.get(&index).cloned() else {
            return;
        };
        if proposal.workspace != cx.workspace_id || proposal.project != cx.project_id {
            cx.status(stale().to_string());
            return;
        }
        let current = proposal
            .stamp
            .as_ref()
            .is_some_and(|stamp| selector::stamp_current(cx, &self.route, true, stamp));
        if !current {
            cx.status(tr!(
                "The selected model changed or is unavailable. Ask again to review this suggestion.",
                "所选模型已变化或不可用。请重新提问后再核对这条建议。"
            ).to_string());
            return;
        }
        emit(cx, &proposal.call);
    }
}
