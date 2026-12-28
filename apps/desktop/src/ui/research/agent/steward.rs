//! Explicit local commands in the project composer and review of a received
//! suggestion. Handling a command only queues a review in the current
//! session; the draft and scope stay untouched.
use super::*;

/// Frozen with its turn: the call, the workspace it was received in and the
/// route identity frozen when the turn was dispatched.
#[derive(Clone)]
pub(super) struct StewardTurn {
    pub(super) call: crate::ui::conversation::steward::StewardCall,
    pub(super) workspace: WorkspaceId,
    pub(super) stamp: Option<crate::ui::conversation::selector::RouteStamp>,
}

impl Chat {
    /// Handle a steward command in the current draft on explicit submit.
    /// Slash forms always stay local; natural forms go to a configured model
    /// first and are local only when no model is configured. `None` means
    /// ordinary chat should continue on the model path.
    pub(super) fn steward_command(&mut self, cx: &mut Desk) -> Option<Result<()>> {
        match crate::ui::conversation::steward::parse(&self.input.query) {
            Ok(Some(call)) => {
                if !crate::ui::conversation::steward::is_slash_command_text(&self.input.query)
                    && crate::ui::conversation::selector::available(cx, &self.route, false)
                {
                    return None;
                }
                crate::ui::conversation::steward::emit(cx, &call);
                cx.status(tr!(
                    "Review the suggested action to continue. Nothing has been changed yet.",
                    "请核对建议的操作后继续。尚未做任何更改。"
                ));
                self.error.clear();
                Some(Ok(()))
            }
            Ok(None) => None,
            Err(error) => Some(Err(error)),
        }
    }

    /// Review the suggestion stored on one turn, only when that turn still
    /// belongs to the current workspace/project and its frozen route stamp
    /// still matches the selected route.
    pub(super) fn review_steward(&mut self, cx: &mut Desk, index: usize) {
        let Some(steward) = self.turns.get(&index).and_then(|mark| mark.steward.clone()) else {
            return;
        };
        let belongs = self.history.get(index).is_some_and(|turn| {
            turn.private.is_none()
                && turn.context.project_id == cx.project_id
                && steward.workspace == cx.workspace_id
        });
        if !belongs {
            cx.status(stale().to_string());
            return;
        }
        let current = steward.stamp.as_ref().is_some_and(|stamp| {
            crate::ui::conversation::selector::stamp_current(cx, &self.route, false, stamp)
        });
        if !current {
            cx.status(tr!(
                "The selected model changed or is unavailable. Ask again to review this suggestion.",
                "所选模型已变化或不可用。请重新提问后再核对这条建议。"
            ));
            return;
        }
        crate::ui::conversation::steward::emit(cx, &steward.call);
    }
}
