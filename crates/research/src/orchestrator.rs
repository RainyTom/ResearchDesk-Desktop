//! A turn is a finite state machine. Neither events nor persisted tasks are capabilities.
use rd_core::{DeskError, ProjectId, Purpose, Result, TaskId};
use serde::{Deserialize, Serialize};

/// Purpose of one user-initiated research turn.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Goal {
    #[default]
    Ask,
    Compare,
    Notes,
    /// Retained for saved tasks and their traces.
    Hypothesis,
    Code,
    Analyse,
    Writing,
    /// Explore a design change or diagnose missing measurements.
    Improve,
}

impl Goal {
    /// Resolve the model role, never the provider, for this type of work.
    pub fn purpose(self) -> Purpose {
        match self {
            Self::Notes | Self::Ask => Purpose::Notes,
            Self::Code => Purpose::Code,
            Self::Writing => Purpose::Writing,
            Self::Compare | Self::Improve | Self::Hypothesis | Self::Analyse => Purpose::Research,
        }
    }

    /// Display label used by the selector, timeline and prompt.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "问选段",
            Self::Compare => "比较文献",
            Self::Notes => "生成笔记",
            Self::Improve => rd_core::tr!("Improve design", "优化方案"),
            Self::Hypothesis => "提出假设",
            Self::Code => "复现与改代码",
            Self::Analyse => "分析运行",
            Self::Writing => "撰写章节",
        }
    }
}

/// Visible state, independent of the currently displayed page.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum TaskState {
    Ready,
    Working,
    AwaitingUser,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

/// Last checkpoint of a turn. Checkpoints hold no tokens or permits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Stage {
    Collect,
    Disclosure,
    Inference,
    Proposal,
    Change,
    Saving,
    Lab,
    End,
}

/// Explicit inputs to the reducer. Only the desktop supplies approval and execution events.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ResearchEvent {
    Collect,
    Prepared,
    Approve,
    Reject,
    Response { proposed: bool },
    ReviewChange,
    Saved,
    HandedOff,
    Run { success: bool, verified: bool },
    Finish,
    Cancel,
    Failed,
    Interrupted,
    Resume,
}

/// Persistable transition, including the goal after a verified lab handoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NextStep {
    pub goal: Goal,
    pub stage: Stage,
    pub state: TaskState,
}

/// An ordered per-project trail; a new experiment after analysis requires a fresh task.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResearchTask {
    pub id: TaskId,
    pub project_id: ProjectId,
    pub goal: Goal,
    pub state: TaskState,
    pub stage: Stage,
    pub trace: Vec<NextStep>,
}

impl ResearchTask {
    /// Start a local turn. This never grants permission to send, write or run.
    pub fn new(project_id: ProjectId, goal: Goal) -> Self {
        Self {
            id: TaskId::new(),
            project_id,
            goal,
            state: TaskState::Ready,
            stage: Stage::Collect,
            trace: Vec::new(),
        }
    }

    /// Append only valid transitions, leaving a rejected transition wholly unapplied.
    pub fn apply(&mut self, event: ResearchEvent) -> Result<()> {
        let step = advance(self, event)?;
        self.goal = step.goal;
        self.stage = step.stage;
        self.state = step.state;
        self.trace.push(step);
        Ok(())
    }
}

/// Reduce a single input without I/O. An interrupted request always resumes before disclosure.
pub fn advance(task: &ResearchTask, event: ResearchEvent) -> Result<NextStep> {
    use ResearchEvent as E;
    use Stage as S;
    use TaskState as T;
    let mut goal = task.goal;
    let (stage, state) = match (task.stage, task.state, event) {
        (S::Collect, T::Ready, E::Collect) => (S::Collect, T::Working),
        (S::Collect, T::Ready | T::Working, E::Prepared) => (S::Disclosure, T::AwaitingUser),
        (S::Disclosure, T::AwaitingUser, E::Approve) => (S::Inference, T::Working),
        (S::Inference, T::Working, E::Response { proposed: true }) => {
            (S::Proposal, T::AwaitingUser)
        }
        (S::Inference, T::Working, E::Response { proposed: false }) => (S::End, T::Completed),
        (S::Proposal, T::AwaitingUser, E::Finish) => (S::End, T::Completed),
        (S::Proposal, T::AwaitingUser, E::HandedOff) if goal != Goal::Analyse => {
            (S::Lab, T::AwaitingUser)
        }
        (S::Lab, T::AwaitingUser, E::Run { success: false, .. }) => (S::Lab, T::Failed),
        (
            S::Lab,
            T::AwaitingUser,
            E::Run {
                success: true,
                verified: true,
            },
        ) => {
            goal = Goal::Analyse;
            (S::Collect, T::Ready)
        }
        (S::Collect, T::Ready, E::ReviewChange)
        | (S::Proposal, T::AwaitingUser, E::ReviewChange) => (S::Change, T::AwaitingUser),
        (S::Change, T::AwaitingUser, E::Approve) => (S::Saving, T::Working),
        (S::Saving, T::Working, E::Saved) => (S::End, T::Completed),
        (_, T::AwaitingUser, E::Reject)
        | (_, T::Ready | T::Working | T::AwaitingUser, E::Cancel) => (task.stage, T::Cancelled),
        (_, T::Ready | T::Working | T::AwaitingUser, E::Failed) => (task.stage, T::Failed),
        (_, T::Ready | T::Working | T::AwaitingUser, E::Interrupted) => {
            (task.stage, T::Interrupted)
        }
        (S::Lab, T::Failed | T::Cancelled | T::Interrupted, E::Resume) => (S::Lab, T::AwaitingUser),
        (_, T::Failed | T::Cancelled | T::Interrupted, E::Resume) => (S::Collect, T::Ready),
        _ => {
            return Err(DeskError::Denied(
                rd_core::tr!(
                    "This step has ended or is not ready. Restart from a checkpoint.",
                    "步骤已结束或尚未就绪，请从检查点重新开始"
                )
                .into(),
            ));
        }
    };
    Ok(NextStep { goal, stage, state })
}
