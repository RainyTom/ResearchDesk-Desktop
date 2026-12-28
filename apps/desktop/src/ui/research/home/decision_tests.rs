use super::*;
use crate::desk::PaperInfo;

#[test]
fn pending_task_and_prepared_review_outrank_new_literature() {
    let project = ProjectId::new();
    let mut panel = Panel::default();
    let mut waiting = Record::new(0, project, Goal::Notes, "Check the note".into());
    waiting.task.state = TaskState::AwaitingUser;
    let mut interrupted = Record::new(1, project, Goal::Compare, "Compare the controls".into());
    interrupted.task.state = TaskState::Interrupted;
    panel.board.records = vec![waiting, interrupted];
    panel.followup = Some(Next::Review {
        query: "Inspect the log".into(),
        sources: vec![],
    });

    assert_eq!(panel.next_move(1, 1, 2), Aim::Task(0));
    panel.board.records[0].task.state = TaskState::Completed;
    assert_eq!(panel.next_move(1, 1, 2), Aim::Result);
    panel.followup = None;
    assert_eq!(panel.next_move(1, 1, 2), Aim::Task(1));
    panel.board.records[1].task.state = TaskState::Cancelled;
    assert_eq!(panel.next_move(1, 1, 2), Aim::Updates);
}

#[test]
fn empty_or_over_budget_scope_never_becomes_a_bulk_discussion() {
    let panel = Panel::default();
    assert_eq!(panel.next_move(0, 0, 2), Aim::WarmStart);
    assert_eq!(panel.next_move(2, 0, 2), Aim::Papers);
    assert_eq!(panel.next_move(4, 3, 2), Aim::PickUpdates);
    assert_eq!(panel.next_move(4, 0, 2), Aim::PickPapers);
    assert_eq!(panel.next_move(4, 2, 2), Aim::Updates);
}

#[tokio::test]
async fn paper_decision_keeps_its_subject_and_action_when_the_trail_stacks() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("rd-decision-").tempdir()?;
    let mut cx = Desk::new(
        rd_store::Store::open(dir.path())?,
        tokio::runtime::Handle::current(),
    )?;
    let project = cx.add_project("Graph search".into());
    cx.change_project(project);
    let title = "Boundary effects in graph search";
    cx.papers.push(PaperInfo {
        id: PaperId::new(),
        title: title.into(),
        key: "boundary".into(),
        bibtex: String::new(),
        pdf: None,
        sha: None,
        report: None,
        projects: vec![project],
    });
    let mut panel = Panel::default();
    panel.reset(&cx);
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    for width in [840., 300.] {
        let frame = kit::geometry::draw(&ctx, width, vec![], |ui| panel.home(ui, &mut cx));
        let subject = frame.full_text(title);
        let action = frame.button(tr!("Discuss paper", "讨论论文"));
        let trail = frame.full_text(tr!("Research trail", "研究脉络"));
        assert!(subject.bottom() <= action.top());
        if width < 400. {
            assert!(
                trail.top() > action.bottom(),
                "trail obscures the narrow decision"
            );
        } else {
            assert!(
                trail.left() > action.right(),
                "trail is not beside the decision"
            );
        }
        assert!(!panel.chats.active.has_draft_public() && !panel.chats.active.busy());
    }
    Ok(())
}
