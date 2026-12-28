//! Recognize a single complete request, not a keyword inside a question, quote or second task.
//! This only selects a local preview; the paper set always comes from the conversation.
use super::{invalid, Action, Panel, Range};
use rd_core::{tr, Result};
use regex::Regex;
use std::sync::LazyLock;

const EN: &str = r"(?:(?:can|could|would)\s+you\s+)?(?:please\s+)?(?:help\s+me\s+)?";
const PAPERS: &str = r"(?:(?:the|my|these|this|our|all)\s+)?(?:(?:selected|attached|current)\s+)?(?:papers?|articles?|publications?|preprints?|references?|library)";
const ZH: &str = r"(?:能否|可以|麻烦|请)?(?:帮我|帮忙|给我)?\s*";
const DOCS: &str = r"(?:我的?)?(?:当前|库里|库中|文献库中)?(?:(?:选中|已选|所选|勾选)的?)?(?:这些|这几篇|这批|这篇|这份|全部|所有|全库)?(?:论文|文献库?|预印本|文章|arxiv\s*论文)";

static ORGANIZE: LazyLock<Regex> = LazyLock::new(|| {
    let by = r"(?:按(?:照)?(?:研究)?(?:主题|方向|领域|方法|类别|内容|关键词))?";
    let task = r"(?:整理|归类|分类|分组|打标签|添加标签)(?:一下)?(?:[，、]?(?:并且|并|和|及|与)?(?:分类|分组|打标签|添加标签))?";
    Regex::new(&format!(r"(?ix)\A(?:
        {EN}(?:
            (?:organi[sz]e|categori[sz]e|classify|group|tag|sort)(?:\s+and\s+tag)?\s+{PAPERS}
            (?:\s+(?:by|into)\s+(?:research\s+)?(?:topics?|areas?|themes?|categories|subjects?|fields?|methods?))?
            (?:\s+and\s+(?:suggest|add|assign)\s+tags)?
          | (?:suggest|recommend|add|assign)\s+(?:categories(?:\s+and\s+tags)?|tags)(?:\s+(?:for|to)\s+{PAPERS})?
        )
      | {ZH}(?:
            {by}{task}{DOCS}(?:[，、,]?(?:并|并且)?{by}{task})?
          | {by}(?:把|将|给|为|对)?{DOCS}(?:进行)?{by}{task}
          | (?:给|为)?(?:{DOCS})?(?:建议|推荐)(?:分类(?:和|与|及)?标签|标签|分类)
        )(?:吧|吗)?
    )\z")).unwrap()
});

// Only recognize a literal DOI as the complete object of an explicit lookup.
static DOI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:https?://doi\.org/)?10\.[0-9]{4,9}/[-a-z0-9._;()/:]+$").unwrap()
});
static VERIFY: LazyLock<Regex> = LazyLock::new(|| {
    let publication = r"(?:publication\s+(?:status|records?|details|venues?)|venues?|dois?)(?:\s+and\s+(?:dois?|venues?))?";
    let check = r"(?:查查|查|查询|查看|核查|核实|核对|确认|验证|检查|看看|找找|找)(?:一?下)?\s*";
    let field = r"(?:正式)?(?:(?:发表|出版)(?:状态|情况|信息|记录|刊会|会议|期刊)|刊会|doi)(?:\s*(?:和|与|及|、)\s*doi)?";
    let published = r"(?:已经|已)?(?:正式)?(?:发表|出版|被录用|录用)了?";
    Regex::new(&format!(r"(?ix)\A(?:
        {EN}(?:
            (?:check|verify|confirm|look\s+up|find)\s+(?:
                (?:the\s+)?{publication}(?:\s+(?:of|for)\s+{PAPERS})?
              | {PAPERS}(?:'s|’s|'|’)?\s+{publication}
              | (?:(?:if|whether)\s+)?{PAPERS}\s+(?:have\s+been|has\s+been|are|is|were|was)\s+(?:formally\s+)?published(?:\s+yet)?
              | (?:(?:these|the|my|selected|this)\s+)*preprints?
            )
          | (?:has|have)\s+{PAPERS}\s+been\s+(?:formally\s+)?published(?:\s+yet)?
          | which\s+(?:of\s+)?{PAPERS}\s+(?:have\s+been|are|were)\s+(?:formally\s+)?published
          | (?:is|are|was|were)\s+{PAPERS}\s+(?:formally\s+)?published
        )
      | {ZH}(?:
            {check}(?:(?:{DOCS})?的?\s*{field}|(?:这些|这篇|选中的?)?预印本)
          | (?:{check})?{DOCS}(?:(?:是否|有没有|有无|是不是|有哪些){published}|{published}(?:吗|没有|没))
          | {DOCS}的?(?:正式)?(?:发表|出版)状态(?:如何|怎么样)
        )
    )\z")).unwrap()
});

fn sentence(text: &str) -> &str {
    text.trim_end_matches(['.', '?', '!', '。', '？', '！'])
        .trim_end()
}

pub(super) fn action(text: &str) -> Action {
    if text == "/verify" {
        return Action::Verify;
    }
    if text.split_whitespace().next() == Some("/organize") {
        return Action::Organize;
    }
    if text.is_empty() || text.len() > 512 || text.contains(['\r', '\n']) {
        return Action::Question;
    }
    let text = sentence(text);
    if ORGANIZE.is_match(text) {
        return Action::Organize;
    }
    let request = DOI.find(text).map_or(text, |id| {
        text[..id.start()].trim_end_matches([' ', ':', '：'])
    });
    if VERIFY.is_match(request) {
        Action::Verify
    } else {
        Action::Question
    }
}

pub(super) fn attached(query: &str) -> bool {
    static ATTACHED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\battached\b|(?:已附加|所附加|已附|所附|附上|附件中|已引用)的?(?:论文|文献|预印本|文章)",
        )
        .unwrap()
    });
    ATTACHED.is_match(query)
}

/// Literal [P…] paper citations in the request. Unlike wording, these tokens
/// stay recognizable after the user edits prose around them, in both
/// languages; removing the tokens is what makes a sourceless rewording safe.
pub(super) fn paper_refs(query: &str) -> bool {
    static REFS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[P(?:[0-9]+|…|\.\.\.)\]").unwrap());
    REFS.is_match(query)
}

pub(super) fn preprints(query: &str) -> bool {
    static PREPRINT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)preprints?|预印本|arxiv").unwrap());
    PREPRINT.is_match(query)
}

/// A textual reference to the table can narrow the displayed scope, never widen it.
pub(super) fn selected(query: &str, panel: &Panel, range: Range) -> bool {
    static SELECTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)
            \bselected\s+(?:(?:research|arxiv|journal|conference)\s+)?(?:papers?|preprints?|publications?|articles?|references?|records?|studies|works?|items?|results?|documents?)\b
          | \b(?:the|my|current)\s+selection(?:[.?!]?\z|\s+(?:of\s+papers|by|for|in)\b)
          | \b(?:papers|preprints|articles|records)\s+(?:i|we|you)(?:\s+have)?\s+selected\b
          | (?:所选|选中|已选|勾选)(?:的|了)?(?:这些|这几篇|这批|这篇)?(?:论文|文献|文章|预印本|资料|条目|记录|结果)
        ").unwrap()
    });
    static THESE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bthese\s+(?:papers|preprints|publications|articles|references|records|studies|documents)\b|(?:这些|这几篇|这批)(?:文献|论文|文章|预印本)").unwrap()
    });
    SELECTED.is_match(query)
        || (range == Range::All && !panel.selection.is_empty() && THESE.is_match(query))
}

pub(super) fn singular(query: &str) -> bool {
    static ONE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:this|current)\s+(?:paper|preprint|article|publication|reference)\b|这篇|这份(?:论文|文献|预印本|文章)|当前(?:论文|文献|预印本|文章)").unwrap()
    });
    ONE.is_match(query)
}

/// A bare status check keeps the legacy preprint-only behavior in the full library.
/// A literal DOI is a filter, never an extra record or a free-form network query.
pub(super) fn publication_filter(
    query: &str,
    bounded: bool,
) -> Result<impl Fn(&rd_library::Candidate, bool) -> bool + use<>> {
    static ASKS_DOI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)doi").unwrap());
    let specific = DOI
        .find(sentence(query))
        .and_then(|v| rd_library::normalize_doi(v.as_str()));
    let preprints = query.is_empty() || preprints(query);
    if !bounded && !preprints && specific.is_none() && ASKS_DOI.is_match(query) {
        return Err(invalid(tr!(
            "Select papers or specify a DOI to check.",
            "请先选择要核对的论文或指定 DOI。"
        )));
    }
    // An unambiguous title is sufficient for the verifier's exact-title fallback. Never
    // broaden an explicit preprint or identifier query, or submit a batch of guessed titles.
    let by_title = !preprints && !ASKS_DOI.is_match(query);
    Ok(move |record: &rd_library::Candidate, single: bool| {
        if let Some(doi) = &specific {
            return rd_library::normalize_doi(&record.doi).as_ref() == Some(doi);
        }
        rd_library::is_preprint(record)
            || (!preprints && bounded && rd_library::normalize_doi(&record.doi).is_some())
            || (by_title
                && single
                && record.title.len() <= 2048
                && record.title.chars().any(char::is_alphanumeric)
                && !record.title.chars().any(char::is_control)
                && crate::flow::library::assistant::protocol::check_text(&record.title).is_ok())
    })
}
