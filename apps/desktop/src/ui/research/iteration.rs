//! A session-only handoff. Following a result can prepare one review, never send it.
mod logs;
#[cfg(all(test, windows))]
mod tests;
mod view;

use crate::{
    desk::Desk,
    flow::research::trials::{Assessment, Verdict, assess},
};
use logs::{Check, Purpose};
use rd_core::{Evidence, EvidenceId, ExperimentId, Language, ProjectId, RunId, WorkspaceId, tr};
use rd_lab::{Run, RunStatus};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) enum Next {
    Review {
        query: String,
        sources: Vec<Evidence>,
    },
    Improve {
        parent: RunId,
        objective: String,
    },
    View(RunId),
    Write(Vec<Evidence>),
}

type Progress = (usize, usize, bool);

struct Follow {
    ctx: egui::Context,
    paused: bool,
    since: u128,
    previous: Option<RunId>,
    target: Option<Target>,
}

// Only one seed is enqueued at a time. Count the original arm plus its outstanding
// seeds so cancelling a paused series cannot turn its partial result into a review.
struct Target {
    anchor: RunId,
    experiment: ExperimentId,
    expected: usize,
    series: bool,
}

#[derive(Default)]
pub(super) struct Iteration {
    binding: Option<(WorkspaceId, ProjectId)>,
    language: Language,
    history: Vec<Arc<Run>>,
    assessment: Option<Assessment>,
    acknowledged: bool,
    final_rows: [Option<rd_core::Source>; 2],
    progress: Option<Progress>,
    follow: Option<Follow>,
    check: Option<Check>,
    reviewed: HashSet<RunId>,
    // Parent, then current. Never implicitly select even a previously verified row.
    selected: [Option<EvidenceId>; 2],
    issue: Option<Issue>,
}

#[derive(Clone, Copy)]
enum Issue {
    Stopped,
    Replaced,
    Incomplete,
    Log,
}

fn active(run: &Run) -> bool {
    matches!(run.status, RunStatus::Queued | RunStatus::Running)
}

impl Iteration {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, cx: &mut Desk) -> Option<Next> {
        let latest = self.assessment.as_ref().map(|a| a.latest);
        ui.push_id(("experiment-handoff", self.binding, latest), |ui| {
            self.panel(ui, cx)
        })
        .inner
    }
    fn bound(&self, cx: &Desk) -> bool {
        self.binding == Some((cx.workspace_id, cx.project_id)) && cx.has_project()
    }

    /// True invalidates any draft queued by the host against a previous run set.
    pub(super) fn observe(
        &mut self,
        cx: &Desk,
        runs: &[Arc<Run>],
        progress: Option<Progress>,
    ) -> bool {
        if !cx.has_project() {
            let changed = self.binding.is_some();
            *self = Self::default();
            return changed;
        }
        let binding = (cx.workspace_id, cx.project_id);
        let rebound = self.binding != Some(binding);
        if rebound {
            *self = Self {
                binding: Some(binding),
                ..Self::default()
            };
        }
        if self.check.as_mut().is_some_and(Check::drained) {
            self.check = None;
        }
        let local = runs
            .iter()
            .filter(|r| r.experiment.project_id == cx.project_id && r.linked.is_none());
        // Lab publishes Arc replacements for transitions. Retaining the old Arcs also
        // prevents address reuse from hiding a changed snapshot or a terminal status.
        let changed = !self
            .history
            .iter()
            .map(Arc::as_ptr)
            .eq(local.clone().map(Arc::as_ptr));
        let language = Language::current();
        let replaced = rebound || changed || self.progress != progress;
        if !replaced && language == self.language {
            return false;
        }
        if replaced {
            self.acknowledged = false;
            self.selected = [None; 2];
            self.issue = None;
            if self.check.is_some() {
                self.stop();
                self.issue = Some(Issue::Replaced);
            }
            if changed {
                self.history.clear();
                self.history.extend(local.cloned());
            }
        }
        if changed || language != self.language {
            self.assessment = assess(cx.project_id, &self.history);
            self.final_rows = self.final_sources();
            self.language = language;
        }
        self.progress = progress;
        self.track();
        replaced
    }

    fn run(&self, id: RunId) -> Option<&Run> {
        self.history.iter().find(|r| r.id == id).map(Arc::as_ref)
    }

    pub(super) fn latest(&self) -> Option<&Run> {
        self.run(self.assessment.as_ref()?.latest)
    }

    pub(super) fn blocked_result(&self) -> bool {
        self.progress.is_none()
            && self.assessment.as_ref().is_some_and(|a| {
                a.kind == Verdict::Failed
                    || matches!(self.issue, Some(Issue::Log | Issue::Incomplete))
            })
    }

    fn arm_size(&self, id: ExperimentId) -> usize {
        self.history
            .iter()
            .filter(|r| r.experiment.id == id)
            .count()
    }

    fn target(&self, run: &Run) -> Target {
        let outstanding = self.progress.map_or(0, |(done, total, _)| {
            total.saturating_sub(done + usize::from(active(run)))
        });
        Target {
            anchor: run.id,
            experiment: run.experiment.id,
            expected: self.arm_size(run.experiment.id) + outstanding,
            series: self.progress.is_some(),
        }
    }

    fn follow_once(&mut self, ctx: &egui::Context) {
        let latest = self.latest();
        self.follow = Some(Follow {
            ctx: ctx.clone(),
            paused: false,
            since: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            previous: latest.map(|r| r.id),
            target: latest
                .filter(|r| active(r) || self.progress.is_some())
                .map(|r| self.target(r)),
        });
    }

    // Latch on observation, even while paused or while the assistant is elsewhere.
    // A late poll must not silently switch its target to a newer, unrelated run.
    fn track(&mut self) {
        let Some(mut follow) = self.follow.take() else {
            return;
        };
        let Some(run) = self.latest() else {
            if follow.target.is_none() {
                self.follow = Some(follow);
            } else {
                self.issue = Some(Issue::Replaced);
            }
            return;
        };
        if follow.target.is_none()
            && Some(run.id) != follow.previous
            && (active(run) || u128::from(run.created_ms) >= follow.since)
        {
            follow.target = Some(self.target(run));
        }
        if let Some(target) = &follow.target {
            let size = self.arm_size(target.experiment);
            if target.experiment != run.experiment.id
                || self.run(target.anchor).is_none()
                || (!target.series && run.id != target.anchor)
                || size > target.expected
                || self.reviewed.contains(&run.id)
            {
                self.issue = Some(Issue::Replaced);
                return;
            }
            if self.progress.is_none() && !active(run) && size < target.expected {
                self.issue = Some(Issue::Incomplete);
                return;
            }
        }
        self.follow = Some(follow);
    }

    pub(super) fn armed(&self) -> bool {
        self.follow.as_ref().is_some_and(|f| !f.paused)
    }

    pub(super) fn pause(&mut self) {
        if let Some(follow) = &mut self.follow {
            follow.paused = true;
            if let Some(check) = &self.check {
                check.cancel();
            }
        }
    }

    fn resume(&mut self) {
        if let Some(follow) = &mut self.follow {
            follow.paused = false;
            follow.ctx.request_repaint();
        }
    }

    fn stop(&mut self) {
        self.follow = None;
        if let Some(check) = &self.check {
            check.cancel();
            self.issue = Some(Issue::Stopped);
        }
    }

    pub(super) fn pending(&mut self, cx: &Desk) -> Option<Next> {
        if !self.bound(cx) {
            *self = Self::default();
            return None;
        }
        let follow = self.follow.as_ref()?;
        if follow.paused || follow.target.is_none() || self.progress.is_some() {
            return None;
        }
        let assessment = self.assessment.as_ref()?;
        if assessment.kind == Verdict::Running {
            return None;
        }
        if !self.eligible() || self.reviewed.contains(&assessment.latest) {
            self.stop();
            return None;
        }
        if self.check.is_none() {
            let ctx = follow.ctx.clone();
            self.start(cx, &ctx, Purpose::Review);
        }
        self.finish(cx)
    }

    fn measured(&self) -> bool {
        self.acknowledged && self.eligible() && !matches!(self.issue, Some(Issue::Log))
    }

    fn eligible(&self) -> bool {
        self.progress.is_none()
            && !matches!(self.issue, Some(Issue::Incomplete))
            && self.assessment.as_ref().is_some_and(|a| {
                matches!(
                    a.kind,
                    Verdict::Reference
                        | Verdict::Improved
                        | Verdict::Regressed
                        | Verdict::Unchanged
                )
            })
    }

    fn origin(&self, rollback: bool) -> Option<RunId> {
        let assessment = self.assessment.as_ref()?;
        if !self.measured() || assessment.external {
            return None;
        }
        if !rollback {
            return Some(assessment.latest);
        }
        let parent = self.run(assessment.parent?)?;
        let current = self.latest()?;
        (parent.status == RunStatus::Succeeded
            && parent.exit_code == Some(0)
            && parent.drift.is_empty()
            && parent.paper_origin.is_none()
            && parent.experiment.root_id == current.experiment.root_id
            && parent.experiment.source_manifest.selection.root
                == current.experiment.source_manifest.selection.root)
            .then_some(parent.id)
    }

    fn branch(&self, rollback: bool) -> Option<Next> {
        let parent = self.origin(rollback)?;
        let objective = if rollback {
            tr!(
                "Return to the parent's protocol and test a different single change.",
                "回到父实验的协议，换一个单变量改动进行验证。"
            )
        } else {
            tr!(
                "Keep the evaluation protocol fixed and test one change against this run.",
                "保持评测协议不变，只改一个变量，与本次运行对照。"
            )
        };
        Some(Next::Improve {
            parent,
            objective: objective.into(),
        })
    }
}
