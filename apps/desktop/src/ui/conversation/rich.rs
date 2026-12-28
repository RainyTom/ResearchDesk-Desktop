// Render untrusted Markdown as inert, selectable egui text.
mod table;

use crate::flow::library::assistant::protocol::check_text;
use crate::ui::theme::typography::{self, Reading};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Frame, Label, Margin, Ui};
use egui::{
    FontFamily,
    cache::{ComputerMut, FrameCache},
};
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use rd_core::tr;
use std::{ops::Range, sync::Arc};
use table::Table;

#[derive(Default)]
struct Typesetter;
type Paragraphs = Arc<[Paragraph]>;

/// Byte ranges in the typeset paragraph, restricted to literal IDs in Markdown prose.
pub(crate) struct Paragraph {
    pub(crate) job: Arc<LayoutJob>,
    pub(crate) markers: Vec<Range<usize>>,
    pub(crate) soft_breaks: Vec<usize>,
    pub(crate) code: bool,
    pub(crate) row_label: Option<Arc<str>>,
    pub(crate) inert: bool,
    copy_safe: bool,
    table: Option<Box<Table>>,
    gap: f32,
}

impl Paragraph {
    /// A table has no continuous claim text: each cell is an independent source scope.
    pub(crate) fn claim_cells(&self) -> Option<impl Iterator<Item = &Paragraph>> {
        self.table.as_ref().map(|table| table.claim_cells())
    }
}
impl ComputerMut<(&str, bool, Reading), Paragraphs> for Typesetter {
    fn compute(&mut self, (source, dark, reading): (&str, bool, Reading)) -> Paragraphs {
        build(source, dark, reading).into()
    }
}

pub(crate) fn paragraphs(ui: &mut egui::Ui, source: &str) -> Paragraphs {
    let dark = ui.visuals().dark_mode;
    let reading = typography::reading(ui.ctx());
    ui.memory_mut(|memory| {
        Arc::clone(
            memory
                .caches
                .cache::<FrameCache<Paragraphs, Typesetter>>()
                .get((source, dark, reading)),
        )
    })
}

/// Literal user or source text, with the same point size and leading as Markdown.
pub(crate) fn prose(ui: &egui::Ui, text: &str) -> egui::RichText {
    let reading = typography::reading(ui.ctx());
    egui::RichText::new(text)
        .font(FontId::proportional(reading.size()))
        .line_height(Some(reading.line()))
}

pub(crate) fn answer(ui: &mut egui::Ui, source: &str) {
    render(ui, source, label);
}

fn label(ui: &mut Ui, paragraph: &Paragraph) {
    ui.add(
        Label::new(Arc::clone(&paragraph.job))
            .wrap()
            .selectable(true),
    );
}

fn toolbar(ui: &mut Ui, title: &str, action: &str, safe: bool, copy: impl FnOnce() -> String) {
    ui.horizontal_wrapped(|ui| {
        ui.weak(title);
        let response = ui.add_enabled(safe, egui::Button::new(action).small().wrap());
        if !safe {
            response.on_disabled_hover_text(tr!(
                "Copy unavailable for private content.",
                "内容可能包含敏感信息，已禁用复制。"
            ));
        } else if response.clicked() {
            ui.ctx().copy_text(copy());
        }
    });
}

/// Same block layout for plain, live and archived replies. Only the caller knows
/// which literal source tokens may open evidence in the current conversation.
pub(crate) fn render(ui: &mut Ui, source: &str, mut text: impl FnMut(&mut Ui, &Paragraph)) {
    let paragraphs = paragraphs(ui, source);
    if paragraphs.is_empty() && !source.trim().is_empty() {
        // Never revive an image URL, HTML comment or hidden payload as fallback prose.
        ui.weak(tr!("No displayable text.", "没有可显示的正文。"));
    }
    for (i, paragraph) in paragraphs.iter().enumerate() {
        if i != 0 {
            ui.add_space(paragraph.gap);
        }
        if let Some(table) = &paragraph.table {
            table.show(ui, &mut text);
        } else if paragraph.code {
            Frame::NONE
                .fill(ui.visuals().text_color().linear_multiply(0.045))
                .stroke(ui.visuals().window_stroke())
                .corner_radius(8)
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.take_available_width();
                    toolbar(
                        ui,
                        tr!("Code", "代码"),
                        tr!("Copy code", "复制代码"),
                        paragraph.copy_safe,
                        || paragraph.job.text.clone(),
                    );
                    ui.add_space(2.);
                    label(ui, paragraph);
                });
        } else {
            text(ui, paragraph);
        }
    }
}

fn marker_length(source: &str, start: usize) -> Option<usize> {
    let before = &source[..start];
    if before.ends_with(['[', '【', '［', '\\']) {
        return None;
    }
    let token = &source[start..];
    let digits = token.strip_prefix('[')?.strip_prefix(['E', 'P', 'S'])?;
    let n = digits.bytes().take_while(u8::is_ascii_digit).count();
    let after = digits[n..].strip_prefix(']')?;
    (n > 0 && !after.starts_with([']', '】', '］', '('])).then_some(n + 3)
}

#[derive(Default)]
struct ParagraphBuilder {
    out: Vec<Paragraph>,
    job: LayoutJob,
    markers: Vec<Range<usize>>,
    soft_breaks: Vec<usize>,
    table: Option<Box<Table>>,
    nodes: usize,
    link: bool,
    prefix: Option<String>,
    lists: Vec<Option<u64>>,
    bold: u32,
    italic: u32,
    quote: usize,
    suppress: usize,
    heading: Option<f32>,
    code_block: bool,
    dark: bool,
    reading: Reading,
}

impl ParagraphBuilder {
    fn fmt(&self, code: bool) -> TextFormat {
        let body = self.reading.size();
        let heading = self.heading.unwrap_or(body);
        let size = if code { self.reading.code() } else { heading };
        // Inline code shares its surrounding line box, including inside headings.
        let line_height = if self.code_block {
            (size * 1.6).round()
        } else {
            self.reading.line() + (heading - body)
        };
        let family = if code {
            FontFamily::Monospace
        } else if self.bold > 0 || self.heading.is_some() {
            FontFamily::Name(std::sync::Arc::from("semibold"))
        } else {
            FontFamily::Proportional
        };
        let (fg, code_fg, code_bg) = if self.dark {
            (
                Color32::from_rgb(237, 237, 237),
                Color32::from_rgb(255, 213, 157),
                Color32::from_rgb(64, 64, 64),
            )
        } else {
            (
                Color32::from_rgb(41, 41, 41),
                Color32::from_rgb(122, 26, 26),
                Color32::from_rgb(238, 238, 238),
            )
        };
        TextFormat {
            font_id: FontId::new(size, family),
            line_height: Some(line_height),
            color: if code { code_fg } else { fg },
            background: if code && !self.code_block {
                code_bg
            } else {
                Color32::TRANSPARENT
            },
            italics: self.italic > 0,
            ..Default::default()
        }
    }
    fn append(&mut self, text: &str, code: bool) {
        if self.suppress > 0 || text.is_empty() {
            return;
        }
        if self.job.sections.is_empty() {
            if self.code_block || self.table.is_some() {
                self.prefix = None;
            } else {
                let mut p = "│ ".repeat(self.quote.min(4));
                if let Some(x) = self.prefix.take() {
                    p.push_str(&x);
                }
                if !p.is_empty() {
                    self.job.append(&p, 0., self.fmt(false));
                }
            }
        }
        self.job.append(text, 0., self.fmt(code));
    }
    fn take(&mut self) -> Paragraph {
        self.markers.retain(|range| {
            self.job.text.get(range.clone()).is_some()
                && marker_length(&self.job.text, range.start) == Some(range.len())
        });
        Paragraph {
            row_label: None,
            inert: self.code_block,
            copy_safe: !self.code_block || check_text(&self.job.text).is_ok(),
            job: Arc::new(std::mem::take(&mut self.job)),
            markers: std::mem::take(&mut self.markers),
            soft_breaks: std::mem::take(&mut self.soft_breaks),
            code: self.code_block,
            table: None,
            gap: if self.heading.is_some() {
                11.
            } else if self.quote > 0 || self.code_block {
                7.
            } else if !self.lists.is_empty() {
                2.
            } else {
                5.
            },
        }
    }

    fn flush(&mut self) {
        if self.table.is_none() && !self.job.sections.is_empty() {
            self.nodes += 1 + self.markers.len();
            let paragraph = self.take();
            self.out.push(paragraph);
        }
    }
}

pub(crate) fn build(source: &str, dark: bool, reading: Reading) -> Vec<Paragraph> {
    let options = Options::ENABLE_MATH | Options::ENABLE_TABLES;
    let mut r = ParagraphBuilder {
        dark,
        reading,
        ..Default::default()
    };
    let mut events = Parser::new_ext(source, options).into_offset_iter();
    let mut table_start = 0;
    let mut table_budget = 2048usize;
    let mut table_nodes = 0;
    while let Some((event, span)) = events.next() {
        match event {
            Event::Start(Tag::Table(alignments)) => {
                r.flush();
                table_start = span.start;
                table_nodes = 0;
                r.table = Some(Box::new(Table::new(alignments)));
            }
            Event::Start(Tag::TableHead) => r.bold += 1,
            Event::End(TagEnd::TableHead) => r.bold -= 1,
            Event::End(TagEnd::TableCell) => {
                let cell = r.take();
                table_nodes += 1 + cell.markers.len();
                if table_nodes <= table_budget {
                    r.table.as_mut().unwrap().push(cell);
                } else {
                    // Skip padded cells without allocating layouts. The remaining
                    // parser stream still owns the surrounding prose and fences.
                    r.table = None;
                    let mut end = span.end;
                    for (skipped, range) in events.by_ref() {
                        if matches!(skipped, Event::End(TagEnd::TableHead)) {
                            r.bold -= 1;
                        }
                        if matches!(skipped, Event::End(TagEnd::Table)) {
                            end = range.end;
                            break;
                        }
                    }
                    r.out
                        .extend(overflow(&source[table_start..end], dark, reading));
                }
            }
            Event::End(TagEnd::Table) => {
                table_budget -= table_nodes;
                let mut table = r.table.take().unwrap();
                table.prepare();
                let mut block = r.take();
                block.table = Some(table);
                block.gap = 8.;
                r.out.push(block);
            }
            Event::Start(Tag::Link { .. }) => r.link = true,
            Event::End(TagEnd::Link) => r.link = false,
            Event::Start(Tag::Paragraph) => r.flush(),
            Event::Start(Tag::Heading { level, .. }) => {
                r.flush();
                let scale = match level {
                    HeadingLevel::H1 => 1.5,
                    HeadingLevel::H2 => 1.25,
                    HeadingLevel::H3 => 1.125,
                    HeadingLevel::H4 => 1.0625,
                    _ => 1.0,
                };
                r.heading = Some((reading.size() * scale).round());
            }
            Event::Start(Tag::BlockQuote(_)) => {
                r.flush();
                r.quote += 1;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                r.flush();
                r.code_block = true;
            }
            Event::Start(Tag::HtmlBlock) => r.suppress += 1,
            Event::Start(Tag::List(start)) => r.lists.push(start),
            Event::Start(Tag::Item) => {
                r.flush();
                let indent = "  ".repeat(r.lists.len().saturating_sub(1).min(8));
                let p = match r.lists.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{indent}{n}. ");
                        *n += 1;
                        s
                    }
                    _ => format!("{indent}• "),
                };
                r.prefix = Some(p);
            }
            Event::Start(Tag::Emphasis) => r.italic += 1,
            Event::Start(Tag::Strong) => r.bold += 1,
            Event::Start(Tag::Image { .. }) => r.suppress += 1,
            Event::End(TagEnd::Paragraph) => r.flush(),
            Event::End(TagEnd::Heading(_)) => {
                r.flush();
                r.heading = None;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                r.quote = r.quote.saturating_sub(1);
                r.flush();
            }
            Event::End(TagEnd::CodeBlock) => {
                r.flush();
                r.code_block = false;
            }
            Event::End(TagEnd::HtmlBlock) => r.suppress = r.suppress.saturating_sub(1),
            Event::End(TagEnd::List(_)) => {
                r.lists.pop();
                r.flush();
            }
            Event::End(TagEnd::Item) => {
                r.prefix = None;
                r.flush();
            }
            Event::End(TagEnd::Emphasis) => r.italic = r.italic.saturating_sub(1),
            Event::End(TagEnd::Strong) => r.bold = r.bold.saturating_sub(1),
            Event::End(TagEnd::Image) => r.suppress = r.suppress.saturating_sub(1),
            Event::Text(text) => {
                r.append(&text, r.code_block);
                if r.code_block || r.suppress != 0 || r.link || source[span.clone()] != *text {
                    continue;
                }
                // CommonMark may return "[", "E1", "]" in separate text events.
                // Check the original bytes so entities, code and links cannot invent IDs.
                let base = r.job.text.len() - text.len();
                for (offset, _) in text.match_indices('[') {
                    if let Some(len) = marker_length(source, span.start + offset) {
                        let start = base + offset;
                        r.markers.push(start..start + len);
                    }
                }
            }
            Event::Code(text) => r.append(&text, true),
            Event::InlineMath(text) => {
                r.append("$", false);
                r.append(&text, false);
                r.append("$", false);
            }
            Event::DisplayMath(text) => {
                r.flush();
                r.append("$$", false);
                r.append(&text, false);
                r.append("$$", false);
                r.flush();
            }
            Event::SoftBreak if r.suppress == 0 => {
                r.append(" ", false);
                r.soft_breaks.push(r.job.text.len() - 1);
            }
            Event::HardBreak => r.append("\n", false),
            Event::Rule => {
                r.flush();
                r.append("---", false);
                r.flush();
            }
            Event::FootnoteReference(name) => {
                r.append("[", false);
                r.append(&name, false);
                r.append("]", false);
            }
            Event::TaskListMarker(checked) => {
                r.append(if checked { "[x] " } else { "[ ] " }, false)
            }
            _ => {}
        }
        if r.table.is_none() && r.nodes + r.markers.len() > 2048 {
            return overflow(source, dark, reading);
        }
    }
    r.flush();
    r.out
}

/// Keep oversized replies readable as a single inert text flow, without
/// re-enabling references, images, HTML or hidden link destinations.
fn overflow(source: &str, dark: bool, reading: Reading) -> Vec<Paragraph> {
    let mut r = ParagraphBuilder {
        dark,
        reading,
        ..Default::default()
    };
    let mut visible = String::new();
    for event in Parser::new_ext(source, Options::ENABLE_MATH) {
        match event {
            Event::Start(Tag::Image { .. }) => r.suppress += 1,
            Event::End(TagEnd::Image) => r.suppress -= 1,
            Event::Text(s) | Event::Code(s) | Event::InlineMath(s) | Event::DisplayMath(s)
                if r.suppress == 0 =>
            {
                visible.push_str(&s)
            }
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_) | TagEnd::CodeBlock,
            ) => visible.push('\n'),
            _ => {}
        }
    }
    r.append(&visible, false);
    r.flush();
    for block in &mut r.out {
        block.inert = true;
    }
    r.out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn text_of(jobs: &[Paragraph]) -> String {
        jobs.iter().map(|j| j.job.text.as_str()).collect()
    }
    #[test]
    fn reading_change_reflows_cached_markdown_without_moving_literal_markers() {
        use crate::ui::theme::{self, typography::Face};

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let source = "## Results\n\n> 中文 **graph** [S2] `[E3]`\n> 下一行 [P4]";
        for reading in [Reading::Standard, Reading::ExtraLarge] {
            typography::apply(&ctx, Face::Windows, reading);
            ctx.run_ui(Default::default(), |ui| {
                let jobs = paragraphs(ui, source);
                let heading = &jobs[0].job.sections[0].format;
                let body = &jobs[1];
                let first = &body.job.sections[0].format;
                assert_eq!(first.font_id, FontId::proportional(reading.size()));
                assert_eq!(first.line_height, Some(reading.line()));
                assert!(heading.font_id.size > first.font_id.size);
                let code = body
                    .job
                    .sections
                    .iter()
                    .find(|s| s.format.font_id.family == FontFamily::Monospace)
                    .unwrap();
                assert_eq!(code.format.font_id.size, reading.code());
                assert_eq!(code.format.line_height, first.line_height);
                let markers: Vec<_> = body
                    .markers
                    .iter()
                    .map(|range| &body.job.text[range.clone()])
                    .collect();
                assert_eq!(markers, ["[S2]", "[P4]"]);
                assert_eq!(&body.job.text[body.soft_breaks[0]..], " 下一行 [P4]");
            })
            .drop_without_applying_deltas();
        }
    }

    #[test]
    fn mixed_cjk_code_bold_and_citations() {
        let jobs = build(
            "你好 **重点** `代码(code)` [S1][P1][E2] 尾\n\n```\nblock_code\n```",
            false,
            Reading::Standard,
        );
        let text = text_of(&jobs);
        assert!(text.contains("你好 "));
        assert!(text.contains("重点"));
        assert!(text.contains("代码(code)"));
        assert!(text.contains("[S1][P1][E2]"));
        assert!(
            jobs.iter()
                .flat_map(|j| j.job.sections.iter())
                .any(|s| s.format.font_id.family == FontFamily::Name("semibold".into()))
        );
        assert!(
            jobs.iter()
                .flat_map(|j| j.job.sections.iter())
                .any(|s| s.format.font_id.family == FontFamily::Monospace
                    && s.format.background != Color32::TRANSPARENT)
        );
        assert!(text.contains("block_code"));
    }
    #[test]
    fn comparable_columns_draw_signed_zero_based_bars_but_mixed_units_and_gaps_do_not() {
        let source = concat!(
            "| 方法 | 变化 | Latency | Mixed | Invalid |\n",
            "| :--- | ---: | ---: | ---: | ---: |\n",
            "| Alpha | -25% | 2 ms | 1 s | NaN |\n",
            "| Beta | +50% | 8 ms | 200 ms | 1e999 |\n",
            "| Gamma | — | 0 ms | 7 ms | 4 |",
        );
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1050., 680.),
                )),
                ..Default::default()
            },
            |ui| answer(ui, source),
        );
        let label = |text: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| {
                    let egui::Shape::Text(t) = &shape.shape else {
                        return None;
                    };
                    (t.galley.text() == text).then_some(t)
                })
                .unwrap()
        };
        let value = label("-25%");
        assert_eq!(
            value.galley.job.sections[0].format.font_id.family,
            FontFamily::Monospace
        );
        let right = |text: &str| {
            let t = label(text);
            t.galley.mesh_bounds.translate(t.pos.to_vec2()).right()
        };
        assert!((right("-25%") - right("+50%")).abs() < 3.);
        let bars: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let egui::Shape::Rect(r) = &shape.shape else {
                    return None;
                };
                (r.rect.height() <= 5. && r.rect.width() > 12. && r.fill != Color32::TRANSPARENT)
                    .then_some(r.rect)
            })
            .collect();
        assert_eq!(bars.len(), 4, "{bars:?}");
        let [neg, fast, pos, slow] = bars[..] else {
            unreachable!()
        };
        assert!((neg.right() - pos.left()).abs() < 1.);
        assert!((pos.width() / neg.width() - 2.).abs() < 0.05);
        assert!((slow.width() / fast.width() - 4.).abs() < 0.1);
        assert!(slow.right() <= right("8 ms") + 4.);
        output.drop_without_applying_deltas();
    }

    #[test]
    fn separate_unit_column_requires_one_explicit_scale_before_drawing_bars() {
        let ctx = egui::Context::default();
        crate::ui::theme::install(&ctx);
        for (header, unit, expected) in [
            ("Unit", "ms", 0),
            ("单位", "ms", 0),
            ("Units", "", 0),
            ("单位", "—", 0),
            ("UNIT", "s", 2),
        ] {
            let source =
                format!("| Latency | {header} |\n| --- | --- |\n| 2 | s |\n| 5 | {unit} |");
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(680., 400.),
                    )),
                    ..Default::default()
                },
                |ui| answer(ui, &source),
            );
            let bars = output.shapes.iter().filter(|s| matches!(&s.shape,
                egui::Shape::Rect(r) if r.rect.height() <= 5. && r.rect.width() > 12. && r.fill != Color32::TRANSPARENT
            )).count();
            assert_eq!(bars, expected, "{source}");
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn code_fences_containing_tables_and_invalid_delimiters_stay_literal() {
        let jobs = build(
            "~~~markdown\n| a | b |\n|---|---|\n| [E2] | 3% |\n~~~\n\n| name | score |\n| invalid | --- |\n| A | 2 |",
            false,
            Reading::Standard,
        );
        assert!(jobs[0].code && jobs[0].markers.is_empty());
        assert!(jobs[0].job.text.contains("| [E2] | 3% |"));
        assert!(jobs[1].job.text.contains("| invalid | --- |"));
    }

    #[test]
    fn oversized_padded_rows_stay_readable_without_creating_hidden_backlinks() {
        let mut source = format!("{}|\n{}|\n", "| Metric ".repeat(32), "| --- ".repeat(32));
        source.push_str(&"| visible [E1] |\n".repeat(80));
        source.push_str("\nLast line ![private](https://example.org/hidden)");
        let paragraphs = build(&source, false, Reading::Standard);
        let text = text_of(&paragraphs);
        assert!(text.contains("visible [E1]") && text.contains("Last line"));
        assert!(!text.contains("example.org") && !text.contains("private"));
        assert!(
            paragraphs
                .iter()
                .all(|p| p.markers.is_empty() && p.claim_cells().is_none())
        );
    }

    #[test]
    fn untrusted_media_html_and_links_are_inert() {
        let source = "ok ![alt](https://evil.example/x.png) [click](https://evil.example)\n\n<script>alert(1)</script>\n\n<img src=\"https://evil.example/x.png\" onerror=\"boom\">";
        let text = text_of(&build(source, false, Reading::Standard));
        assert!(text.contains("ok"));
        assert!(text.contains("click"));
        assert!(!text.contains("evil.example"));
        assert!(!text.contains("alt"));
        assert!(!text.contains("onerror"));
        assert!(!text.contains("alert"));
    }
}
