use crate::TranslationJob;
use rd_core::{BlockId, DeskError, Result, Revision};
use rd_platform::{CallPermit, Permit};
use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
};

/// A one-use, frozen paragraph queue. Verify each dispatch group on a blocking worker.
pub struct ApprovedBatch {
    path: PathBuf,
    sha: Revision,
    pending: VecDeque<(TranslationJob, CallPermit)>,
}

impl ApprovedBatch {
    /// Consume a permit and pair every ticket with the exact local paragraph in preview order.
    pub fn new(
        permit: Permit,
        jobs: Vec<TranslationJob>,
        path: PathBuf,
        sha: Revision,
    ) -> Result<Self> {
        let tickets = permit.into_calls()?;
        let mut seen = HashSet::with_capacity(jobs.len());
        if tickets.len() != jobs.len()
            || jobs.iter().zip(&tickets).any(|(job, ticket)| {
                &job.key.route != ticket.route()
                    || job.request.id != job.key.block
                    || !seen.insert(job.request.id)
            })
        {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "The translation approval list changed. Review it again.",
                    "翻译批准清单已变化，请重新核对"
                )
                .into(),
            ));
        }
        Ok(Self {
            path,
            sha,
            pending: jobs.into_iter().zip(tickets).collect(),
        })
    }

    /// Page at the front of the remaining queue; no new material may be enqueued after approval.
    pub fn next_page(&self) -> Option<u32> {
        self.pending.front().map(|(job, _)| job.page)
    }

    /// Number of approved passages not yet dispatched.
    pub fn remaining(&self) -> usize {
        self.pending.len()
    }

    /// Claim one passage and pin its source until the ticket is consumed or dropped.
    pub fn take_next(&mut self, priority: Option<BlockId>) -> Result<(TranslationJob, CallPermit)> {
        Ok(self.take_group(priority, 1)?.pop().expect("one approved passage"))
    }

    /// Claim at most `slots` approved pairs, promoting only a still-pending paragraph.
    /// Hash once per group; a lost source or revoked grant retires all its unsent tickets.
    pub fn take_group(
        &mut self,
        priority: Option<BlockId>,
        slots: usize,
    ) -> Result<Vec<(TranslationJob, CallPermit)>> {
        let count = slots.min(self.pending.len());
        if count == 0 {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This approval has expired or was already used.",
                    "本次批准已失效或已使用"
                )
                .into(),
            ));
        }
        let mut group = Vec::with_capacity(count);
        if let Some(id) = priority
            && let Some(i) = self.pending.iter().position(|(job, _)| job.request.id == id)
        {
            group.push(self.pending.remove(i).expect("pending passage"));
        }
        group.extend(self.pending.drain(..count - group.len()));
        if let Err(error) = CallPermit::pin_source(
            &self.path,
            self.sha,
            group.iter_mut().map(|(_, ticket)| ticket),
        ) {
            self.pending.clear();
            return Err(error);
        }
        Ok(group)
    }
}
