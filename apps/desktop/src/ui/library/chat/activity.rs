use crate::ui::conversation::{
    pulse::{self, Phase, Status},
    selector::RouteStamp,
    team::{Crew, Subject},
};
use std::{borrow::Cow, time::Instant};

#[derive(Default)]
pub(super) struct Activity {
    pub team: Crew,
    pub sending: Option<Delivery>,
    pub last_batch: Option<(String, rd_core::TurnMetrics)>,
    // Identity of the in-flight dispatch and of the last accepted reply. Library
    // chats resolve against the global default in every project, so the workspace
    // alone is the frozen scope. Stored replies are never rewritten by a switch.
    tracked: bool,
    pending: Option<(rd_core::WorkspaceId, RouteStamp)>,
    completed: Option<(rd_core::WorkspaceId, RouteStamp)>,
}

impl Activity {
    /// Freeze the validated route identity immediately before dispatch. A route that
    /// cannot be frozen records no pending identity instead of reusing an older turn's.
    pub(super) fn freeze(
        &mut self,
        cx: &crate::desk::Desk,
        route: &crate::flow::research::agent::Route,
    ) {
        self.tracked = true;
        self.pending = crate::ui::conversation::selector::freeze_stamp(cx, route, true)
            .map(|stamp| (cx.workspace_id, stamp));
    }

    /// Promote the frozen identity only after the main model reply succeeded.
    pub(super) fn accepted(&mut self) {
        self.completed = self.pending.take();
    }

    /// Drop the in-flight identity; the last completed stamp survives cancellation.
    pub(super) fn abandon(&mut self) {
        self.pending = None;
    }

    fn completed_current(
        &self,
        cx: &crate::desk::Desk,
        route: &crate::flow::research::agent::Route,
    ) -> bool {
        if !self.tracked {
            // No dispatch was ever frozen for this chat; keep the pre-stamp display.
            return true;
        }
        match &self.completed {
            Some((workspace, stamp)) if *workspace == cx.workspace_id => {
                crate::ui::conversation::selector::stamp_current(cx, route, true, stamp)
            }
            _ => false,
        }
    }
}

pub(super) struct Delivery {
    pub start: Instant,
    pub composition: rd_core::ContextParts,
}

impl super::Panel {
    pub(crate) fn show_chat_status(
        &mut self,
        ui: &mut egui::Ui,
        cx: &mut crate::desk::Desk,
        reader: Option<rd_core::Revision>,
    ) {
        let chat = match reader {
            Some(sha) => {
                let Some(chat) = self.reader_chats.get_mut(&sha) else {
                    return;
                };
                chat
            }
            None => &mut self.chat,
        };
        let mut data = Status {
            key: chat.thread,
            label: Cow::Borrowed(""),
            phase: Phase::Idle,
            metrics: None,
            preview: None,
            started: None,
            turns: chat.replies.len(),
            sources: 0,
            background: 0,
        };
        if let Some(round) = &chat.round {
            data.sources = round.evidence.len();
            data.label = Cow::Borrowed(&round.model);
            data.phase = if round.checking {
                Phase::Local
            } else if round.grant.is_some() {
                Phase::Running
            } else if round.worker.is_some() {
                Phase::Collecting
            } else {
                Phase::Review
            };
            if let Some(job) = chat
                .activity
                .sending
                .as_ref()
                .filter(|_| round.grant.is_some())
            {
                data.preview = Some(job.composition);
                data.started = Some(job.start);
            } else if let Some(batch) = round.batches.front() {
                data.preview = Some(batch.composition);
            }
        } else if !chat.error.is_empty() {
            data.phase = Phase::Failed;
        } else if let Some((name, metrics)) = &chat.activity.last_batch {
            // The stored batch is never rewritten; its counters are only presented
            // as current while the frozen route is still the selected one. On a
            // switch the strip falls through to the current selection label below.
            if chat.activity.completed_current(cx, &chat.route) {
                data.label = Cow::Borrowed(name);
                data.metrics = Some(metrics);
                data.phase = Phase::Completed;
            }
        } else if let Some(last) = chat.replies.last() {
            if last.local {
                data.phase = Phase::Local;
                data.label = Cow::Borrowed(&last.model);
                data.metrics = last.details.metrics();
                data.sources = last.evidence.len();
            } else if chat.activity.completed_current(cx, &chat.route) {
                data.phase = Phase::Completed;
                data.label = Cow::Borrowed(&last.model);
                data.metrics = last.details.metrics();
                data.sources = last.evidence.len();
            }
        }
        if data.label.is_empty() && data.phase != Phase::Local {
            data.label =
                crate::ui::conversation::selector::status_label(cx, &chat.route, true).into();
        }
        if let Some(i) = pulse::show(ui, cx, data, &mut chat.activity.team, &[]) {
            chat.jump = Some(i);
        }
    }

    pub(crate) fn reader_status_ready(&self, sha: rd_core::Revision) -> bool {
        self.reader_chats.contains_key(&sha)
    }
}

impl super::Chat {
    pub(super) fn peer_request(&mut self, cx: &crate::desk::Desk, ctx: &egui::Context) {
        if self.history_project.is_some() || self.references.has_project() {
            return;
        }
        let Some(turn) = self.replies.last().filter(|r| !r.local) else {
            return;
        };
        self.activity.team.requested(
            ctx,
            cx,
            Subject {
                turn: self.replies.len() - 1,
                question: &turn.query,
                answer: &turn.answer,
                project: false,
                route: &self.route,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli_stamp(model: &str) -> RouteStamp {
        use rd_platform::agents::{Harness, Program};
        RouteStamp::Cli {
            model: model.into(),
            kind: Harness::Codex,
            program: Program {
                exe: "codex.exe".into(),
                script: None,
            },
            profile: Default::default(),
            default_model: None,
            effort: Default::default(),
        }
    }

    fn completed_is(activity: &Activity, workspace: rd_core::WorkspaceId, model: &str) -> bool {
        matches!(&activity.completed, Some((w, s)) if *w == workspace && *s == cli_stamp(model))
    }

    #[test]
    fn abandon_keeps_the_completed_stamp_and_accepted_promotes_only_the_frozen_one() {
        let workspace = rd_core::WorkspaceId::new();
        let mut activity = Activity::default();
        activity.tracked = true;
        activity.completed = Some((workspace, cli_stamp("old")));
        activity.sending = Some(Delivery {
            start: Instant::now(),
            composition: Default::default(),
        });
        activity.pending = Some((workspace, cli_stamp("new")));
        activity.abandon();
        assert!(activity.pending.is_none());
        // The live start time belongs to the controller, never to the stamp.
        assert!(activity.sending.is_some());
        assert!(completed_is(&activity, workspace, "old"));
        activity.pending = Some((workspace, cli_stamp("new")));
        activity.accepted();
        assert!(activity.pending.is_none());
        assert!(completed_is(&activity, workspace, "new"));
        // A dispatch whose identity could not be frozen accepts into no stamp, so
        // its counters can never be presented as the current route.
        activity.accepted();
        assert!(activity.completed.is_none());
    }
}
