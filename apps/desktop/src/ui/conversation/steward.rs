//! Surface validated suggestions in chat. Reviewing always means handing the
//! current scope to the project form or the stewardship modal; this module
//! never executes, writes or switches scope itself.
#[cfg(test)]
mod tests;

use crate::{
    desk::{Desk, Intent},
    flow::library::assistant::protocol::steward::NoteAction,
    ui::kit::{self, icons},
};
use egui::Ui;
use rd_core::{Result, tr, trf};

pub(crate) use crate::flow::library::assistant::protocol::steward::Call as StewardCall;

/// Parse an explicit local command from composer text. Malformed `/project`
/// or `/note` attempts return an error so the draft stays put for correction.
pub(crate) fn parse(text: &str) -> Result<Option<StewardCall>> {
    crate::flow::library::assistant::protocol::steward::parse_command(text)
}

/// True when the text is shaped like a steward command (valid or malformed),
/// so the send control can offer review instead of being disabled without a
/// configured model.
/// Slash forms always take the local path; natural forms go to a configured
/// model first and only fall back to local handling when none is configured.
pub(crate) fn is_slash_command_text(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("/project")
        && !text[8..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
        || text.starts_with("/create-project")
            && !text[15..].starts_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_')
        || text.starts_with("/note ")
}

pub(crate) fn is_command_text(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("/project")
        || text.starts_with("/create-project")
        || text.starts_with("/note ")
        || parse(text).is_ok_and(|call| call.is_some())
}

fn emit_note(cx: &mut Desk, action: NoteAction) {
    let action = match action {
        NoteAction::Find { query } => crate::steward::Action::Find { query },
        NoteAction::Read { title } => crate::steward::Action::Read { title },
        NoteAction::Create { title, body } => crate::steward::Action::Create { title, body },
        NoteAction::Edit {
            title,
            find,
            replace,
        } => crate::steward::Action::Edit {
            title,
            find,
            replace,
        },
        NoteAction::Trash { title } => crate::steward::Action::Trash { title },
        NoteAction::Restore { title } => crate::steward::Action::Restore { title },
        NoteAction::ListTrash => crate::steward::Action::ListTrash,
    };
    cx.emit(Intent::Knowledge(Box::new(crate::steward::Request {
        scope: cx.scope(),
        action,
    })));
}

/// Queue exactly one review in the current session. Nothing is created,
/// sent or deleted here, and the current scope and drafts are untouched.
pub(crate) fn emit(cx: &mut Desk, call: &StewardCall) {
    match call {
        StewardCall::Project { name, question } => {
            cx.emit(Intent::ProposeProject {
                scope: cx.scope(),
                name: name.clone(),
                question: question.clone(),
            });
        }
        StewardCall::Note(action) => emit_note(cx, action.clone()),
    }
}

fn summary(call: &StewardCall) -> String {
    match call {
        StewardCall::Project { name, .. } => {
            trf!("Suggested project: {name}", "建议新建课题：{name}")
        }
        StewardCall::Note(NoteAction::Create { title, .. }) => {
            trf!("Suggested note: {title}", "建议新建笔记：{title}")
        }
        StewardCall::Note(NoteAction::Find { query }) => {
            trf!("Suggested search: {query}", "建议查找：{query}")
        }
        StewardCall::Note(NoteAction::Read { title }) => {
            trf!("Suggested note to open: {title}", "建议打开笔记：{title}")
        }
        StewardCall::Note(NoteAction::Edit { title, .. }) => {
            trf!("Suggested edit: {title}", "建议编辑笔记：{title}")
        }
        StewardCall::Note(NoteAction::Trash { title }) => {
            trf!("Suggested trash: {title}", "建议移入回收站：{title}")
        }
        StewardCall::Note(NoteAction::Restore { title }) => {
            trf!("Suggested restore: {title}", "建议恢复笔记：{title}")
        }
        StewardCall::Note(NoteAction::ListTrash) => {
            tr!("Suggested: show trash", "建议：显示回收站").to_owned()
        }
    }
}

/// One discoverable review action under a chat answer. Returns true only on
/// an explicit click in this frame; the caller rechecks scope before emitting.
pub(crate) fn proposal_bar(ui: &mut Ui, call: &StewardCall) -> bool {
    let mut review = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(summary(call));
        review = kit::action(ui, icons::NOTE_PENCIL, tr!("Review", "核对"))
            .on_hover_text(tr!(
                "Review the suggestion first. Nothing changes until you confirm there.",
                "先核对建议；在那里确认之前不会有任何更改。"
            ))
            .clicked();
    });
    review
}

/// Syntax shown only while a slash command is still being discovered:
/// a bare `/`, a partial or bare command word, or `/note` plus its verb
/// before any argument. Idle and normal drafts stay quiet.
fn hint_text(query: &str) -> Option<&'static str> {
    let text = query.trim_start();
    let mut words = text.split_whitespace();
    match words.next()? {
        "/" => Some(tr!(
            "Commands: /project Name · /note create, find, read, edit, trash, restore",
            "命令：/project 名称 · /note create、find、read、edit、trash、restore"
        )),
        "/project" => words.next().is_none().then(|| {
            tr!(
                "New project: /project Name | Question",
                "新建课题：/project 名称 | 问题"
            )
        }),
        "/note" => match words.next() {
            None => Some(tr!(
                "/note create · find · read · edit · trash · restore",
                "笔记：/note create · find · read · edit · trash · restore"
            )),
            Some(verb) if words.next().is_none() => Some(match verb {
                "create" => tr!("/note create Title | Body", "/note create 标题 | 正文"),
                "find" => tr!("/note find words", "/note find 关键词"),
                "read" => tr!("/note read Title", "/note read 标题"),
                "edit" => {
                    tr!(
                        "/note edit Title | Find | Replace",
                        "/note edit 标题 | 查找 | 替换"
                    )
                }
                "trash" => {
                    tr!(
                        "/note trash Title — alone lists trash",
                        "/note trash 标题 — 单独输入列出回收站"
                    )
                }
                "restore" => tr!("/note restore Title", "/note restore 标题"),
                _ => tr!(
                    "/note create · find · read · edit · trash · restore",
                    "笔记：/note create · find · read · edit · trash · restore"
                ),
            }),
            Some(_) => None,
        },
        word if !text.contains(char::is_whitespace)
            && ("/project".starts_with(word) || "/note".starts_with(word)) =>
        {
            Some(tr!(
                "Commands: /project Name · /note create, find, read, edit, trash, restore",
                "命令：/project 名称 · /note create、find、read、edit、trash、restore"
            ))
        }
        _ => None,
    }
}

/// Brief composer hint, shown only while a slash command is being discovered.
/// Very short windows keep it off the composer entirely.
pub(crate) fn hint(ui: &mut Ui, query: &str) {
    if ui.ctx().content_rect().height() < 560. {
        return;
    }
    if let Some(text) = hint_text(query) {
        kit::muted(ui, text);
    }
}
