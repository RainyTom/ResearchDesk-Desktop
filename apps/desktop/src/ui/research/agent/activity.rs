use super::*;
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
    pub collecting: Option<Instant>,
    // Identity of the in-flight dispatch and of the last accepted reply, frozen
    // with its workspace and project scope. Stored history turns are never
    // rewritten when the selected route later changes.
    tracked: bool,
    pending: Option<(rd_core::WorkspaceId, rd_core::ProjectId, RouteStamp)>,
    completed: Option<(rd_core::WorkspaceId, rd_core::ProjectId, RouteStamp)>,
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
        self.pending = crate::ui::conversation::selector::freeze_stamp(cx, route, false)
            .map(|stamp| (cx.workspace_id, cx.project_id, stamp));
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
            Some((workspace, project, stamp))
                if *workspace == cx.workspace_id && *project == cx.project_id =>
            {
                crate::ui::conversation::selector::stamp_current(cx, route, false, stamp)
            }
            _ => false,
        }
    }
}

pub(super) struct Delivery {
    pub start: Instant,
    pub model: String,
    pub composition: ContextParts,
    pub sources: usize,
    pub private: bool,
}

impl Threads {
    pub(in crate::ui::research) fn pulse(
        &mut self,
        ui: &mut Ui,
        cx: &mut Desk,
        branches: &[(String, String)],
    ) {
        let chat = &mut self.active;
        if chat.binding != Some((cx.workspace_id, cx.project_id)) {
            return;
        }
        let background = if self.background_work {
            self.recent
                .iter()
                .filter(|c| c.worker.is_some() || c.activity.team.live())
                .count()
        } else {
            0
        };
        let mut data = Status {
            key: chat.thread,
            label: Cow::Borrowed(""),
            phase: Phase::Idle,
            metrics: None,
            preview: None,
            started: None,
            sources: 0,
            turns: chat.history.len(),
            background,
        };
        if let Some(pending) = &chat.pending {
            let p = &pending.preview;
            data.phase = Phase::Review;
            data.label = Cow::Borrowed(&p.label);
            if !p.private_meter {
                data.preview = Some(p.composition);
                data.sources = p.context().items.len();
            }
        } else if let Some(job) = &chat.activity.sending {
            data.phase = Phase::Running;
            data.started = Some(job.start);
            data.label = Cow::Borrowed(&job.model);
            if !job.private {
                data.preview = Some(job.composition);
                data.sources = job.sources;
            }
        } else if chat.worker.is_some() {
            data.phase = Phase::Collecting;
            data.started = chat.activity.collecting;
        } else if !chat.error.is_empty() {
            data.phase = Phase::Failed;
        } else if let Some(turn) = chat.history.last() {
            if turn.private.is_some() {
                data.phase = Phase::Private;
                data.label = Cow::Borrowed(&turn.label);
            } else if chat.activity.completed_current(cx, &chat.route) {
                // The stored turn is never rewritten; its counters are only
                // presented as current while the frozen route is still selected.
                data.phase = Phase::Completed;
                data.metrics = turn.details.metrics();
                data.sources = turn.context.items.len();
                data.label = Cow::Borrowed(&turn.label);
            }
        }
        if data.label.is_empty() {
            data.label =
                crate::ui::conversation::selector::status_label(cx, &chat.route, false).into();
        }
        if let Some(i) = pulse::show(ui, cx, data, &mut chat.activity.team, branches) {
            chat.jump = Some(i);
        }
    }
}

impl Chat {
    pub(super) fn request_peers(&mut self, ctx: &egui::Context, cx: &Desk) {
        let Some(last) = self.history.last() else {
            return;
        };
        let i = self.history.len() - 1;
        if last.private.is_some() || !self.turns.get(&i).is_some_and(|mark| mark.portable) {
            return;
        }
        self.activity.team.requested(
            ctx,
            cx,
            Subject {
                turn: i,
                question: &last.context.query,
                answer: &last.answer,
                project: true,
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

    fn completed_is(
        activity: &Activity,
        workspace: rd_core::WorkspaceId,
        project: rd_core::ProjectId,
        model: &str,
    ) -> bool {
        matches!(&activity.completed, Some((w, p, s)) if *w == workspace && *p == project && *s == cli_stamp(model))
    }

    #[test]
    fn abandon_keeps_the_completed_stamp_and_accepted_promotes_only_the_frozen_one() {
        let workspace = rd_core::WorkspaceId::new();
        let project = rd_core::ProjectId::new();
        let mut activity = Activity::default();
        activity.tracked = true;
        activity.completed = Some((workspace, project, cli_stamp("old")));
        activity.sending = Some(Delivery {
            start: Instant::now(),
            model: "new".into(),
            composition: Default::default(),
            sources: 0,
            private: false,
        });
        activity.pending = Some((workspace, project, cli_stamp("new")));
        activity.abandon();
        assert!(activity.pending.is_none());
        // The live start time belongs to the controller, never to the stamp.
        assert!(activity.sending.is_some());
        assert!(completed_is(&activity, workspace, project, "old"));
        activity.pending = Some((workspace, project, cli_stamp("new")));
        activity.accepted();
        assert!(activity.pending.is_none());
        assert!(completed_is(&activity, workspace, project, "new"));
        // A dispatch whose identity could not be frozen accepts into no stamp, so
        // its counters can never be presented as the current route.
        activity.accepted();
        assert!(activity.completed.is_none());
    }
}
