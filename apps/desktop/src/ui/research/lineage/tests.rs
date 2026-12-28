use super::*;
use crate::{
    desk::Intent,
    flow::research::chronicle::{Citation, Text},
    ui::kit::geometry,
};
use egui::{Context, Event, PointerButton};
use rd_core::{FileRef, LineSpan, RelPath, Revision, Source};

fn entry(id: u128, kind: Kind, title: &str, parents: &[u128]) -> Node {
    Node {
        id: Uuid::from_u128(id),
        parents: parents.iter().copied().map(Uuid::from_u128).collect(),
        related: vec![],
        text: Text {
            kind,
            title: title.into(),
            body: format!("# {title}\n\nShared paragraph\n"),
            trigger: "Review".into(),
            motivation: "Reduce variance".into(),
            outcome: Outcome::Undecided,
            reason: String::new(),
        },
        origin: None,
        citations: vec![],
        unix_seconds: 1_700_000_000,
        plan: None,
        conflict: false,
    }
}

fn history() -> Book {
    let mut book = Book::default();
    book.nodes = vec![
        entry(1, Kind::Background, "Survey", &[]),
        entry(2, Kind::Approach, "Reference", &[]),
        entry(3, Kind::Question, "Coverage", &[]),
        entry(4, Kind::Approach, "Stratify", &[2]),
        entry(5, Kind::Approach, "Bootstrap", &[2]),
    ];
    book.nodes[1].related.push(Uuid::from_u128(1));
    book.nodes[3].related.push(Uuid::from_u128(3));
    book
}

struct Screen {
    view: Lineage,
    book: Book,
    cx: Desk,
    ctx: Context,
    _dir: tempfile::TempDir,
}

impl Screen {
    fn new() -> rd_core::Result<Self> {
        let dir = tempfile::Builder::new().prefix("rd-graph-").tempdir()?;
        let mut cx = Desk::new(rd_store::Store::open(dir.path())?, tokio::runtime::Handle::current())?;
        cx.queue.clear();
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        Ok(Self { view: Lineage::default(), book: history(), cx, ctx, _dir: dir })
    }

    fn frame(&mut self, events: Vec<Event>) -> (geometry::Scene, Option<Action>) {
        let mut action = None;
        let scene = geometry::draw(&self.ctx, 1250., events, |ui| {
            if let Some(next) = self.view.show(ui, &mut self.cx, &self.book) {
                assert!(action.replace(next).is_none());
            }
        });
        (scene, action)
    }

    fn click(&mut self, text: &str) -> Option<Action> {
        let pos = self.frame(vec![]).0.full_text(text).center();
        let click = |pressed| vec![
            Event::PointerMoved(pos),
            Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: egui::Modifiers::NONE },
        ];
        assert!(self.frame(click(true)).1.is_none());
        self.frame(click(false)).1
    }
}

#[tokio::test]
async fn empty_timeline_only_returns_to_chat_on_request_and_then_shows_the_first_record() -> rd_core::Result<()> {
    let mut screen = Screen::new()?;
    screen.book = Book::default();
    screen.frame(vec![]);
    assert!(screen.cx.queue.is_empty());
    assert!(screen.click(tr!("Continue in chat", "回到对话")).is_none());
    assert!(matches!(screen.cx.queue.pop_front(), Some(Intent::OpenAgentChat)));
    assert!(screen.cx.queue.is_empty());
    screen.book.nodes.push(entry(7, Kind::Question, "Coverage", &[]));
    assert_eq!(
        screen.click(tr!("Continue from here", "从这里继续")),
        Some(Action::Continue(Uuid::from_u128(7)))
    );
    Ok(())
}
#[tokio::test]
async fn filters_remember_the_picked_branch_and_merge_only_distinct_tips() -> rd_core::Result<()> {
    let mut screen = Screen::new()?;
    screen.click(Kind::Approach.label());
    screen.click("Stratify");
    screen.click(Kind::Background.label());
    assert_eq!(screen.click(tr!("Branch", "新建分支")), Some(Action::Branch(Uuid::from_u128(1))));
    screen.click(Kind::Approach.label());
    assert_eq!(screen.click(tr!("Continue from here", "从这里继续")), Some(Action::Continue(Uuid::from_u128(4))));
    screen.click(tr!("Merge…", "合并分支…"));
    assert_eq!(screen.click("#5 · Bootstrap"), Some(Action::Merge(Uuid::from_u128(4), Uuid::from_u128(5))));
    screen.click("Reference");
    assert!(screen.frame(vec![]).0.buttons(tr!("Merge…", "合并分支…")).is_empty());
    Ok(())
}

#[tokio::test]
async fn related_jump_reveals_another_kind_and_source_keeps_its_exact_span() -> rd_core::Result<()> {
    let mut screen = Screen::new()?;
    let file = FileRef { root: screen.cx.vault_id, path: RelPath::new("study.md")? };
    let sha = Revision::of(b"archived");
    let lines = LineSpan { start: 9, end: 13 };
    screen.book.nodes[2].citations.push(Citation {
        token: "S1".into(),
        source: Source::Text { file: file.clone(), sha, lines },
    });
    screen.click(Kind::Approach.label());
    screen.view.focus(Uuid::from_u128(4));
    screen.click(tr!("Links", "关联与出处"));
    screen.click("#3 · Coverage");
    assert_eq!(screen.click(tr!("Branch", "新建分支")), Some(Action::Branch(Uuid::from_u128(3))));
    screen.click(tr!("Links", "关联与出处"));
    assert!(screen.click(tr!("study.md · Lines 9–13", "study.md · 第 9–13 行")).is_none());
    assert!(matches!(screen.cx.queue.pop_front(), Some(Intent::JumpText {
        file: actual, sha: version, lines: span,
    }) if actual == file && version == sha && span == lines));
    assert!(screen.cx.queue.is_empty());
    Ok(())
}

#[tokio::test]
async fn failed_ai_solution_keeps_exact_jump_targets_but_is_not_adoptable() -> rd_core::Result<()> {
    let mut screen = Screen::new()?;
    let tip = &mut screen.book.nodes[4];
    tip.origin = Some(crate::flow::research::chronicle::Origin {
        thread: rd_core::TaskId::new(),
        turn: rd_core::TaskId::new(),
        model: "Review model".into(),
    });
    tip.plan = Some(Uuid::from_u128(80));
    tip.text.outcome = Outcome::Failed;
    tip.text.reason = "Sampling bias".into();
    screen.view.focus(Uuid::from_u128(5));
    let scene = screen.frame(vec![]).0;
    scene.full_text("Sampling bias");
    assert!(scene.buttons(tr!("Adopt", "采用此版")).is_empty());
    screen.click(tr!("Links", "关联与出处"));
    assert_eq!(screen.click(tr!("Original conversation", "回到原对话")), Some(Action::Conversation(Uuid::from_u128(5))));
    assert_eq!(screen.click(tr!("Linked solution", "查看关联方案")), Some(Action::Plan(Uuid::from_u128(5))));
    Ok(())
}

#[tokio::test]
async fn merge_compares_each_parent_and_highlights_only_its_predecessors() -> rd_core::Result<()> {
    let mut screen = Screen::new()?;
    screen.book.nodes.push(entry(6, Kind::Approach, "Joint", &[4, 5]));
    screen.view.focus(Uuid::from_u128(6));
    screen.click(tr!("Changes", "版本差异"));
    screen.frame(vec![]).0.full_text("# Stratify");
    screen.click(tr!("Parent #5", "父版本 #5"));
    let scene = screen.frame(vec![]).0;
    scene.full_text("# Bootstrap");
    scene.full_text("# Joint");
    screen.view.focus(Uuid::from_u128(5));
    screen.frame(vec![]);
    let graph = screen.view.projection.as_ref().unwrap();
    assert_eq!(graph.path, [true, true, false, false, true, false]);
    assert!(graph.active_edge(0, 1));
    assert!(graph.active_edge(1, 4));
    assert!(!graph.active_edge(1, 3), "sibling branch");
    assert!(!graph.active_edge(4, 5), "later merge");
    Ok(())
}

#[tokio::test]
async fn failed_tip_offers_caution_not_continuation_and_current_work_links_to_it() -> rd_core::Result<()> {
    let mut screen = Screen::new()?;
    let tip = &mut screen.book.nodes[4];
    tip.text.outcome = Outcome::Failed;
    tip.text.reason = "Overshot memory".into();
    screen.view.focus(Uuid::from_u128(5));
    let scene = screen.frame(vec![]).0;
    scene.full_text("Overshot memory");
    assert_eq!(scene.buttons(tr!("Use as caution", "作为失败参照")).len(), 1);
    assert!(scene.buttons(tr!("Continue from here", "从这里继续")).is_empty());
    assert!(scene.buttons(tr!("Branch", "新建分支")).is_empty());
    assert!(scene.buttons(tr!("Adopt", "采用此版")).is_empty());
    assert!(scene.buttons(tr!("Merge…", "合并分支…")).is_empty());
    assert_eq!(
        screen.click(tr!("Use as caution", "作为失败参照")),
        Some(Action::Caution(Uuid::from_u128(5)))
    );
    // The current sibling stays put, links to the failed offshoot and cannot merge it.
    screen.click("Stratify");
    let scene = screen.frame(vec![]).0;
    assert!(scene.buttons(tr!("Continue from here", "从这里继续")).len() == 1);
    assert!(scene.buttons(tr!("Merge…", "合并分支…")).is_empty());
    scene.full_text(tr!(
        "Failed branches kept as cautions, not on the current path:",
        "失败分支保留为参照，不在当前路径上："
    ));
    scene.full_text(&format!(
        "#5 · {} · {}",
        Kind::Approach.label(),
        tr!("Failed branch", "失败分支")
    ));
    assert!(screen.click("#5 · Bootstrap").is_none());
    let scene = screen.frame(vec![]).0;
    scene.full_text("Bootstrap");
    assert_eq!(scene.buttons(tr!("Use as caution", "作为失败参照")).len(), 1);
    Ok(())
}
