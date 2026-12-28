use std::{fmt::Debug, str::FromStr};

use rd_core::{Document, FileRef, ProjectId, RelPath, Revision, RootId, TaskId, WorkspaceId};
use research_desk::ui::{
    approval::save_preview,
    diff::LineReview,
    editor::{CloseOutcome, EditorBuffer, EditorTabs},
    shell::{SessionSelector, Shell},
};

fn id<T: FromStr>(n: u16) -> T
where
    T::Err: Debug,
{
    format!("00000000-0000-4000-8000-{n:012x}").parse().unwrap()
}

fn doc(name: &str, text: &str) -> Document {
    Document {
        file: FileRef {
            root: id::<RootId>(1),
            path: RelPath::new(name).unwrap(),
        },
        text: text.to_owned(),
        revision: Some(Revision::of(text.as_bytes())),
        bom: false,
        crlf: false,
    }
}

#[test]
fn replacing_a_backwards_chinese_selection_preserves_surrounding_scalars() {
    let mut editor = EditorBuffer::new(doc("方法.md", "甲𠀀原文乙\n下一行"));
    editor.select_chars(4, 2);
    assert_eq!(editor.selection(), "原文");
    editor.insert("译句");
    editor.insert("！");
    assert_eq!(editor.text, "甲𠀀译句！乙\n下一行");
    assert!(editor.dirty);
    assert_eq!(editor.document.text, "甲𠀀原文乙\n下一行");
    editor.goto_line(2);
    editor.insert("[@ref] ");
    assert_eq!(editor.text, "甲𠀀译句！乙\n[@ref] 下一行");
}

#[test]
fn cursor_round_trip_after_restart_preserves_the_anchor_direction() {
    let saved = doc("章.md", "一二三\n四五");
    let mut first = EditorBuffer::new(saved.clone());
    first.select_chars(5, 2);
    let (anchor, head) = first.cursor();
    let mut reopened = EditorBuffer::new(saved);
    reopened.select_chars(anchor, head);
    assert_eq!(reopened.cursor(), (5, 2));
    assert_eq!(reopened.selection(), "三\n四");
    reopened.insert("三\n四");
    assert!(!reopened.dirty);
}

#[test]
fn binary_text_cannot_be_turned_into_an_editable_lossy_draft() {
    assert!(research_desk::ui::editor::read_only_reason(b"\xff\xfe").is_some());
    let mut binary = EditorBuffer::new(doc("表.dat", "A\0B"));
    binary.select_chars(0, 3);
    binary.insert("C");
    assert_eq!(binary.text, "A\0B");
    assert!(!binary.dirty);
}

#[test]
fn find_wraps_and_replaces_only_the_matched_occurrence() {
    let mut editor = EditorBuffer::new(doc("检索.md", "向量：甲\n𠀀向量：乙"));
    editor.goto_line(2);
    assert!(editor.find_next("向量"));
    editor.insert("索引");
    assert_eq!(editor.text, "向量：甲\n𠀀索引：乙");
    assert!(editor.find_next("向量"));
    assert!(!editor.find_next("不存在"));
    assert_eq!(editor.selection(), "向量");
}

#[test]
fn switching_and_reopening_tabs_never_reloads_over_a_dirty_draft() {
    let first = doc("甲/笔记.md", "底稿");
    let file = first.file.clone();
    let mut tabs = EditorTabs::default();
    let a = tabs.open(first);
    tabs.active_mut().unwrap().select_chars(2, 2);
    tabs.active_mut().unwrap().insert("·补充");
    let b = tabs.open(doc("乙/笔记.md", "另一份笔记"));
    assert_ne!(a, b);
    assert!(tabs.select(a));
    assert_eq!(tabs.active().unwrap().text, "底稿·补充");
    assert_eq!(tabs.open(doc("甲/笔记.md", "外部修订")), a);
    assert_eq!(tabs.request_close(&file), CloseOutcome::NeedsDecision);
    assert_eq!(tabs.active().unwrap().document.text, "底稿");
    assert_eq!(tabs.active().unwrap().text, "底稿·补充");
    assert!(tabs.discard(&file));
    assert_eq!(tabs.active().unwrap().text, "另一份笔记");
}

#[test]
fn prefilled_new_tab_requires_confirmation_until_the_first_save() {
    let saved = doc("研究想法/草案.md", "待检验的假设");
    let mut draft = saved.clone();
    draft.revision = None;
    let file = saved.file.clone();
    let mut tabs = EditorTabs::default();
    tabs.open(draft);
    assert_eq!(tabs.request_close(&file), CloseOutcome::NeedsDecision);

    let editor = tabs.active_mut().unwrap();
    editor.insert("新");
    editor.select_chars(0, 1);
    editor.insert("");
    assert_eq!(editor.text, "待检验的假设");
    assert_eq!(tabs.request_close(&file), CloseOutcome::NeedsDecision);

    assert!(tabs.active_mut().unwrap().apply_saved(saved));
    assert_eq!(tabs.request_close(&file), CloseOutcome::Closed);
}

#[test]
fn crlf_insert_advances_by_normalized_characters_and_matches_the_save_receipt() {
    let mut original = doc("草稿.md", "");
    original.revision = None;
    original.crlf = true;
    let mut editor = EditorBuffer::new(original);
    editor.insert("甲\r\n乙");
    assert_eq!(editor.text, "甲\n乙");
    assert_eq!(editor.cursor(), (3, 3));
    assert!(editor.dirty);
    let mut saved = doc("草稿.md", "甲\n乙");
    saved.crlf = true;
    saved.revision = Some(Revision::of("甲\r\n乙".as_bytes()));
    assert!(editor.apply_saved(saved));
    assert!(!editor.dirty);

    let generation = editor.edit_generation();
    editor.select_chars(0, 3);
    editor.insert("甲\r\n乙");
    assert_eq!(editor.edit_generation(), generation);
    assert!(!editor.dirty);
}

#[test]
fn save_preview_requires_the_frozen_preimage_including_bom_and_crlf() {
    let raw = "\u{feff}甲\r\n乙\r\n";
    let mut original = doc("文章.md", "甲\n乙\n");
    original.bom = true;
    original.crlf = true;
    original.revision = Some(Revision::of(raw.as_bytes()));
    let change = original.change("甲\n");
    assert_eq!(save_preview(&change, raw), Some((raw, "\u{feff}甲\r\n")));
    assert_eq!(save_preview(&change, &change.after), None);
    assert_eq!(save_preview(&change, &original.text), None);
    assert_eq!(save_preview(&change, "甲\r\n乙\r\n"), None);
    assert_eq!(save_preview(&change, "\u{feff}甲\n乙\n"), None);
    assert_eq!(save_preview(&change, ""), None);
}

#[test]
fn create_preview_cannot_hide_new_content_with_a_callers_baseline() {
    let mut draft = doc("新建.md", "整份新稿");
    draft.revision = None;
    let change = draft.change(&draft.text);
    assert_eq!(save_preview(&change, &draft.text), Some(("", "整份新稿")));
}

#[test]
fn preview_generation_invalidates_even_when_a_second_edit_keeps_the_draft_dirty() {
    let mut editor = EditorBuffer::new(doc("章.md", "甲"));
    let initial = editor.edit_generation();
    editor.select_chars(0, 1);
    editor.insert("甲");
    assert_eq!(editor.edit_generation(), initial);
    editor.insert("乙");
    let first_edit = editor.edit_generation();
    assert_ne!(first_edit, initial);
    editor.insert("丙");
    let second_edit = editor.edit_generation();
    assert_ne!(first_edit, second_edit);
    assert!(editor.apply_saved(doc("章.md", "甲乙丙")));
    assert_eq!(editor.edit_generation(), second_edit);
    assert!(!editor.dirty);
}

#[test]
fn a_save_receipt_cannot_clear_edits_made_while_the_save_was_pending() {
    let mut editor = EditorBuffer::new(doc("章.md", "A"));
    editor.select_chars(1, 1);
    editor.insert("B");
    let saved = doc("章.md", "AB");
    editor.insert("C");
    assert!(editor.apply_saved(saved));
    assert_eq!(editor.document.text, "AB");
    assert_eq!(editor.text, "ABC");
    assert!(editor.dirty);
}

#[test]
fn late_events_do_not_reach_another_project_or_a_reopened_generation() {
    let workspace: WorkspaceId = id(10);
    let project: ProjectId = id(20);
    let task: TaskId = id(30);
    let mut view = SessionSelector::new(workspace, project);
    let old = view.stamp(task);
    assert!(view.accepts(task, &old));
    assert!(!view.accepts(id(31), &old));
    view.switch(workspace, id(21));
    assert!(!view.accepts(task, &old));
    view.switch(workspace, project);
    assert!(!view.accepts(task, &old));
    let current = view.stamp(task);
    assert!(view.accepts(task, &current));
    assert!(!view.accepts(
        task,
        &research_desk::ui::shell::TaskStamp {
            workspace_id: id(11),
            ..current
        }
    ));
    assert!(!view.accepts(
        task,
        &research_desk::ui::shell::TaskStamp {
            project_id: id(22),
            ..current
        }
    ));
}

#[test]
fn narrowing_hides_detail_before_labels_and_restores_only_user_open_panels() {
    let mut shell = Shell::default();
    let wide = shell.layout(1440.0);
    assert!(!wide.compact_left && wide.show_right);
    let medium = shell.layout(1199.0);
    assert!(!medium.compact_left && !medium.show_right);
    let narrow = shell.layout(959.0);
    assert!(narrow.compact_left && !narrow.show_right);
    assert_eq!(shell.layout(1440.0), wide);
    shell.right_open = false;
    shell.left_open = false;
    let _ = shell.layout(800.0);
    let restored = shell.layout(1440.0);
    assert!(restored.compact_left && !restored.show_right);
}

#[test]
fn review_handles_an_insertion_and_a_deletion_without_joining_lines() {
    let review = LineReview::new("头\n正文\n尾\n", "引言\n头\n正文\n");
    assert_eq!(review.merged(&[true, false]), "引言\n头\n正文\n尾\n");
    assert_eq!(review.merged(&[false, true]), "头\n正文\n");
}

#[test]
fn partial_review_keeps_unselected_lines_crlf_and_missing_final_newline() {
    let before = "标题\r\n旧甲\r\n分隔\r\n旧乙";
    let after = "标题\r\n新甲\r\n分隔\r\n新乙\r\n";
    let review = LineReview::new(before, after);
    assert_eq!(
        review.merged(&[false, true]),
        "标题\r\n旧甲\r\n分隔\r\n新乙\r\n"
    );
    assert_eq!(review.merged(&[true]), "标题\r\n新甲\r\n分隔\r\n旧乙");
    assert_eq!(review.merged(&[]), before);
}
