//! Only the final metric row of the assessed current run and its actual parent can cross
//! this boundary. A transient mechanical check is not a saved human verification.
use super::{tr, Desk, Evidence, EvidenceId, Issue, Iteration, Next, Run, RunId};
use crate::flow::lab::verify_run;
use rd_core::{trf, Source};
use tokio::sync::oneshot::{self, error::TryRecvError};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Inspect,
    Review,
    Write,
}

pub(super) struct Check {
    latest: RunId,
    purpose: Purpose,
    cancel: CancellationToken,
    rx: oneshot::Receiver<Option<Vec<Evidence>>>,
}

impl Check {
    pub(super) fn cancel(&self) {
        self.cancel.cancel();
    }

    // Keep the slot until a cancelled hash read exits, even across pause/resume.
    pub(super) fn drained(&mut self) -> bool {
        self.cancel.is_cancelled() && !matches!(self.rx.try_recv(), Err(TryRecvError::Empty))
    }
}

fn final_source(run: &Run) -> Option<&Source> {
    let row = run.observations.iter().max_by_key(|point| point.step)?;
    let Source::Run {
        id, stream, sha, ..
    } = &row.source
    else {
        return None;
    };
    (*id == run.id && run.digest(stream) == Some(*sha)).then_some(&row.source)
}

fn saved<'a>(cx: &'a Desk, id: EvidenceId, source: &Source) -> Option<&'a Evidence> {
    cx.evidence
        .iter()
        .find(|item| item.id == id && item.verified && &item.source == source)
}

impl Iteration {
    // The paired-seed assessment can span sibling experiment IDs. Do not pass a
    // different seed as the direct parent of the row currently shown.
    pub(super) fn final_sources(&self) -> [Option<Source>; 2] {
        let Some(current) = self.latest() else {
            return [None, None];
        };
        let parent = self
            .assessment
            .as_ref()
            .and_then(|a| a.parent)
            .and_then(|id| self.run(id))
            .filter(|r| r.experiment.protocol.seed == current.experiment.protocol.seed);
        [
            parent.and_then(final_source).cloned(),
            final_source(current).cloned(),
        ]
    }

    pub(super) fn rows(&self) -> [Option<&Source>; 2] {
        self.final_rows.each_ref().map(Option::as_ref)
    }

    pub(super) fn start(&mut self, cx: &Desk, ctx: &egui::Context, purpose: Purpose) {
        if self.check.is_some() || !self.bound(cx) || !self.eligible() {
            return;
        }
        if !self.measured()
            && purpose != Purpose::Inspect
            && !(purpose == Purpose::Review && self.armed())
        {
            return;
        }
        let Some(assessment) = self.assessment.as_ref() else {
            return;
        };
        let latest = assessment.latest;
        if purpose == Purpose::Review && self.reviewed.contains(&latest) {
            return;
        }
        let mut requests = Vec::new();
        for (index, source) in self.final_rows.iter().enumerate() {
            if index == 0 && assessment.parent.is_none() {
                continue;
            }
            let Some(source) = source
                .as_ref()
                .filter(|row| assessment.sources.contains(row))
            else {
                self.issue = Some(Issue::Log);
                self.follow = None;
                return;
            };
            if purpose == Purpose::Inspect
                || (purpose == Purpose::Write && self.selected[index].is_none())
            {
                continue;
            }
            let selected = if purpose == Purpose::Write {
                let Some(item) = self.selected[index].and_then(|id| saved(cx, id, source)) else {
                    self.issue = Some(Issue::Log);
                    return;
                };
                Some(item.id)
            } else {
                None
            };
            requests.push((source.clone(), selected));
        }
        if purpose != Purpose::Inspect && requests.is_empty() {
            return;
        }
        let sources = assessment.sources.clone();
        let store = cx.store.clone();
        let key = cx.key();
        self.acknowledged = false;
        let (tx, rx) = oneshot::channel();
        let cancel = CancellationToken::new();
        self.check = Some(Check {
            latest,
            purpose,
            rx,
            cancel: cancel.clone(),
        });
        self.issue = None;
        let ctx = ctx.clone();
        cx.runtime.spawn_blocking(move || {
            // Verify the entire denominator, not just the last seed. Only keep the
            // requested excerpts, in parent/current order regardless of arm order.
            let result = (|| {
                let mut rows = [None, None];
                for source in sources {
                    if cancel.is_cancelled() || tx.is_closed() {
                        return None;
                    }
                    let excerpt = verify_run(&store, &key, &source).ok()?;
                    if excerpt.trim().is_empty() {
                        return None;
                    }
                    if let Some(index) = requests.iter().position(|(row, _)| row == &source) {
                        rows[index] = Some(Evidence {
                            id: requests[index].1.unwrap_or_else(EvidenceId::new),
                            source,
                            excerpt,
                            verified: true,
                        });
                    }
                }
                rows.into_iter()
                    .take(requests.len())
                    .collect::<Option<Vec<_>>>()
            })();
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn finish(&mut self, cx: &Desk) -> Option<Next> {
        let check = self.check.as_mut()?;
        let result = match check.rx.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Closed) => None,
            Ok(result) => result,
        };
        let check = self.check.take()?;
        if check.cancel.is_cancelled()
            || !self.bound(cx)
            || !self.eligible()
            || self.assessment.as_ref()?.latest != check.latest
        {
            return None;
        }
        self.follow = None;
        let Some(sources) = result else {
            self.issue = Some(Issue::Log);
            return None;
        };
        self.acknowledged = true;
        if check.purpose == Purpose::Inspect {
            return None;
        }
        if check.purpose == Purpose::Write {
            // Compare complete records, including the excerpt, after the worker returns.
            // Never replace a changed selection with a freshly generated evidence ID.
            if sources.iter().any(|item| {
                !self.selected.contains(&Some(item.id))
                    || saved(cx, item.id, &item.source) != Some(item)
            }) {
                self.issue = Some(Issue::Log);
                return None;
            }
            return Some(Next::Write(sources));
        }
        if !self.reviewed.insert(check.latest) {
            return None;
        }
        let query = if sources.len() == 2 {
            tr!(
                "Review only the selected final rows (parent, then candidate). Check comparability first. Separate observations from hypotheses; do not infer a group result from a pair. Suggest one controlled next test and when to revert.",
                "只复盘所选的两条最终指标行（先父实验、后候选）。先核对可比条件，区分观察和推断，不从一对记录推断整组结果。建议一个单变量实验及回退判据。"
            )
        } else {
            tr!(
                "Review only the selected final row. Identify what is missing for a controlled comparison and propose one test with a falsifiable criterion. Do not claim a gain.",
                "只复盘所选的最终指标行。指出做对照还缺什么，建议一个实验和可证伪判据，不宣称提升。"
            )
        };
        Some(Next::Review {
            query: query.into(),
            sources,
        })
    }
}

pub(super) fn label(source: &Source, parent: bool) -> String {
    let role = if parent {
        tr!("Parent", "父实验")
    } else {
        tr!("Current", "本次")
    };
    let Source::Run { lines, .. } = source else {
        return role.to_owned();
    };
    trf!(
        "{role} · lines {}–{}",
        "{role} · 第 {}–{} 行",
        lines.start,
        lines.end
    )
}
