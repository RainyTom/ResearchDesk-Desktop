//! One non-persistent, conversation-bound status strip. No status ever becomes prompt text.
mod context;
mod limits;
#[cfg(test)]
mod tests;
use super::team::Crew;
use crate::{
    desk::{Desk, Intent},
    ui::{
        kit::{self, icons},
        theme::motion,
    },
};
use context::{Reading, context_details};
use egui::{Align, Button, Color32, Label, Layout, Popup, PopupCloseBehavior, RichText, Ui, vec2};
#[cfg(test)]
use limits::window_text;
use limits::{allowance_details, allowance_label};
use rd_core::{ContextParts, TaskId, TurnMetrics, tr, trf};
#[cfg(test)]
use rd_core::{LimitUnit, RateWindow};
use std::{
    borrow::Cow,
    time::{Duration, Instant, SystemTime},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Idle,
    Collecting,
    Review,
    Running,
    Completed,
    Local,
    Failed,
    Private,
}
impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::Idle => tr!("Ready", "就绪"),
            Self::Collecting => tr!("Preparing sources", "准备材料"),
            Self::Review => tr!("Review before sending", "待确认发送"),
            Self::Running => tr!("Waiting for model", "等待模型"),
            Self::Completed => tr!("Last reply", "上次回复"),
            Self::Local => tr!("Local only", "本机处理"),
            Self::Failed => tr!("Not completed", "未完成"),
            Self::Private => tr!("Private turn", "私有会话"),
        }
    }
}

pub(crate) struct Status<'a> {
    pub key: TaskId,
    pub label: Cow<'a, str>,
    pub phase: Phase,
    pub metrics: Option<&'a TurnMetrics>,
    pub preview: Option<ContextParts>,
    pub started: Option<Instant>,
    pub turns: usize,
    pub sources: usize,
    pub background: usize,
}

fn number(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() * 4 / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}
fn compact(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1000.)
    } else {
        number(n)
    }
}
fn unknown() -> &'static str {
    tr!("Not reported", "未上报")
}
fn cache_label(m: &TurnMetrics) -> Option<String> {
    m.cache_ratio().map(|v| format!("{:.1}%", 100. * v))
}
fn measurement(ui: &mut Ui, name: &str, value: impl Into<String>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(name).size(13.).weak());
        ui.add(Label::new(RichText::new(value.into()).size(13.5).strong()).selectable(true).wrap());
    });
}
fn token_count(n: Option<u64>) -> String {
    n.map(number).unwrap_or_else(|| unknown().into())
}

fn model_details(ui: &mut Ui, data: &Status<'_>) {
    ui.label(kit::emphasis(tr!("Model & delivery", "模型与调用"), 16.));
    ui.add_space(6.);
    measurement(
        ui,
        data.phase.label(),
        if data.label.is_empty() { tr!("Not configured", "未配置") } else { data.label.as_ref() },
    );
    if data.phase == Phase::Private {
        kit::muted(ui, tr!("Private inputs stay out of statistics.", "私有输入不参与统计。"));
        return;
    }
    let m = data.metrics;
    if let Some(name) = m.and_then(|m| m.reported()) {
        measurement(ui, tr!("Reported model", "返回模型"), name);
    }
    if let Some(start) = data.started {
        measurement(ui, tr!("Elapsed", "已用时"), format!("{:.1} s", start.elapsed().as_secs_f64()));
    }
    if let Some(m) = m {
        ui.separator();
        measurement(ui, tr!("Input tokens", "输入 token"), token_count(m.input));
        measurement(ui, tr!("Output tokens", "输出 token"), token_count(m.output));
        if let Some(ms) = m.elapsed_ms {
            measurement(ui, tr!("Request time", "请求用时"), format!("{:.2} s", ms as f64 / 1000.));
        }
        if let Some((rate, decode)) = m.rate() {
            measurement(
                ui,
                if decode {
                    tr!("Decode rate", "解码速度")
                } else {
                    tr!("End-to-end rate", "端到端速度")
                },
                format!("{rate:.1} tok/s"),
            );
            if !decode {
                kit::muted(
                    ui,
                    tr!(
                        "Output tokens divided by request time, including network or CLI startup.",
                        "输出 token 除以请求用时，包含网络或命令行启动耗时。"
                    ),
                );
            }
        } else {
            measurement(ui, tr!("Throughput", "吞吐速度"), unknown());
        }
        ui.separator();
        measurement(
            ui,
            tr!("Cache hit rate", "缓存命中率"),
            cache_label(m).unwrap_or_else(|| unknown().into()),
        );
        measurement(ui, tr!("Read from cache", "缓存读取"), token_count(m.cache_read));
        measurement(ui, tr!("Written to cache", "缓存写入"), token_count(m.cache_write));
        if m.cache_ratio().is_some() {
            kit::muted(
                ui,
                tr!(
                    "Cache reads / all input tokens. Writes are not hits.",
                    "缓存命中率按读取量占总输入的比例计算，写入不算命中。"
                ),
            );
        }
    } else {
        ui.separator();
        kit::muted(
            ui,
            tr!(
                "After a response, only counters supplied by this model are shown.",
                "回复完成后，这里会显示该模型实际返回的用量。"
            ),
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Card {
    Model,
    Context,
    Quota,
    Tasks,
    Branch,
    More,
}
impl Card {
    fn name(self) -> &'static str {
        match self {
            Self::Model => tr!("Model and performance", "模型与性能"),
            Self::Context => tr!("Context usage", "上下文用量"),
            Self::Quota => tr!("Plan and limits", "订阅与额度"),
            Self::Tasks => tr!("Subagents and activity", "子代理与活动"),
            Self::Branch => tr!("Project branches", "工程分支"),
            Self::More => tr!("Session details", "会话详情"),
        }
    }
}

fn control(
    ui: &mut Ui,
    card: Card,
    icon: &'static str,
    text: &str,
    max: f32,
    strong: bool,
) -> egui::Response {
    let label = card.name();
    let color = if strong { ui.visuals().hyperlink_color } else { ui.visuals().text_color() };
    let glyph = kit::icon(icon).size(15.).color(color);
    let button = if text.is_empty() || max <= 46. {
        Button::new(glyph)
    } else {
        let caption = kit::caption(ui, RichText::new(text).size(12.5).color(color), (max - 32.).max(12.), 1);
        Button::new((glyph, caption)).gap(5.)
    };
    let r = ui
        .add(button.frame_when_inactive(false).min_size(vec2(25., 24.)).corner_radius(5))
        .accessible_name(label)
        .on_hover_text(label);
    let light = motion::state(ui, r.id.with("underline"), r.hovered() || r.has_focus());
    if light > 0. {
        let tip = r.rect.center_bottom();
        let span = vec2(r.rect.width() * 0.31 * light, 0.);
        ui.painter().line_segment([tip - span, tip + span], (1.5, color.gamma_multiply(light * 0.66)));
    }
    r
}

fn panel(ui: &Ui, trigger: &egui::Response, key: TaskId, card: Card, body: impl FnOnce(&mut Ui)) {
    let size = ui.ctx().content_rect().size();
    let width = (size.x - 60.).clamp(168., if card == Card::Context { 478. } else { 398. });
    let height = (size.y - 104.).clamp(92., 510.);
    let frame = egui::Frame::popup(ui.style()).corner_radius(12).inner_margin(14);
    Popup::menu(trigger)
        .id(trigger.id.with((key, card)))
        .frame(frame)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6., 6.);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            egui::ScrollArea::vertical()
                .id_salt((card, key))
                .max_height(height)
                .min_scrolled_height(0.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(width);
                    body(ui);
                });
        });
}

fn branches(ui: &mut Ui, rows: &[(String, String)]) {
    if rows.is_empty() {
        return;
    }
    ui.label(kit::emphasis(Card::Branch.name(), 15.));
    for (name, branch) in rows {
        measurement(ui, name, branch.as_str());
    }
}

fn activity(ui: &mut Ui, data: &Status<'_>, crew: &mut Crew) -> Option<usize> {
    ui.label(kit::emphasis(Card::Tasks.name(), 15.));
    measurement(ui, tr!("Current chat", "当前会话"), data.phase.label());
    measurement(ui, tr!("Replies", "已答轮数"), data.turns.to_string());
    measurement(ui, tr!("Source excerpts", "引用片段"), data.sources.to_string());
    if data.background > 0 {
        measurement(ui, tr!("Other chats running", "其他运行中会话"), data.background.to_string());
    }
    crew.overview(ui)
}

/// The status bar is local to the selected chat. Returning an index asks its owner to scroll.
pub(crate) fn show(
    ui: &mut Ui,
    cx: &mut Desk,
    data: Status<'_>,
    crew: &mut Crew,
    roots: &[(String, String)],
) -> Option<usize> {
    let mut jump = None;
    let width = ui.available_width();
    let full = width >= 1020.;
    let slim = width < 660.;
    let m = data.metrics;
    let timestamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    let context = Reading::new(m, data.preview);
    let live = crew.running();
    let waiting = crew.waiting();
    let active = matches!(data.phase, Phase::Running | Phase::Collecting);
    // Nothing has been measured in this chat yet: the strip stays a quiet line
    // instead of placeholder counters or a second model-setup prompt.
    let idle_empty = data.phase == Phase::Idle && m.is_none() && data.preview.is_none();
    if active || live > 0 {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
    ui.spacing_mut().button_padding = vec2(5., 1.);
    ui.spacing_mut().item_spacing.x = if slim { 2. } else { 6. };
    ui.horizontal(|ui| {
        ui.set_min_height(26.);
        let name =
            m.and_then(|v| v.reported()).or_else(|| data.label.split(" · ").nth(1)).unwrap_or(&data.label);
        let text = if name.is_empty() { tr!("No model", "无模型") } else { name };
        let model = control(ui, Card::Model, icons::CPU, text, (width * 0.33).clamp(90., 268.), false);
        panel(ui, &model, data.key, Card::Model, |ui| {
            model_details(ui, &data);
            ui.separator();
            if kit::action(ui, icons::GEAR, tr!("Model settings", "模型设置")).clicked() {
                cx.emit(Intent::OpenModels);
                ui.close();
            }
        });
        if let Some(start) = data.started.filter(|_| active) {
            let elapsed = start.elapsed().as_secs();
            let text =
                if slim { format!("{elapsed}s") } else { format!("{} · {elapsed}s", data.phase.label()) };
            ui.label(RichText::new(text).size(12.5).color(ui.visuals().hyperlink_color));
        } else if !slim && let Some((rate, decode)) = m.and_then(TurnMetrics::rate) {
            ui.label(RichText::new(format!("{rate:.1} tok/s")).monospace().size(12.)).on_hover_text(
                if decode {
                    tr!("Reported decoder time", "按服务商解码时间计算")
                } else {
                    tr!("End-to-end request rate", "端到端请求速度")
                },
            );
        } else if !slim && data.phase != Phase::Idle {
            ui.label(RichText::new(data.phase.label()).size(12.).weak());
        }
        if full && let Some((_, branch)) = roots.first() {
            let suffix = if roots.len() > 1 { format!(" +{}", roots.len() - 1) } else { String::new() };
            let b = control(ui, Card::Branch, icons::GIT_BRANCH, &format!("{branch}{suffix}"), 148., false);
            panel(ui, &b, data.key, Card::Branch, |ui| branches(ui, roots));
        }
        let show_work = !idle_empty || waiting > 0 || live > 0 || crew.len() > 0 || data.background > 0;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !idle_empty {
                let value = context.summary();
                let budget = (ui.available_width() - if slim { 44. } else { 98. }).clamp(60., 170.);
                let ctx = control(ui, Card::Context, icons::STACK, &value, budget, context.high());
                context.line(ui, &ctx);
                panel(ui, &ctx, data.key, Card::Context, |ui| context_details(ui, &context));
            }
            if show_work {
                let work = if slim { Card::More } else { Card::Tasks };
                let summary = if waiting > 0 {
                    trf!("{waiting} pending", "{waiting} 待确认")
                } else if live > 0 {
                    trf!("{live} running", "{live} 运行中")
                } else if crew.len() > 0 {
                    trf!("{} peers", "{} 个子代理", crew.len())
                } else if full {
                    tr!("Activity", "活动").to_string()
                } else {
                    String::new()
                };
                let work_size = if slim { 31. } else { 112. };
                let button = control(
                    ui,
                    work,
                    if slim { icons::DOTS_THREE } else { icons::USERS },
                    &summary,
                    work_size,
                    live > 0 || waiting > 0,
                );
                panel(ui, &button, data.key, work, |ui| {
                    jump = activity(ui, &data, crew);
                    if !full && !roots.is_empty() {
                        ui.separator();
                        branches(ui, roots);
                    }
                    if slim {
                        ui.separator();
                        allowance_details(ui, m, timestamp);
                    }
                });
            }
            if !slim && !idle_empty {
                let text = allowance_label(m, timestamp);
                let quota =
                    control(ui, Card::Quota, icons::GAUGE, &text, if full { 148. } else { 82. }, false);
                panel(ui, &quota, data.key, Card::Quota, |ui| allowance_details(ui, m, timestamp));
            }
            if full && let Some(cache) = m.and_then(cache_label) {
                let response = control(ui, Card::Model, icons::DATABASE, &cache, 94., false);
                panel(ui, &response, data.key, Card::Model, |ui| model_details(ui, &data));
            }
        });
    });
    jump
}
