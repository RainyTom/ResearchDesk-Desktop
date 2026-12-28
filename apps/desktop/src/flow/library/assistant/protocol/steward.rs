//! One marked suggestion per turn. A proposal is inert data until the user
//! reviews it in the project or stewardship form; this module never writes,
//! sends or decides anything. The matching explicit intent always comes from
//! the user's current message, never from sources, prior answers or prose.
use super::check_text;
use rd_core::{DeskError, Result, tr};
use serde::Deserialize;

#[cfg(test)]
mod tests;

pub(crate) const MARKER_PREFIX: &str = "[[rd-propose:";
const MARKER_SUFFIX: &str = "]]";

/// Appended to non-private chat requests. Keep it short: the marker carries
/// only values the user already stated in this turn.
pub(crate) const INSTRUCTION: &str = "Only when the user's current message explicitly asks to create a project or to create, find, read, edit, trash or restore a note, you may end the answer text with exactly one final line [[rd-propose:{...}]] using only values the user stated: {\"kind\":\"project\",\"name\":\"...\",\"question\":\"...\"}, {\"kind\":\"note_create\",\"title\":\"...\",\"body\":\"...\"}, {\"kind\":\"note_find\",\"query\":\"...\"}, {\"kind\":\"note_read\",\"title\":\"...\"}, {\"kind\":\"note_edit\",\"title\":\"...\",\"find\":\"...\",\"replace\":\"...\"}, {\"kind\":\"note_trash\",\"title\":\"...\"}, {\"kind\":\"note_restore\",\"title\":\"...\"} or {\"kind\":\"note_list_trash\"}. Never invent a name or title. This line is only a suggestion for the user's review; never claim the action happened. Omit the line otherwise. The built-in /create-project skill turns a free-form request into one project proposal using only values the user stated.";

/// The note operations the stewardship form can review. Mirrors the form's
/// own action type; mapping lives in the UI layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoteAction {
    Find {
        query: String,
    },
    Read {
        title: String,
    },
    Create {
        title: String,
        body: String,
    },
    Edit {
        title: String,
        find: String,
        replace: String,
    },
    Trash {
        title: String,
    },
    Restore {
        title: String,
    },
    ListTrash,
}

/// One validated suggestion. Values are bounded and contain no paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Call {
    Project { name: String, question: String },
    Note(NoteAction),
}

impl Call {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Project { .. } => "project",
            Self::Note(NoteAction::Find { .. }) => "note_find",
            Self::Note(NoteAction::Read { .. }) => "note_read",
            Self::Note(NoteAction::Create { .. }) => "note_create",
            Self::Note(NoteAction::Edit { .. }) => "note_edit",
            Self::Note(NoteAction::Trash { .. }) => "note_trash",
            Self::Note(NoteAction::Restore { .. }) => "note_restore",
            Self::Note(NoteAction::ListTrash) => "note_list_trash",
        }
    }

    /// The value the user's own words must match for this call to surface.
    fn key(&self) -> String {
        match self {
            Self::Project { name, .. } => flat(name),
            Self::Note(NoteAction::Find { query }) => flat(query),
            Self::Note(NoteAction::Read { title })
            | Self::Note(NoteAction::Create { title, .. })
            | Self::Note(NoteAction::Trash { title })
            | Self::Note(NoteAction::Restore { title }) => flat(title),
            Self::Note(NoteAction::Edit {
                title,
                find,
                replace,
            }) => {
                // The replacement is part of the user's stated intent too:
                // a proposal may not substitute a different new text.
                format!("{}\u{1}{}\u{1}{}", flat(title), find, replace)
            }
            Self::Note(NoteAction::ListTrash) => String::new(),
        }
    }

    /// True only for the same kind whose user-stated values match exactly.
    /// `self` is the proposal, `other` is the intent from the user's words:
    /// a question/body the user stated must match literally, while a
    /// title-only creative request may carry a generated, reviewable one.
    pub(crate) fn matches(&self, other: &Self) -> bool {
        if self.kind() != other.kind() {
            return false;
        }
        fn same(a: &str, b: &str) -> bool {
            flat(a).eq_ignore_ascii_case(&flat(b))
        }
        match (self, other) {
            (
                Self::Project {
                    name: name1,
                    question: question1,
                },
                Self::Project {
                    name: name2,
                    question: question2,
                },
            ) => same(name1, name2) && (flat(question2).is_empty() || same(question1, question2)),
            (
                Self::Note(NoteAction::Create {
                    title: title1,
                    body: body1,
                }),
                Self::Note(NoteAction::Create {
                    title: title2,
                    body: body2,
                }),
            ) => same(title1, title2) && (body2.trim().is_empty() || body1.trim() == body2.trim()),
            (
                Self::Note(NoteAction::Edit {
                    title: title1,
                    find: find1,
                    replace: replace1,
                }),
                Self::Note(NoteAction::Edit {
                    title: title2,
                    find: find2,
                    replace: replace2,
                }),
            ) => same(title1, title2) && find1 == find2 && replace1 == replace2,
            _ => self.key().eq_ignore_ascii_case(&other.key()),
        }
    }

    /// Every user-visible value, for echo checks by callers that mask output.
    pub(crate) fn values(&self) -> Vec<&str> {
        match self {
            Self::Project { name, question } => vec![name, question],
            Self::Note(NoteAction::Find { query }) => vec![query],
            Self::Note(NoteAction::Read { title })
            | Self::Note(NoteAction::Trash { title })
            | Self::Note(NoteAction::Restore { title }) => vec![title],
            Self::Note(NoteAction::Create { title, body }) => vec![title, body],
            Self::Note(NoteAction::Edit {
                title,
                find,
                replace,
            }) => vec![title, find, replace],
            Self::Note(NoteAction::ListTrash) => vec![],
        }
    }
}

/// Collapse whitespace runs (including newlines) to single spaces.
fn flat(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_flat(value: &str, max_chars: usize) -> Option<String> {
    let value = flat(value);
    if value.is_empty()
        || value.chars().count() > max_chars
        || value.chars().any(char::is_control)
        || check_text(&value).is_err()
    {
        return None;
    }
    Some(value)
}

fn clean_project_name(value: &str) -> Option<String> {
    let value = clean_flat(value, 80)?;
    if value.starts_with('.')
        || value.ends_with('.')
        || value.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
    {
        return None;
    }
    Some(value)
}

fn clean_title(value: &str) -> Option<String> {
    let value = clean_flat(value, 80)?;
    if value.ends_with('.') || value.contains(['/', '\\']) {
        return None;
    }
    Some(value)
}

fn clean_query(value: &str) -> Option<String> {
    clean_flat(value, 200)
}

fn clean_question(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        return Some(String::new());
    }
    clean_flat(value, 512)
}

fn clean_body(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 8192
        || value.chars().count() > 4096
        || value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        || check_text(value).is_err()
    {
        return None;
    }
    Some(value.replace('\r', ""))
}

fn clean_literal(value: &str, allow_empty: bool) -> Option<String> {
    if (!allow_empty && value.is_empty())
        || value.len() > 4096
        || value.chars().count() > 1024
        || value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        || check_text(value).is_err()
    {
        return None;
    }
    Some(value.replace('\r', ""))
}

fn syntax_error() -> DeskError {
    DeskError::Invalid(
        tr!(
            "Use /project Name, /create-project request, /note create Title | Body, /note find words, /note read Title, /note edit Title | old | new, /note trash Title, /note trash, or /note restore Title.",
            "请使用 /project 名称、/create-project 需求、/note create 标题 | 正文、/note find 关键词、/note read 标题、/note edit 标题 | 原文 | 新文、/note trash 标题、/note trash 或 /note restore 标题。"
        )
        .into(),
    )
}

/// Validate one candidate call; `None` makes the whole proposal inert.
fn validated(call: Call) -> Option<Call> {
    match call {
        Call::Project { name, question } => Some(Call::Project {
            name: clean_project_name(&name)?,
            question: clean_question(&question)?,
        }),
        Call::Note(NoteAction::Find { query }) => Some(Call::Note(NoteAction::Find {
            query: clean_query(&query)?,
        })),
        Call::Note(NoteAction::Read { title }) => Some(Call::Note(NoteAction::Read {
            title: clean_title(&title)?,
        })),
        Call::Note(NoteAction::Trash { title }) => Some(Call::Note(NoteAction::Trash {
            title: clean_title(&title)?,
        })),
        Call::Note(NoteAction::Restore { title }) => Some(Call::Note(NoteAction::Restore {
            title: clean_title(&title)?,
        })),
        Call::Note(NoteAction::Create { title, body }) => Some(Call::Note(NoteAction::Create {
            title: clean_title(&title)?,
            body: clean_body(&body)?,
        })),
        Call::Note(NoteAction::Edit {
            title,
            find,
            replace,
        }) => Some(Call::Note(NoteAction::Edit {
            title: clean_title(&title)?,
            find: clean_literal(&find, false)?,
            replace: clean_literal(&replace, true)?,
        })),
        Call::Note(NoteAction::ListTrash) => Some(Call::Note(NoteAction::ListTrash)),
    }
}

fn sentence_trim(value: &str) -> &str {
    value
        .trim_end_matches(['.', '?', '!', '。', '？', '！'])
        .trim_end()
}

fn strip_prefixes<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let lower = text.to_lowercase();
    for prefix in prefixes {
        if lower.starts_with(prefix) && text.is_char_boundary(prefix.len()) {
            return Some(text[prefix.len()..].trim_start());
        }
    }
    None
}

const PROJECT_EN: &[&str] = &[
    "create a new project called ",
    "create a new project named ",
    "create a project called ",
    "create a project named ",
    "make a new project called ",
    "make a project called ",
    "start a project called ",
    "new project called ",
    "create project called ",
];
const PROJECT_ZH: &[&str] = &[
    "新建一个课题",
    "创建新课题",
    "新建课题",
    "创建课题",
    "新建项目",
    "创建项目",
];
const NOTE_CREATE_EN: &[&str] = &[
    "create a note titled ",
    "create a note called ",
    "create a note named ",
    "make a note titled ",
    "make a note called ",
    "new note titled ",
    "new note called ",
];
const NOTE_CREATE_ZH: &[&str] = &["新建一个笔记", "创建笔记", "新建笔记"];
const FIND_EN: &[&str] = &[
    "find a note about ",
    "find notes about ",
    "search notes for ",
    "look for a note about ",
    "find a note titled ",
];
const FIND_ZH: &[&str] = &["查找笔记", "搜索笔记", "找一下笔记", "找笔记"];
const READ_EN: &[&str] = &[
    "read the note titled ",
    "read the note ",
    "read note ",
    "open the note ",
    "open note ",
];
const READ_ZH: &[&str] = &["读取笔记", "打开笔记", "阅读笔记"];
const TRASH_EN: &[&str] = &[
    "trash the note ",
    "trash note ",
    "delete the note ",
    "delete note ",
    "move the note ",
    "move note ",
];
const TRASH_ZH: &[&str] = &["删除笔记", "移入回收站"];
const RESTORE_EN: &[&str] = &[
    "restore the note ",
    "restore trashed note ",
    "restore note ",
];
const RESTORE_ZH: &[&str] = &["恢复笔记"];

fn zh_rest<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for prefix in prefixes {
        if let Some(rest) = text.strip_prefix(prefix) {
            let rest = rest.trim_start_matches([' ', '\t', '，', ':', '：', '、', '。', '；', ';']);
            let rest = rest
                .strip_prefix("叫做")
                .or_else(|| rest.strip_prefix("名为"))
                .or_else(|| rest.strip_prefix("叫为"))
                .or_else(|| rest.strip_prefix("叫"))
                .unwrap_or(rest);
            return Some(rest.trim_start_matches([' ', '\t', '，', ':', '：', '、']));
        }
    }
    None
}

fn project_from(text: &str) -> Option<(String, String)> {
    let en = strip_prefixes(text, PROJECT_EN);
    let (mut name, mut question) = if let Some(rest) = en {
        let rest = sentence_trim(rest);
        if let Some((name, question)) = rest.split_once(". ") {
            (name.to_owned(), sentence_trim(question).to_owned())
        } else {
            let mut split = None;
            for sep in [" to ", " about ", " for "] {
                if let Some(at) = rest.find(sep) {
                    if split.as_ref().is_none_or(|(i, _)| at < *i) {
                        split = Some((at, sep));
                    }
                }
            }
            match split {
                Some((at, sep)) => (
                    rest[..at].to_owned(),
                    sentence_trim(&rest[at + sep.len()..]).to_owned(),
                ),
                None => (rest.to_owned(), String::new()),
            }
        }
    } else if let Some(rest) = zh_rest(text, PROJECT_ZH) {
        let rest = sentence_trim(rest);
        let mut found = None;
        for sep in ["，研究", ",研究", "，用途是", "，关于", "，目的是"] {
            if let Some(at) = rest.find(sep) {
                if found.as_ref().is_none_or(|i| at < *i) {
                    found = Some(at);
                }
            }
        }
        match found {
            Some(at) => {
                // Question starts after the separator's topic word when present.
                let tail = &rest[at..];
                let question = tail
                    .trim_start_matches(['，', ','])
                    .strip_prefix("研究方向是")
                    .or_else(|| tail.trim_start_matches(['，', ',']).strip_prefix("研究"))
                    .or_else(|| tail.trim_start_matches(['，', ',']).strip_prefix("用途是"))
                    .or_else(|| tail.trim_start_matches(['，', ',']).strip_prefix("关于"))
                    .or_else(|| tail.trim_start_matches(['，', ',']).strip_prefix("目的是"))
                    .unwrap_or(tail)
                    .trim();
                (rest[..at].to_owned(), sentence_trim(question).to_owned())
            }
            None => (rest.to_owned(), String::new()),
        }
    } else {
        return None;
    };
    name = flat(&name);
    question = flat(&question);
    (!name.is_empty()).then_some((name, question))
}

fn note_create_from(text: &str) -> Option<(String, String)> {
    if let Some(rest) = strip_prefixes(text, NOTE_CREATE_EN) {
        let mut best: Option<(usize, usize)> = None;
        for sep in [": ", " — ", " with body ", " saying ", " with text "] {
            if let Some(at) = rest.find(sep) {
                if best.is_none_or(|(i, _)| at < i) {
                    best = Some((at, sep.len()));
                }
            }
        }
        return best.map(|(at, len)| (flat(&rest[..at]), rest[at + len..].trim().to_owned()));
    }
    if let Some(rest) = zh_rest(text, NOTE_CREATE_ZH) {
        let rest = rest
            .strip_prefix("标题为")
            .or_else(|| rest.strip_prefix("标题是"))
            .or_else(|| rest.strip_prefix("标题"))
            .unwrap_or(rest)
            .trim_start_matches([' ', '\t', ':', '：']);
        let mut best: Option<(usize, usize)> = None;
        for sep in ["：", ": ", "，内容为", "，内容是", "，正文为", ",内容为"] {
            if let Some(at) = rest.find(sep) {
                if best.is_none_or(|i| at < i.0) {
                    best = Some((at, sep.len()));
                }
            }
        }
        return best.map(|(at, len)| (flat(&rest[..at]), rest[at + len..].trim().to_owned()));
    }
    None
}

fn is_list_trash(text: &str) -> bool {
    let lower = sentence_trim(text).to_lowercase();
    matches!(
        lower.as_str(),
        "list trash" | "show trash" | "list the trash" | "what is in the trash"
    ) || matches!(
        text.trim(),
        "列出回收站" | "查看回收站" | "看看回收站" | "回收站列表"
    )
}

/// The explicit intent in the user's own words, without value validation.
/// Used only to link a model proposal to this turn; never persisted.
pub(crate) fn intent_key(text: &str) -> Option<Call> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    process_slash(text)
        .ok()
        .flatten()
        .or_else(|| intent_natural(text))
}

fn take_quoted<'a>(text: &'a str, open: char, close: char) -> Option<(&'a str, &'a str)> {
    let text = text.trim_start();
    let rest = text.strip_prefix(open)?;
    let end = rest.find(close)?;
    Some((&rest[..end], &rest[end + close.len_utf8()..]))
}

fn edit_tail_ok(rest: &str) -> bool {
    rest.trim()
        .trim_end_matches(['.', '。', '!', '！', '?', '？'])
        .trim()
        .is_empty()
}

fn edit_after_with<'a>(rest: &'a str) -> Option<(&'a str, &'a str)> {
    let rest = rest.trim_start();
    let rest = rest
        .strip_prefix("with")
        .or_else(|| rest.strip_prefix("With"))?;
    take_quoted(rest.trim_start(), '"', '"')
}

/// Tight literal forms only: quoted find/replace, a named note, nothing else.
fn edit_from(text: &str) -> Option<(String, String, String)> {
    // EN: In [the] note T replace "F" with "R" / Replace "F" with "R" in [the] note T
    let lower = text.to_lowercase();
    for prefix in ["in the note ", "in note "] {
        if lower.starts_with(prefix) && text.is_char_boundary(prefix.len()) {
            let rest = &text[prefix.len()..];
            let quote = rest.find('"')?;
            let before = rest[..quote].trim_end();
            let title = before
                .strip_suffix("replace")
                .or_else(|| before.strip_suffix("Replace"))?;
            let (find, after) = take_quoted(&rest[quote..], '"', '"')?;
            let (replace, tail) = edit_after_with(after)?;
            let title = flat(title);
            if !title.is_empty() && !find.is_empty() && edit_tail_ok(tail) {
                return Some((title, find.to_owned(), replace.to_owned()));
            }
            return None;
        }
    }
    for prefix in ["replace "] {
        if lower.starts_with(prefix) {
            let rest = text[prefix.len()..].trim_start();
            let (find, after) = take_quoted(rest, '"', '"')?;
            let (replace, tail) = edit_after_with(after)?;
            let tail = tail.trim_start();
            let title = strip_prefixes(tail, &["in the note ", "in note "])?;
            let title = flat(sentence_trim(title));
            if !title.is_empty() && !find.is_empty() && edit_tail_ok("") {
                return Some((title, find.to_owned(), replace.to_owned()));
            }
            return None;
        }
    }
    // ZH: 把笔记《T》中的“F”改成“R” / 把笔记 T 中的“F”改为“R” / 编辑笔记《T》：把“F”改成“R”
    let (title, rest) = if let Some(rest) = text.strip_prefix("把笔记") {
        let rest = rest.trim_start_matches([' ', '\t', '：', ':', '，']);
        if let Some(inner) = rest.strip_prefix('《') {
            let end = inner.find('》')?;
            (
                &inner[..end],
                inner[end + '》'.len_utf8()..].strip_prefix("中的")?,
            )
        } else {
            let at = rest.find("中的")?;
            (&rest[..at], &rest[at + "中的".len()..])
        }
    } else if let Some(rest) = text
        .strip_prefix("编辑笔记")
        .or_else(|| text.strip_prefix("修改笔记"))
    {
        let rest = rest.trim_start_matches([' ', '\t', '：', ':', '，']);
        let inner = rest.strip_prefix('《')?;
        let end = inner.find('》')?;
        let after = inner[end + '》'.len_utf8()..].trim_start_matches([' ', '\t', '：', ':', '，']);
        (&inner[..end], after.strip_prefix("把")?)
    } else {
        return None;
    };
    let (find, after) = take_quoted(rest, '“', '”')?;
    let after = after.trim_start();
    let after = after
        .strip_prefix("改成")
        .or_else(|| after.strip_prefix("改为"))
        .or_else(|| after.strip_prefix("换成"))?;
    let (replace, tail) = take_quoted(after, '“', '”')?;
    let title = flat(title);
    if !title.is_empty() && !find.is_empty() && edit_tail_ok(tail) {
        return Some((title, find.to_owned(), replace.to_owned()));
    }
    None
}

fn intent_natural(text: &str) -> Option<Call> {
    if let Some((name, question)) = project_from(text) {
        return Some(Call::Project { name, question });
    }
    if is_list_trash(text) {
        return Some(Call::Note(NoteAction::ListTrash));
    }
    if let Some((title, find, replace)) = edit_from(text) {
        return Some(Call::Note(NoteAction::Edit {
            title,
            find,
            replace,
        }));
    }
    if let Some((title, body)) = note_create_from(text) {
        // The stated body anchors the link exactly; see Call::matches.
        if !title.is_empty() {
            return Some(Call::Note(NoteAction::Create { title, body }));
        }
    } else if let Some(rest) = strip_prefixes(text, NOTE_CREATE_EN)
        .map(str::to_owned)
        .or_else(|| zh_rest(text, NOTE_CREATE_ZH).map(str::to_owned))
    {
        // Title-only intent: a generated body may link, marked as a draft.
        let title = flat(sentence_trim(&rest));
        if !title.is_empty() {
            return Some(Call::Note(NoteAction::Create {
                title,
                body: String::new(),
            }));
        }
    }
    if let Some(query) = strip_prefixes(text, FIND_EN) {
        return Some(Call::Note(NoteAction::Find {
            query: flat(sentence_trim(query)),
        }));
    }
    if let Some(query) = zh_rest(text, FIND_ZH) {
        return Some(Call::Note(NoteAction::Find {
            query: flat(sentence_trim(query)),
        }));
    }
    if let Some(title) = strip_prefixes(text, READ_EN) {
        return Some(Call::Note(NoteAction::Read {
            title: flat(sentence_trim(title)),
        }));
    }
    if let Some(title) = zh_rest(text, READ_ZH) {
        return Some(Call::Note(NoteAction::Read {
            title: flat(sentence_trim(title)),
        }));
    }
    if let Some(title) = strip_prefixes(text, TRASH_EN) {
        let title = title.strip_suffix(" to trash").unwrap_or(title);
        return Some(Call::Note(NoteAction::Trash {
            title: flat(sentence_trim(title)),
        }));
    }
    if let Some(title) = zh_rest(text, TRASH_ZH) {
        return Some(Call::Note(NoteAction::Trash {
            title: flat(sentence_trim(title)),
        }));
    }
    if let Some(title) = strip_prefixes(text, RESTORE_EN) {
        return Some(Call::Note(NoteAction::Restore {
            title: flat(sentence_trim(title)),
        }));
    }
    if let Some(title) = zh_rest(text, RESTORE_ZH) {
        return Some(Call::Note(NoteAction::Restore {
            title: flat(sentence_trim(title)),
        }));
    }
    None
}

fn process_slash(text: &str) -> Result<Option<Call>> {
    let text = text.trim();
    if !text.starts_with('/') {
        return Ok(None);
    }
    let (word, rest) = match text.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (text, ""),
    };
    match word {
        "/project" => {
            if rest.is_empty() {
                return Err(syntax_error());
            }
            let (name, question) = match rest.split_once('|') {
                Some((name, question)) => (name.trim(), question.trim()),
                None => (rest, ""),
            };
            validated(Call::Project {
                name: name.to_owned(),
                question: question.to_owned(),
            })
            .map(Some)
            .ok_or_else(syntax_error)
        }
        "/create-project" => {
            if rest.is_empty() {
                return Err(syntax_error());
            }
            // Built-in create-project skill: a free-form request becomes a
            // reviewable proposal; `Name | Question` stays explicit.
            let (name, question) = match rest.split_once('|') {
                Some((name, question)) => (name.trim().to_owned(), question.trim().to_owned()),
                None => {
                    let description = rest.trim();
                    let derived: String = description.chars().take(28).collect();
                    (derived.trim().to_owned(), description.to_owned())
                }
            };
            validated(Call::Project { name, question })
                .map(Some)
                .ok_or_else(syntax_error)
        }
        "/note" => {
            let (sub, tail) = match rest.split_once(char::is_whitespace) {
                Some((sub, tail)) => (sub, tail.trim()),
                None => (rest, ""),
            };
            let call = match sub {
                "create" => {
                    let (title, body) = tail.split_once('|').ok_or_else(syntax_error)?;
                    Call::Note(NoteAction::Create {
                        title: title.trim().to_owned(),
                        body: body.trim().to_owned(),
                    })
                }
                "find" => Call::Note(NoteAction::Find {
                    query: tail.to_owned(),
                }),
                "read" => Call::Note(NoteAction::Read {
                    title: tail.to_owned(),
                }),
                "trash" if tail.is_empty() => Call::Note(NoteAction::ListTrash),
                "trash" => Call::Note(NoteAction::Trash {
                    title: tail.to_owned(),
                }),
                "restore" => Call::Note(NoteAction::Restore {
                    title: tail.to_owned(),
                }),
                "edit" => {
                    let mut parts = tail.splitn(3, '|');
                    let title = parts.next().unwrap_or("").trim().to_owned();
                    let find = parts.next().ok_or_else(syntax_error)?.trim().to_owned();
                    let replace = parts.next().ok_or_else(syntax_error)?.trim().to_owned();
                    Call::Note(NoteAction::Edit {
                        title,
                        find,
                        replace,
                    })
                }
                _ => return Err(syntax_error()),
            };
            validated(call).map(Some).ok_or_else(syntax_error)
        }
        _ => Ok(None),
    }
}

/// Parse an explicit local command. Slash forms for `/project` and `/note`
/// that are malformed are an error (the draft is kept); other text that does
/// not match the tight grammar is simply not a command.
pub(crate) fn parse_command(text: &str) -> Result<Option<Call>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.starts_with('/') {
        return process_slash(text);
    }
    let natural = if let Some((name, question)) = project_from(text) {
        Some(Call::Project { name, question })
    } else if is_list_trash(text) {
        Some(Call::Note(NoteAction::ListTrash))
    } else if let Some((title, find, replace)) = edit_from(text) {
        Some(Call::Note(NoteAction::Edit {
            title,
            find,
            replace,
        }))
    } else if let Some((title, body)) = note_create_from(text).filter(|(_, body)| !body.is_empty())
    {
        Some(Call::Note(NoteAction::Create { title, body }))
    } else if let Some(query) = strip_prefixes(text, FIND_EN) {
        Some(Call::Note(NoteAction::Find {
            query: sentence_trim(query).to_owned(),
        }))
    } else if let Some(query) = zh_rest(text, FIND_ZH) {
        Some(Call::Note(NoteAction::Find {
            query: sentence_trim(query).to_owned(),
        }))
    } else if let Some(title) = strip_prefixes(text, READ_EN) {
        Some(Call::Note(NoteAction::Read {
            title: sentence_trim(title).to_owned(),
        }))
    } else if let Some(title) = zh_rest(text, READ_ZH) {
        Some(Call::Note(NoteAction::Read {
            title: sentence_trim(title).to_owned(),
        }))
    } else if let Some(title) = strip_prefixes(text, TRASH_EN) {
        let title = title.strip_suffix(" to trash").unwrap_or(title);
        Some(Call::Note(NoteAction::Trash {
            title: sentence_trim(title).to_owned(),
        }))
    } else if let Some(title) = zh_rest(text, TRASH_ZH) {
        Some(Call::Note(NoteAction::Trash {
            title: sentence_trim(title).to_owned(),
        }))
    } else if let Some(title) = strip_prefixes(text, RESTORE_EN) {
        Some(Call::Note(NoteAction::Restore {
            title: sentence_trim(title).to_owned(),
        }))
    } else if let Some(title) = zh_rest(text, RESTORE_ZH) {
        Some(Call::Note(NoteAction::Restore {
            title: sentence_trim(title).to_owned(),
        }))
    } else {
        None
    };
    Ok(natural.and_then(validated))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    kind: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    question: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    find: Option<String>,
    #[serde(default)]
    replace: Option<String>,
}

impl Wire {
    fn into_call(self) -> Option<Call> {
        let call = match self.kind.as_str() {
            "project"
                if self.title.is_none()
                    && self.body.is_none()
                    && self.query.is_none()
                    && self.find.is_none()
                    && self.replace.is_none() =>
            {
                Call::Project {
                    name: self.name?,
                    question: self.question.unwrap_or_default(),
                }
            }
            "note_create"
                if self.name.is_none()
                    && self.question.is_none()
                    && self.query.is_none()
                    && self.find.is_none()
                    && self.replace.is_none() =>
            {
                Call::Note(NoteAction::Create {
                    title: self.title?,
                    body: self.body?,
                })
            }
            "note_find"
                if self.name.is_none()
                    && self.question.is_none()
                    && self.title.is_none()
                    && self.body.is_none()
                    && self.find.is_none()
                    && self.replace.is_none() =>
            {
                Call::Note(NoteAction::Find { query: self.query? })
            }
            "note_read"
                if self.name.is_none()
                    && self.question.is_none()
                    && self.body.is_none()
                    && self.query.is_none()
                    && self.find.is_none()
                    && self.replace.is_none() =>
            {
                Call::Note(NoteAction::Read { title: self.title? })
            }
            "note_edit"
                if self.name.is_none()
                    && self.question.is_none()
                    && self.body.is_none()
                    && self.query.is_none() =>
            {
                Call::Note(NoteAction::Edit {
                    title: self.title?,
                    find: self.find?,
                    replace: self.replace?,
                })
            }
            "note_trash"
                if self.name.is_none()
                    && self.question.is_none()
                    && self.body.is_none()
                    && self.query.is_none()
                    && self.find.is_none()
                    && self.replace.is_none() =>
            {
                Call::Note(NoteAction::Trash { title: self.title? })
            }
            "note_restore"
                if self.name.is_none()
                    && self.question.is_none()
                    && self.body.is_none()
                    && self.query.is_none()
                    && self.find.is_none()
                    && self.replace.is_none() =>
            {
                Call::Note(NoteAction::Restore { title: self.title? })
            }
            "note_list_trash"
                if self.name.is_none()
                    && self.question.is_none()
                    && self.title.is_none()
                    && self.body.is_none()
                    && self.query.is_none()
                    && self.find.is_none()
                    && self.replace.is_none() =>
            {
                Call::Note(NoteAction::ListTrash)
            }
            _ => return None,
        };
        validated(call)
    }
}

/// Remove any inline marker fragments (for example inside a malformed reply
/// that is shown as text). Bounded so hostile text cannot force long scans.
pub(crate) fn strip_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let Some(at) = rest.find(MARKER_PREFIX) else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..at]);
        let tail = &rest[at + MARKER_PREFIX.len()..];
        match tail.find(MARKER_SUFFIX) {
            Some(end) if end <= 8192 => rest = &tail[end + MARKER_SUFFIX.len()..],
            _ => return out,
        }
    }
}

fn extract_inner(text: &str, intent: Option<&Call>) -> (String, Option<Call>) {
    let lines: Vec<&str> = text.lines().collect();
    let mut marker: Option<&str> = None;
    let mut marker_count = 0usize;
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    for line in &lines {
        let trimmed = line.trim();
        if trimmed.starts_with(MARKER_PREFIX) {
            marker_count += 1;
            marker = Some(trimmed);
        } else {
            kept.push(line);
        }
    }
    let last_is_marker = lines
        .iter()
        .rev()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim().starts_with(MARKER_PREFIX));
    let cleaned = strip_inline(&kept.join("\n")).trim_end().to_owned();
    if marker_count != 1 || !last_is_marker {
        return (cleaned, None);
    }
    let Some(line) = marker else {
        return (cleaned, None);
    };
    let Some(json) = line
        .strip_prefix(MARKER_PREFIX)
        .and_then(|value| value.strip_suffix(MARKER_SUFFIX))
    else {
        return (cleaned, None);
    };
    let Ok(wire) = serde_json::from_str::<Wire>(json) else {
        return (cleaned, None);
    };
    let Some(mut call) = wire.into_call() else {
        return (cleaned, None);
    };
    match intent {
        Some(intent) if call.matches(intent) => {
            // A generated body/question the user never stated stays a
            // reviewable draft, never presented as their literal words.
            match (&mut call, intent) {
                (
                    Call::Note(NoteAction::Create { body, .. }),
                    Call::Note(NoteAction::Create { body: stated, .. }),
                ) if stated.trim().is_empty() && !body.trim().is_empty() => {
                    *body = format!(
                        "Draft body (generated for your review, not your literal text):\n{body}"
                    );
                }
                (
                    Call::Project { question, .. },
                    Call::Project {
                        question: stated, ..
                    },
                ) if stated.trim().is_empty() && !question.trim().is_empty() => {
                    *question = format!("Draft question (generated for your review): {question}");
                }
                _ => {}
            }
            (cleaned, Some(call))
        }
        Some(_) => (cleaned, None),
        None => (cleaned, Some(call)),
    }
}

/// Strip the marker from a model answer and return the proposal only when it
/// links to the user's explicit intent for this turn. No intent, no proposal.
pub(crate) fn extract(text: &str, intent: Option<&Call>) -> (String, Option<Call>) {
    match intent {
        Some(intent) => extract_inner(text, Some(intent)),
        None => (extract_inner(text, None).0, None),
    }
}

/// Strip an already-validated canonical marker (library replies carry it back
/// to the UI in the answer text; storage and history always use the clean text).
pub(crate) fn extract_any(text: &str) -> (String, Option<Call>) {
    extract_inner(text, None)
}

/// The canonical final line for a validated call.
pub(crate) fn marker(call: &Call) -> String {
    let json = match call {
        Call::Project { name, question } => serde_json::json!({
            "kind": "project", "name": name, "question": question
        }),
        Call::Note(NoteAction::Find { query }) => serde_json::json!({
            "kind": "note_find", "query": query
        }),
        Call::Note(NoteAction::Read { title }) => serde_json::json!({
            "kind": "note_read", "title": title
        }),
        Call::Note(NoteAction::Create { title, body }) => serde_json::json!({
            "kind": "note_create", "title": title, "body": body
        }),
        Call::Note(NoteAction::Edit {
            title,
            find,
            replace,
        }) => serde_json::json!({
            "kind": "note_edit", "title": title, "find": find, "replace": replace
        }),
        Call::Note(NoteAction::Trash { title }) => serde_json::json!({
            "kind": "note_trash", "title": title
        }),
        Call::Note(NoteAction::Restore { title }) => serde_json::json!({
            "kind": "note_restore", "title": title
        }),
        Call::Note(NoteAction::ListTrash) => serde_json::json!({
            "kind": "note_list_trash"
        }),
    };
    format!(
        "{MARKER_PREFIX}{}{MARKER_SUFFIX}",
        serde_json::to_string(&json).unwrap_or_default()
    )
}
