use crate::{Candidate, Field, arxiv_id};
use rd_core::{DeskError, Result};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, ops::Range, str::FromStr};
use yaml_edit::{Document, YamlFile};

/// Reading status is independent of proposal and execution status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadState {
    #[default]
    Unread,
    Paused,
    Read,
}

impl ReadState {
    /// Label used for library filters.
    pub fn label(self) -> &'static str {
        match self {
            Self::Unread => rd_core::tr!("Unread", "未读"),
            Self::Paused => rd_core::tr!("Paused", "挂起"),
            Self::Read => rd_core::tr!("Read", "已读"),
        }
    }

    /// Stored vault convention; changing a flag does not change this field.
    pub fn yaml(self) -> &'static str {
        match self {
            Self::Unread => "待精读",
            Self::Paused => "已略读",
            Self::Read => "已精读",
        }
    }
}

/// Read-only projection of a note's recognized fields, never used to serialize a whole document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metadata {
    pub candidate: Candidate,
    pub project: Option<String>,
    pub status: Option<ReadState>,
    pub tags: Vec<String>,
}

fn header(text: &str) -> Result<Option<Range<usize>>> {
    let start = text.len() - text.trim_start_matches('\u{feff}').len();
    let mut lines = text[start..].split_inclusive('\n');
    let Some(line) = lines.next() else {
        return Ok(None);
    };
    if line.trim_end() != "---" {
        return Ok(None);
    }
    let start = start + line.len();
    let mut end = start;
    for line in lines {
        if matches!(line.trim_end(), "---" | "...") {
            return Ok(Some(start..end));
        }
        end += line.len();
    }
    Err(DeskError::Invalid(rd_core::tr!("Missing closing YAML delimiter. Edit the source text.", "YAML 缺少结束分隔线，请编辑原文").into()))
}

fn parse(body: &str) -> Result<Document> {
    if body.trim().is_empty() {
        return Ok(Document::new_mapping());
    }
    let file = YamlFile::from_str(body)
        .map_err(|e| DeskError::Invalid(rd_core::trf!("Could not parse YAML. Edit the source text: {e}", "YAML 解析失败，请编辑原文：{e}")))?;
    let doc = file
        .document()
        .filter(|d| d.as_mapping().is_some() && file.documents().count() == 1)
        .ok_or_else(|| DeskError::Invalid(rd_core::tr!("YAML must contain one mapping. Edit the source text.", "YAML 需为单个字段表，请编辑原文").into()))?;
    let mut keys = HashSet::new();
    for k in doc.keys() {
        if let Some(key) = k.as_scalar()
            && !keys.insert(key.as_string())
        {
            return Err(DeskError::Invalid(rd_core::trf!(
                "Duplicate YAML field {}. Edit the source text.",
                "YAML 字段 {} 重复，请编辑原文",
                key.as_string()
            )));
        }
    }
    Ok(doc)
}

fn scalar(doc: &Document, key: &str) -> String {
    let Some(value) = doc.get(key) else {
        return String::new();
    };
    if matches!(value.to_string().trim(), "null" | "Null" | "NULL" | "~") {
        return String::new();
    }
    value
        .as_scalar()
        .map(|s| s.as_string().trim().to_owned())
        .unwrap_or_default()
}

fn list(doc: &Document, key: &str) -> Vec<String> {
    if let Some(seq) = doc.get_sequence(key) {
        return seq
            .values()
            .filter_map(|item| item.as_scalar().map(|s| s.as_string().trim().to_string()))
            .filter(|v| !v.is_empty())
            .collect();
    }
    scalar(doc, key)
        .split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Read only the fenced YAML header; missing front matter is valid Markdown.
pub fn metadata(text: &str) -> Result<Metadata> {
    let Some(range) = header(text)? else {
        return Ok(Metadata::default());
    };
    let doc = parse(&text[range])?;
    let mut candidate = Candidate::default();
    for field in Field::ALL {
        *field.edit(&mut candidate) = scalar(&doc, field.name());
    }
    if doc.is_sequence("authors") {
        candidate.authors = list(&doc, "authors").join(" and ");
    }
    if candidate.arxiv.is_empty() {
        candidate.arxiv = arxiv_id(&scalar(&doc, "alphaxiv_url")).unwrap_or_default();
    }
    candidate.key = scalar(&doc, "cite_key");
    if candidate.key.is_empty() {
        candidate.key = scalar(&doc, "bibtex_key");
    }
    // Front matter is the storage for scanned notes; recognize once here so
    // every snapshot facet reads the same stored kind/rank as imported papers.
    candidate.recognize_venue();
    let project = scalar(&doc, "project");
    let status = match scalar(&doc, "status").as_str() {
        "已精读" | "已读" => Some(ReadState::Read),
        "已略读" | "挂起" => Some(ReadState::Paused),
        "待精读" | "未读" => Some(ReadState::Unread),
        _ => None,
    };
    let mut tags = list(&doc, "domain_tags");
    for tag in list(&doc, "tags") {
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    Ok(Metadata {
        candidate,
        status,
        tags,
        project: (!project.is_empty()).then_some(project),
    })
}

/// Patch only the selected YAML value using its CST byte range. Preserve all unrelated bytes.
/// Ambiguous, aliased or multi-line values require a raw edit rather than losing comments.
pub fn set_field(text: &str, key: &str, value: &str) -> Result<String> {
    if key.is_empty()
        || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || value.contains(['\n', '\r', '\0'])
    {
        return Err(DeskError::Invalid(rd_core::tr!("Enter the field value on one line.", "请填写单行字段值").into()));
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let replacement = if matches!(value, "已精读" | "待精读" | "已略读")
        || (key == "year" && value.len() == 4 && value.bytes().all(|b| b.is_ascii_digit()))
    {
        value.to_string()
    } else {
        serde_json::to_string(value)?
    };
    let mut output = text.to_owned();
    if let Some(range) = header(text)? {
        let doc = parse(&text[range.clone()])?;
        if let Some(node) = doc.get(key) {
            let pos = node.byte_range();
            let start = range.start + pos.start as usize;
            let end = range.start + pos.end as usize;
            let source = text
                .get(start..end)
                .filter(|s| end <= range.end && *s == node.to_string())
                .ok_or_else(|| DeskError::Conflict(rd_core::tr!("The field moved. Reopen the note.", "字段位置已变化，请重新打开笔记").into()))?;
            if !node.is_scalar() || source.contains(['\r', '\n']) || source.is_empty() {
                return Err(DeskError::Invalid(rd_core::tr!("Use the source editor for complex fields.", "复杂字段请使用原文编辑器").into()));
            }
            output.replace_range(start..end, &replacement);
        } else if doc.contains_key(key) {
            return Err(DeskError::Invalid(rd_core::tr!("Use the source editor for empty fields.", "空值字段请使用原文编辑器").into()));
        } else {
            output.insert_str(range.end, &format!("{key}: {replacement}{eol}"));
        }
    } else {
        let start = if text.starts_with('\u{feff}') { 3 } else { 0 };
        output.insert_str(start, &format!("---{eol}{key}: {replacement}{eol}---{eol}"));
    }
    let range = header(&output)?.ok_or_else(|| DeskError::Invalid(rd_core::tr!("No YAML fields were generated.", "未生成 YAML 字段").into()))?;
    if scalar(&parse(&output[range])?, key) != value.trim() {
        return Err(DeskError::Invalid(
            rd_core::tr!("The field value cannot be preserved safely. Edit the source text.", "字段内容无法安全往返，请编辑原文").into(),
        ));
    }
    Ok(output)
}
