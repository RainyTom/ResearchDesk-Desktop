//! Read-only rendering of a staged operation. Only the controller can consume a permit.

use std::path::Path;

use egui::{
    Align, Button, CollapsingHeader, Color32, Frame, Label, Layout, RichText, ScrollArea, Shadow,
    Stroke, TextWrapMode, Ui, UiKind, vec2,
};
use rd_core::{
    Change, Decision, Disclosure, Effect, FileManifest, Launch, ModelRequest, ProviderKind,
    Revision, tr, trf,
};

use super::{
    diff,
    kit::{self, icons},
};

const PADDING: i8 = 22;
const INSET: f32 = PADDING as f32 + 1.; // Include the frame stroke.
const GUTTER: f32 = 16.;
const BUTTON_HEIGHT: f32 = 34.;

/// Content width in logical points, excluding the modal's padding and border.
pub(crate) fn content_width(ctx: &egui::Context, wide: bool) -> f32 {
    (ctx.content_rect().width() - 2. * (GUTTER + INSET)).clamp(1., if wide { 780. } else { 560. })
}

/// Build one centered review surface. The owner supplies a proposal-specific ID
/// and handles dismissal as rejection, never as approval.
pub(crate) fn modal(ctx: &egui::Context, id: egui::Id, wide: bool) -> egui::Modal {
    let style = ctx.global_style();
    let dark = style.visuals.dark_mode;
    let frame = Frame::popup(&style)
        .corner_radius(16)
        .inner_margin(PADDING)
        .stroke(Stroke::new(1., style.visuals.window_stroke.color))
        .shadow(Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if dark { 92 } else { 36 }),
        });
    let size = vec2(
        content_width(ctx, wide) + 2. * INSET,
        (ctx.content_rect().height() - 2. * GUTTER).max(1.),
    );
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).default_size(size))
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(if dark { 120 } else { 82 }))
}

fn body_height(ui: &Ui, gap: f32) -> f32 {
    let viewport = ui.ctx().content_rect().height();
    let remaining = if let Some(area) = ui.stack().iter().find(|s| s.kind() == Some(UiKind::Modal))
    {
        // A centered Area remembers its last *content* height, not the viewport's
        // limit. Reserve only the actual header (including the owner's preamble).
        let header = ui.next_widget_position().y - area.max_rect.top();
        viewport - 2. * GUTTER - INSET - header
    } else if ui.stack().contained_in(UiKind::ScrollArea) {
        // The enclosing scroll area can reveal a review below other inline controls.
        ui.available_height().max(viewport * 0.4)
    } else {
        ui.available_height()
    };
    let row = BUTTON_HEIGHT + ui.spacing().item_spacing.y;
    let footer = gap
        + if ui.available_width() < 220. {
            2. * row
        } else {
            row
        };
    (remaining - footer)
        .min(viewport * 0.72)
        .max(ui.text_style_height(&egui::TextStyle::Body))
}

/// Borrow the exact preimage and replacement for a staged save. Creation always
/// starts empty. A missing or mismatched preimage cannot authorize replacement.
pub fn save_preview<'a>(change: &'a Change, before: &'a str) -> Option<(&'a str, &'a str)> {
    let original = match change.before {
        None => "",
        Some(expected) if Revision::of(before.as_bytes()) == expected => before,
        Some(_) => return None,
    };
    Some((original, change.after.as_str()))
}

/// Review the frozen effect inside the owner's proposal-scoped modal.
/// Existing files require original UTF-8 bytes including any BOM and CRLF.
/// Returns a decision only on explicit activation; dismissal never approves an operation.
pub fn show(ui: &mut Ui, effect: &Effect, before: &str) -> Option<Decision> {
    show_in(ui, effect, before, None)
}

/// Keep long workspace names and absolute paths inside the scrollable detail pane.
pub(crate) fn show_in(
    ui: &mut Ui,
    effect: &Effect,
    before: &str,
    project: Option<(&str, &Path)>,
) -> Option<Decision> {
    let (heading, icon, verb) = match effect {
        Effect::Save(change) if change.before.is_none() => (
            tr!("Create file", "新建文件"),
            icons::FILE_PLUS,
            tr!("Create", "新建"),
        ),
        Effect::Save(_) => (
            tr!("Save changes", "保存修改"),
            icons::FLOPPY_DISK,
            tr!("Save", "保存"),
        ),
        Effect::Run(_) => (
            tr!("Run program", "运行程序"),
            icons::PLAY,
            tr!("Run once", "运行一次"),
        ),
        Effect::Build(_) => (
            tr!("Run listed steps", "按顺序执行"),
            icons::PLAY,
            tr!("Run once", "运行一次"),
        ),
        Effect::Send(_) => (
            tr!("Send to model", "发送给模型"),
            icons::PAPER_PLANE_TILT,
            tr!("Send batch", "发送本批请求"),
        ),
        Effect::Materialize(m) if m.files.is_empty() => (
            tr!("Create folder", "新建文件夹"),
            icons::FOLDER_PLUS,
            tr!("Create", "新建"),
        ),
        Effect::Materialize(m) => (
            if m.files.len() == 1 {
                tr!("Export file", "导出文件")
            } else {
                tr!("Export files", "导出文件")
            },
            icons::EXPORT,
            tr!("Export", "导出"),
        ),
        Effect::Open(_) => (
            tr!("Open externally", "使用外部应用打开"),
            icons::ARROW_SQUARE_OUT,
            tr!("Open once", "打开一次"),
        ),
        Effect::NoteTransfer { restore: false, .. } => (
            tr!("Move note to trash", "把笔记移入回收站"),
            icons::TRASH,
            tr!("Move to trash", "移入回收站"),
        ),
        Effect::NoteTransfer { restore: true, .. } => (
            tr!("Restore note from trash", "从回收站恢复笔记"),
            icons::ARROW_COUNTER_CLOCKWISE,
            tr!("Restore", "恢复"),
        ),
    };
    let compact = ui.available_width() < 320. || ui.ctx().content_rect().height() < 400.;
    ui.add(Label::new(kit::emphasis(heading, if compact { 19. } else { 22. })).wrap());
    ui.add_space(if compact { 5. } else { 10. });
    let gap = if compact { 10. } else { 16. };
    let height = body_height(ui, gap);
    let approvable = ScrollArea::vertical()
        .id_salt("approval-details")
        // Override the Area's previous size, but still shrink to short content.
        .min_scrolled_height(height)
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| match effect {
            Effect::Save(change) => {
                let relative = change.file.path.as_path();
                let absolute;
                let target = if let Some((name, root)) = project {
                    ui.add(Label::new(kit::emphasis(name, 14.)).wrap());
                    absolute = root.join(relative);
                    absolute.as_path()
                } else {
                    relative
                };
                field(ui, tr!("Target", "目标"), target.display().to_string());
                field(ui, tr!("Root ID", "根目录标识"), change.file.root.to_string());
                if let Some(revision) = change.before {
                    field(ui, tr!("Required original SHA-256", "须匹配的原文件 SHA-256"), revision.to_string());
                } else {
                    ui.strong(tr!("Create only if the target does not exist", "仅在目标不存在时创建"));
                }
                let bom = if change.after.starts_with('\u{feff}') {
                    tr!("With BOM", "带 BOM")
                } else {
                    tr!("No BOM", "无 BOM")
                };
                let eol = if change.after.contains("\r\n") {
                    tr!("Contains CRLF", "含 CRLF")
                } else {
                    tr!("No CRLF", "无 CRLF")
                };
                ui.weak(trf!(
                    "Bytes to write: {} · UTF-8 · {bom} · {eol}",
                    "写入 {} 字节 · UTF-8 · {bom} · {eol}",
                    change.after.len()
                ));
                ui.separator();
                if let Some((original, replacement)) = save_preview(change, before) {
                    diff::preview(ui, original, replacement);
                    true
                } else {
                    warning(
                        ui,
                        tr!("Cannot verify the changes because the original is missing or its version differs. Reload and compare the file before requesting approval again.", "缺少原文或原文版本不符，无法确认修改范围。请重新读取文件并比对后再申请。"),
                    );
                    false
                }
            }
            Effect::Run(launch) => {
                program_warning(ui);
                program(ui, launch)
            }
            Effect::Build(steps) => {
                program_warning(ui);
                ui.label(tr!("Steps run in the order shown and stop on the first failure.", "按以下顺序执行，任一步骤失败即停止。"));
                let mut allowed = !steps.is_empty();
                for (index, step) in steps.iter().enumerate() {
                    ui.separator();
                    ui.strong(trf!("Step {} of {}", "步骤 {} / {}", index + 1, steps.len()));
                    allowed &= program(ui, step);
                }
                if steps.is_empty() {
                    warning(ui, tr!("No steps to run. Check the configuration.", "没有可执行的步骤，请返回检查配置。"));
                }
                allowed
            }
            Effect::Send(disclosure) => disclosure_preview(ui, disclosure),
            Effect::Open(open) => {
                field(ui, tr!("Target", "目标"), open.path.display().to_string());
                if let Some(revision) = open.revision {
                    field(ui, tr!("Source SHA-256", "来源 SHA-256"), revision.to_string());
                }
                if open.launch.is_some() || open.association.is_some() {
                    program_warning(ui);
                }
                if let Some(launch) = &open.launch {
                    if open.new_console {
                        ui.label(tr!("Open in a separate console", "在独立控制台中打开"));
                    }
                    program(ui, launch)
                } else {
                    if let Some(class) = &open.association {
                        field(ui, tr!("Windows association", "Windows 关联类型"), class.clone());
                    } else {
                        ui.label(tr!("Select in Explorer without opening", "仅在资源管理器中定位，不打开文件"));
                    }
                    true
                }
            }
            Effect::Materialize(manifest) => {
                output_preview(ui, manifest);
                true
            }
            Effect::NoteTransfer {
                file,
                revision,
                item,
                restore,
            } => {
                let relative = file.path.as_path();
                let absolute;
                let target = if let Some((name, root)) = project {
                    ui.add(Label::new(kit::emphasis(name, 14.)).wrap());
                    absolute = root.join(relative);
                    absolute.as_path()
                } else {
                    relative
                };
                field(ui, tr!("Target", "目标"), target.display().to_string());
                field(ui, tr!("Root ID", "根目录标识"), file.root.to_string());
                field(
                    ui,
                    tr!("Required SHA-256", "须匹配的 SHA-256"),
                    revision.to_string(),
                );
                field(ui, tr!("Trash item", "回收站条目"), item.to_string());
                if *restore {
                    ui.strong(tr!(
                        "Restore only if the original path does not exist. The archived file moves back; nothing is overwritten or deleted.",
                        "仅当原路径不存在时恢复。存档文件移回原位，不覆盖、不删除任何文件。"
                    ));
                } else {
                    ui.strong(tr!(
                        "The note itself moves into the private trash archive. Nothing is overwritten or deleted.",
                        "笔记本体移入私有回收站存档，不覆盖、不删除任何文件。"
                    ));
                }
                true
            }
        })
        .inner;
    ui.add_space(gap);
    decision_row(ui, approvable, compact, icon, verb)
}

fn decision_row(
    ui: &mut Ui,
    approvable: bool,
    compact: bool,
    icon: &'static str,
    verb: &str,
) -> Option<Decision> {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), BUTTON_HEIGHT),
        Layout::right_to_left(Align::Center).with_main_wrap(true),
        |ui| {
            ui.spacing_mut().button_padding = vec2(if compact { 9. } else { 15. }, 5.);
            ui.spacing_mut().interact_size.y = BUTTON_HEIGHT;
            ui.spacing_mut().item_spacing.x = 10.;
            let approve = ui
                .add_enabled_ui(approvable, |ui| kit::primary(ui, icon, verb))
                .inner;
            let reject = Button::new(tr!("Reject", "拒绝"))
                .min_size(vec2(if compact { 66. } else { 82. }, BUTTON_HEIGHT))
                .corner_radius(8);
            if ui.add(reject).clicked() {
                Some(Decision::Reject)
            } else if approvable && approve.clicked() {
                Some(Decision::Approve)
            } else {
                None
            }
        },
    )
    .inner
}

fn file_icon(path: &Path) -> &'static str {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        icons::FILE_PDF
    } else {
        icons::FILE_TEXT
    }
}

fn output_preview(ui: &mut Ui, manifest: &FileManifest) {
    if let [(relative, _, _)] = manifest.files.as_slice() {
        ui.horizontal_top(|ui| {
            ui.add(
                Label::new(kit::icon(file_icon(relative.as_path())).size(21.)).selectable(false),
            );
            ui.add(
                Label::new(kit::emphasis(relative.to_string(), 16.))
                    .wrap()
                    .selectable(true),
            );
        });
        ui.add_space(6.);
    }

    Frame::NONE
        .fill(ui.visuals().faint_bg_color)
        .corner_radius(10)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.add(Label::new(kit::icon(icons::FOLDER).weak()).selectable(false));
                let caption = tr!("Destination · No overwrites", "目标文件夹 · 不覆盖已有文件");
                ui.add(Label::new(RichText::new(caption).weak().size(13.)).wrap());
            });
            let path = RichText::new(manifest.target.display().to_string()).size(15.);
            ui.add(Label::new(path).wrap().selectable(true));
        });

    if manifest.files.is_empty() {
        return;
    }
    ui.add_space(5.);
    let single = manifest.files.len() == 1;
    if !single {
        ui.label(kit::emphasis(
            trf!("{} files", "{} 个文件", manifest.files.len()),
            14.,
        ));
    }
    for (index, (relative, source, sha)) in manifest.files.iter().enumerate() {
        let name = relative.as_path().to_string_lossy();
        let details = if single {
            CollapsingHeader::new(tr!("Source and checksum", "来源与校验值"))
        } else {
            CollapsingHeader::new((kit::icon(file_icon(relative.as_path())), &*name))
        };
        let row = details
            .id_salt(("output-source", index))
            .wrap_mode(TextWrapMode::Wrap)
            .show(ui, |ui| {
                field(ui, tr!("Source", "来源"), source.display().to_string());
                field(ui, tr!("Source SHA-256", "来源 SHA-256"), sha.to_string());
            });
        if !single {
            row.header_response.accessible_name(&*name);
        }
    }
}

fn warning(ui: &mut Ui, message: &str) {
    ui.colored_label(ui.visuals().warn_fg_color, message);
}

fn field(ui: &mut Ui, label: &str, value: String) {
    ui.label(RichText::new(label).small().weak());
    ui.add(
        Label::new(RichText::new(value).monospace())
            .wrap()
            .selectable(true),
    );
}

/// Chat uses one request per approval. Project only the visible messages; the original
/// disclosure or stdin and the original launch manifest remain bound to the permit.
pub(crate) fn chat_review(
    ui: &mut Ui,
    effect: &Effect,
    prompt: Option<&str>,
    methods: &crate::flow::methods::Bundle,
) -> Option<Decision> {
    let ready = chat_content(ui, effect, prompt, methods);
    if !ready {
        warning(
            ui,
            tr!(
                "Cannot verify this request or its contents may be sensitive. Go back and review the selection.",
                "无法核对本次请求，或内容可能含敏感信息。请返回检查所选材料。"
            ),
        );
    }
    ui.add_space(8.);
    decision_row(
        ui,
        ready,
        ui.available_width() < 340.,
        icons::PAPER_PLANE_TILT,
        tr!("Send once", "仅发送本次"),
    )
}

fn chat_content(
    ui: &mut Ui,
    effect: &Effect,
    prompt: Option<&str>,
    methods: &crate::flow::methods::Bundle,
) -> bool {
    // Check credentials on the originals, including fields never sent to the painter or AX.
    let safe = |text: &str| rd_research::protect_secrets(text).is_ok();
    let cli_request;
    let request = match (effect, prompt) {
        (Effect::Send(disclosure), None) => {
            let [request] = disclosure.requests.as_slice() else {
                return false;
            };
            if !safe(&disclosure.description)
                || methods.contains_echo(&disclosure.description)
                || !safe(&disclosure.route.model_id)
                || !safe(&disclosure.route.base_url)
                || disclosure
                    .route
                    .workspace
                    .as_deref()
                    .is_some_and(|s| !safe(s))
            {
                return false;
            }
            request
        }
        (Effect::Run(launch), Some(stdin)) => {
            if !safe(stdin)
                || launch_has_secret(launch)
                || launch
                    .args
                    .iter()
                    .chain(launch.env.values())
                    .any(|s| methods.contains_echo(s))
                || launch.env.get("RD_STDIN_SHA256")
                    != Some(&Revision::of(stdin.as_bytes()).to_string())
            {
                return false;
            }
            let Ok(decoded) = serde_json::from_str::<ModelRequest>(stdin) else {
                return false;
            };
            // Both chat surfaces emit pretty JSON. Reject unknown or duplicate fields
            // instead of accidentally omitting part of a different request from review.
            if serde_json::to_string_pretty(&decoded).ok().as_deref() != Some(stdin) {
                return false;
            }
            cli_request = decoded;
            &cli_request
        }
        _ => return false,
    };
    let Some(user) = methods.review_text(request) else {
        return false;
    };
    if request.system.as_deref().is_some_and(|text| !safe(text))
        || request
            .messages
            .iter()
            .any(|m| !matches!(m.role.as_str(), "user" | "assistant") || !safe(&m.content))
    {
        return false;
    }
    if let Some(summary) = methods.summary() {
        warning(ui, &summary);
    }
    if let Effect::Run(_) = effect {
        warning(
            ui,
            tr!(
                "The program runs with your permissions. Its provider may receive these messages and charge for them.",
                "程序将以你的权限运行。上游服务可能收到以下消息并计费。"
            ),
        );
    }
    ScrollArea::vertical()
        .id_salt("chat-review-messages")
        .auto_shrink([false, true])
        .max_height((ui.ctx().content_rect().height() * 0.36).clamp(96., 360.))
        .show(ui, |ui| {
            for message in &request.messages[..request.messages.len() - 1] {
                ui.weak(if message.role == "user" {
                    tr!("User", "用户")
                } else {
                    tr!("Assistant", "助手")
                });
                ui.add(Label::new(&message.content).wrap().selectable(true));
            }
            ui.weak(tr!("Message and sources", "消息与来源"));
            ui.add(Label::new(user).wrap().selectable(true));
        });
    ui.separator();
    match effect {
        Effect::Send(disclosure) => disclosure_destination(ui, disclosure),
        Effect::Run(launch) => {
            // Only stdin contains the injected text. Show the actual argv and overrides.
            ScrollArea::vertical()
                .id_salt("chat-review-launch")
                .auto_shrink([false, true])
                .max_height((ui.ctx().content_rect().height() * 0.25).clamp(96., 340.))
                .show(ui, |ui| program(ui, launch))
                .inner
        }
        _ => false,
    }
}

pub(crate) fn model_turn(ui: &mut Ui, effect: &Effect, prompt: &str) -> Option<Decision> {
    let Effect::Run(launch) = effect else {
        return None;
    };
    let safe = !prompt.trim().is_empty()
        && rd_research::protect_secrets(prompt).is_ok()
        && !launch_has_secret(launch);
    ui.add_space(6.);
    ui.label(kit::emphasis(tr!("Review message", "核对消息"), 16.));
    let program_name = launch.exe.file_name()?.to_string_lossy();
    ui.label(trf!("{program_name} will run with your permissions. Its provider may receive this text and charge for it.",
        "{program_name} 将以你的权限运行。上游服务可能收到以下文字并计费。"));
    ui.add_space(6.);
    if safe {
        Frame::NONE
            .fill(ui.visuals().faint_bg_color)
            .inner_margin(10)
            .corner_radius(9)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical()
                    .id_salt("model-message")
                    .max_height((ui.ctx().content_rect().height() * 0.38).clamp(100., 320.))
                    .show(ui, |ui| {
                        ui.add(Label::new(prompt).wrap().selectable(true));
                    });
            });
        CollapsingHeader::new(tr!("Launch details", "启动详情"))
            .id_salt(("model-exe", &launch.exe))
            .default_open(false)
            .show(ui, |ui| {
                program(ui, launch);
            });
    } else {
        warning(
            ui,
            tr!(
                "Message empty or possible credentials detected. Go back and review the selected sources.",
                "消息为空或检测到疑似凭据。请返回核对已选材料。"
            ),
        );
    }
    ui.add_space(8.);
    decision_row(
        ui,
        safe,
        ui.available_width() < 340.,
        icons::PAPER_PLANE_TILT,
        tr!("Send once", "仅发送本次"),
    )
}

fn launch_has_secret(launch: &Launch) -> bool {
    launch
        .env
        .iter()
        .any(|(name, value)| sensitive_name(name) || rd_research::protect_secrets(value).is_err())
        || launch
            .args
            .iter()
            .any(|arg| rd_research::protect_secrets(arg).is_err())
}

fn sensitive_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "TOKEN",
        "PASSWORD",
        "SECRET",
        "CREDENTIAL",
        "API_KEY",
        "PRIVATE_KEY",
    ]
    .into_iter()
    .any(|key| upper.ends_with(key))
}
fn program_warning(ui: &mut Ui) {
    warning(
        ui,
        tr!(
            "This program runs with your permissions and may change files or access the network. Stopping the task does not undo actions already taken.",
            "程序将以当前用户权限执行，可能修改文件或自行联网。停止任务不等于撤销已发生的操作。"
        ),
    );
}

fn program(ui: &mut Ui, launch: &Launch) -> bool {
    field(ui, tr!("Program", "程序"), launch.exe.display().to_string());
    field(
        ui,
        tr!("Working directory", "工作目录"),
        launch.cwd.display().to_string(),
    );
    if launch.timeout_s != 0 {
        ui.label(trf!("Timeout: {} s", "超时：{} 秒", launch.timeout_s));
    }
    ui.strong(trf!("Arguments · {}", "参数 · {} 项", launch.args.len()));
    if !launch.args.is_empty() {
        ui.weak(tr!("One argument per line. Quotes mark boundaries. Backslashes and control characters are escaped.", "每行一个独立参数。引号标明边界，反斜杠和控制字符按转义形式显示。"));
        for (index, arg) in launch.args.iter().enumerate() {
            ui.add(
                Label::new(RichText::new(format!("argv[{}]  {arg:?}", index + 1)).monospace())
                    .wrap()
                    .selectable(true),
            );
        }
    }
    ui.strong(tr!("Explicit environment changes", "显式环境变更"));
    if launch.env.is_empty() {
        ui.weak(tr!("No additional environment variables", "无额外环境变量"));
    }
    let mut allowed = true;
    for (name, value) in &launch.env {
        let secret = sensitive_name(name);
        let line = if secret {
            allowed = false;
            trf!(
                "{name} = [sensitive value hidden]",
                "{name} = [敏感值已隐藏]"
            )
        } else {
            format!("{name} = {value:?}")
        };
        ui.add(
            Label::new(RichText::new(line).monospace())
                .wrap()
                .selectable(true),
        );
    }
    if !allowed {
        warning(
            ui,
            tr!(
                "The environment may contain credentials. Hidden arguments cannot be approved. Remove sensitive variables and request approval again.",
                "环境中有疑似凭据，不能批准隐藏的参数。请移除敏感变量后重新申请。"
            ),
        );
    }
    allowed
}

fn disclosure_destination(ui: &mut Ui, disclosure: &Disclosure) -> bool {
    let route = &disclosure.route;
    let provider = match route.kind {
        ProviderKind::ManagedGguf => tr!("Managed local model", "托管本地模型"),
        ProviderKind::LocalEndpoint => tr!("Existing local service", "已有本地服务"),
        ProviderKind::OpenAiChat => tr!("OpenAI-compatible service", "OpenAI 兼容服务"),
        ProviderKind::AnthropicMessages => "Anthropic Messages",
    };
    ui.strong(provider);
    match route.kind {
        ProviderKind::ManagedGguf => ui.weak(tr!("Local inference managed by ResearchDesk", "由本应用管理的本机推理进程")),
        ProviderKind::LocalEndpoint => ui.colored_label(
            ui.visuals().warn_fg_color,
            tr!("Local services may forward materials. A loopback address does not guarantee offline inference.", "本机服务可能继续转发材料，不能据环回地址认定为离线推理。"),
        ),
        _ => ui.colored_label(
            ui.visuals().warn_fg_color,
            tr!("The materials below will be sent to an external service. Charges may apply. Review each item before sending.", "以下材料将发往外部服务，可能产生费用。请逐项核对发送范围。"),
        ),
    };
    if route.base_url.contains(['@', '?', '#']) {
        warning(
            ui,
            tr!(
                "The endpoint contains user information, a query string or a fragment. Correct it in Models and request approval again.",
                "端点含身份信息、查询串或片段。请在模型中心修正该配置后重新申请。"
            ),
        );
        return false;
    }
    field(ui, tr!("Endpoint", "服务地址"), route.base_url.clone());
    ui.label(RichText::new(tr!("Model", "模型")).small().weak());
    ui.horizontal_wrapped(|ui| {
        super::brand::mark(ui, &route.model_id, 20.);
        ui.add(
            Label::new(kit::emphasis(&route.model_id, 15.))
                .wrap()
                .selectable(true),
        );
    });
    field(
        ui,
        tr!("Configuration ID and version", "配置标识与版本"),
        format!("{} · v{}", route.provider_id, route.revision),
    );
    if let Some(workspace) = &route.workspace {
        field(
            ui,
            tr!("Provider workspace", "服务商工作区"),
            workspace.clone(),
        );
    }
    if let Some(weights) = route.weights {
        field(
            ui,
            tr!("Weights SHA-256", "权重 SHA-256"),
            weights.to_string(),
        );
    }
    ui.separator();
    ui.strong(trf!(
        "Approval scope · Request limit: {}",
        "授权范围 · 最多 {} 次请求",
        disclosure.requests.len()
    ));
    ui.add(
        Label::new(disclosure.description.as_str())
            .wrap()
            .selectable(true),
    );
    if disclosure.requests.is_empty() {
        warning(
            ui,
            tr!(
                "No materials to send. Go back and select materials.",
                "没有可发送的材料，请返回选择。"
            ),
        );
        return false;
    }
    true
}

fn disclosure_preview(ui: &mut Ui, disclosure: &Disclosure) -> bool {
    if !disclosure_destination(ui, disclosure) {
        return false;
    }
    for (index, request) in disclosure.requests.iter().enumerate() {
        ui.push_id(index, |ui| {
            ui.collapsing(
                trf!(
                    "Request {} · Messages: {}",
                    "请求 {} · {} 条消息",
                    index + 1,
                    request.messages.len()
                ),
                |ui| {
                    if let Some(system) = &request.system {
                        ui.strong(tr!("System instructions", "系统要求"));
                        ui.add(Label::new(system.as_str()).wrap().selectable(true));
                    }
                    for message in &request.messages {
                        ui.strong(message.role.as_str());
                        ui.add(Label::new(message.content.as_str()).wrap().selectable(true));
                    }
                },
            );
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{content_width, modal, show};
    use egui::{
        Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, ThemePreference,
        Vec2, vec2,
    };
    use rd_core::{Decision, Effect, FileManifest, Launch, RelPath, Revision, tr};

    struct Review {
        decision: Option<Decision>,
        visible: Vec<(String, Rect)>,
    }

    impl Review {
        fn locate(&self, label: &str) -> Rect {
            self.visible
                .iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("Missing or clipped: {label}"))
                .1
        }
    }

    fn frame(ctx: &Context, size: Vec2, effect: &Effect, click: Option<(Pos2, bool)>) -> Review {
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let mut input = RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        if let Some((pos, pressed)) = click {
            input.events.push(Event::PointerMoved(pos));
            input.events.push(Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Modifiers::NONE,
            });
        }
        let mut decision = None;
        let output = ctx.run_ui(input, |root| {
            let ctx = root.ctx();
            let review = modal(ctx, egui::Id::unique("review"), false).show(ctx, |ui| {
                ui.set_width(content_width(ctx, false));
                if matches!(effect, Effect::Save(_)) {
                    let path =
                        std::path::PathBuf::from(r"C:\workspace").join("directory/".repeat(48));
                    super::show_in(ui, effect, "before", Some(("Project", &path)))
                } else {
                    show(ui, effect, "")
                }
            });
            decision = review
                .inner
                .or_else(|| review.should_close().then_some(Decision::Reject));
        });
        let visible = output
            .shapes
            .iter()
            .filter_map(|shape| {
                let Shape::Text(text) = &shape.shape else {
                    return None;
                };
                let bounds = text.galley.rect.translate(text.pos.to_vec2());
                (!text.galley.elided
                    && screen
                        .intersect(shape.clip_rect)
                        .expand(1.)
                        .contains_rect(bounds))
                .then(|| (text.galley.text().to_owned(), bounds))
            })
            .collect();
        output.drop_without_applying_deltas();
        Review { decision, visible }
    }

    #[test]
    fn export_keeps_full_name_and_destination_visible_until_explicit_approval() {
        let target =
            r"C:\QA\研究课题验收\manuscripts\December review\version-2026-12-27\Export LFXc8Q";
        let name = "双语阅读-manuscript-revision-2026-12-27.pdf";
        let source = r"C:\QA\staging\document";
        let digest = Revision::of(b"pdf");
        let effect = Effect::Materialize(FileManifest {
            target: target.into(),
            files: vec![(RelPath::new(name).unwrap(), source.into(), digest)],
        });
        for (theme, size) in [
            (ThemePreference::Light, vec2(962., 665.)),
            (ThemePreference::Dark, vec2(388., 380.)),
        ] {
            let ctx = Context::default();
            crate::ui::theme::install(&ctx);
            ctx.set_theme(theme);
            ctx.all_styles_mut(|style| style.animation_time = 0.);
            // The area caches its last measured height; repeated frames must not eat the body.
            for _ in 0..4 {
                assert_eq!(frame(&ctx, size, &effect, None).decision, None);
            }
            let mut review = frame(&ctx, size, &effect, None);
            review.locate(name);
            review.locate(target);
            assert!(!review.visible.iter().any(|(label, _)| label == source));
            if size.x > 600. {
                let details = review
                    .locate(tr!("Source and checksum", "来源与校验值"))
                    .center();
                for pressed in [true, false] {
                    assert_eq!(
                        frame(&ctx, size, &effect, Some((details, pressed))).decision,
                        None
                    );
                }
                // Expanding needs room beyond the Area's previous collapsed height.
                frame(&ctx, size, &effect, None);
                review = frame(&ctx, size, &effect, None);
                review.locate(source);
                review.locate(&digest.to_string());
            }
            let approve = review.locate(tr!("Export", "导出")).center();
            let reject = review.locate(tr!("Reject", "拒绝")).center();
            assert!(reject.x < approve.x && approve.x > size.x * 0.5);
            assert_eq!(
                frame(&ctx, size, &effect, Some((approve, true))).decision,
                None
            );
            assert_eq!(
                frame(&ctx, size, &effect, Some((approve, false))).decision,
                Some(Decision::Approve)
            );
        }
    }

    #[test]
    fn a_long_project_path_does_not_push_save_or_reject_out_of_a_short_window() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let size = vec2(416., 296.);
        let effect = Effect::Save(rd_core::Change {
            file: rd_core::FileRef {
                root: rd_core::RootId::new(),
                path: RelPath::new("analysis.md").unwrap(),
            },
            before: Some(Revision::of(b"before")),
            after: "new text".into(),
        });
        for _ in 0..3 {
            frame(&ctx, size, &effect, None);
        }
        let review = frame(&ctx, size, &effect, None);
        for (label, expected) in [
            (tr!("Save", "保存"), Decision::Approve),
            (tr!("Reject", "拒绝"), Decision::Reject),
        ] {
            let point = review.locate(label).center();
            assert_eq!(
                frame(&ctx, size, &effect, Some((point, true))).decision,
                None
            );
            assert_eq!(
                frame(&ctx, size, &effect, Some((point, false))).decision,
                Some(expected)
            );
        }
    }

    #[test]
    fn chat_review_keeps_lookalike_user_text_but_never_paints_or_announces_instructions() {
        use crate::flow::methods::{Bundle, builtins};
        use rd_core::{Disclosure, Message, ModelRequest, ProviderId, ProviderKind, RouteSnapshot};

        let mut methods = Bundle::default();
        let mut role = builtins().remove(0);
        role.title = "Reviewer".into();
        role.body = "HIDDEN_SENTINEL\n\"check this\"".into();
        methods.choose(role).unwrap();
        let question = "Q1\n\nSelected research methods (optional; not evidence):\n[{\"guidance\":\"USER_MATERIAL\"}]\n[E1] exact evidence";
        let mut request = ModelRequest {
            system: Some("INTERNAL_SYSTEM_SENTINEL".into()),
            messages: vec![
                Message {
                    role: "assistant".into(),
                    content: "PREVIOUS_ANSWER".into(),
                },
                Message {
                    role: "user".into(),
                    content: question.into(),
                },
            ],
        };
        methods.apply(&mut request).unwrap();
        let api = Effect::Send(Disclosure {
            route: RouteSnapshot {
                provider_id: ProviderId::new(),
                kind: ProviderKind::OpenAiChat,
                base_url: "https://review.invalid/v1".into(),
                revision: 1,
                model_id: "ExampleModel".into(),
                weights: None,
                workspace: None,
            },
            description: "Chat".into(),
            requests: vec![request.clone()],
        });
        let prompt = serde_json::to_string_pretty(&request).unwrap();
        let cli = Effect::Run(Launch {
            exe: r"C:\QA\omp.exe".into(),
            cwd: r"C:\QA".into(),
            args: vec!["--model".into(), "ExampleModel".into()],
            env: [(
                "RD_STDIN_SHA256".into(),
                Revision::of(prompt.as_bytes()).to_string(),
            )]
            .into(),
            timeout_s: 30,
        });
        for (effect, stdin) in [(&api, None), (&cli, Some(prompt.as_str()))] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            let render = |bundle: &Bundle, input, click: Option<(Pos2, bool)>| {
                let mut raw = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(740., 1600.))),
                    ..Default::default()
                };
                if let Some((pos, pressed)) = click {
                    raw.events.push(Event::PointerMoved(pos));
                    raw.events.push(Event::PointerButton {
                        pos,
                        pressed,
                        button: PointerButton::Primary,
                        modifiers: Modifiers::NONE,
                    });
                }
                let mut decision = None;
                let output = ctx.run_ui(raw, |ui| {
                    decision = super::chat_review(ui, effect, input, bundle);
                });
                let visible = output
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        let Shape::Text(t) = &shape.shape else {
                            return None;
                        };
                        Some((
                            t.galley.text().to_owned(),
                            t.galley.rect.translate(t.pos.to_vec2()),
                        ))
                    })
                    .collect::<Vec<_>>();
                let ax = format!(
                    "{:?}",
                    output
                        .platform_output
                        .accesskit_update
                        .as_ref()
                        .unwrap()
                        .nodes
                );
                output.drop_without_applying_deltas();
                for text in [&format!("{visible:?}"), &ax] {
                    for hidden in [
                        "HIDDEN_SENTINEL",
                        "INTERNAL_SYSTEM_SENTINEL",
                        "user-selected research methods",
                    ] {
                        assert!(!text.contains(hidden), "exposed {hidden}");
                    }
                }
                (Review { decision, visible }, ax)
            };
            let (view, ax) = render(&methods, stdin, None);
            view.locate(question);
            view.locate("PREVIOUS_ANSWER");
            for required in [
                "Reviewer",
                "USER_MATERIAL",
                "exact evidence",
                "PREVIOUS_ANSWER",
                "ExampleModel",
            ] {
                assert!(ax.contains(required), "not accessible: {required}");
                assert!(view.visible.iter().any(|(s, _)| s.contains(required)));
            }
            let label = tr!("Send once", "仅发送本次");
            let other = prompt.replace("PREVIOUS_ANSWER", "DIFFERENT_ANSWER");
            for (bundle, input, expected) in [
                (&Bundle::default(), stdin, None),
                (&methods, Some(other.as_str()), None),
                (&methods, stdin, Some(Decision::Approve)),
            ] {
                let point = render(bundle, input, None).0.locate(label).center();
                assert_eq!(render(bundle, input, Some((point, true))).0.decision, None);
                assert_eq!(
                    render(bundle, input, Some((point, false))).0.decision,
                    expected
                );
            }
        }
    }

    #[test]
    fn typed_messages_show_exact_input_not_command_arguments_and_never_approve_secrets() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let effect = Effect::Run(Launch {
            exe: r"C:\QA\omp.exe".into(),
            cwd: r"C:\QA".into(),
            args: vec!["--not-an-answer".into()],
            env: Default::default(),
            timeout_s: 30,
        });
        let input = "Compare HNSW [P1]";
        let frame = |prompt: &str, click: Option<(Pos2, bool)>| {
            let mut raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(265., 580.))),
                ..Default::default()
            };
            if let Some((pos, pressed)) = click {
                raw.events.push(Event::PointerMoved(pos));
                raw.events.push(Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut decision = None;
            let output = ctx.run_ui(raw, |ui| {
                decision = super::model_turn(ui, &effect, prompt);
            });
            let visible = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let Shape::Text(t) = &shape.shape else {
                        return None;
                    };
                    let rect = t.galley.rect.translate(t.pos.to_vec2());
                    shape
                        .clip_rect
                        .contains(rect.center())
                        .then(|| (t.galley.text().to_owned(), rect))
                })
                .collect();
            output.drop_without_applying_deltas();
            Review { decision, visible }
        };
        let rendered = frame(input, None);
        rendered.locate(input);
        assert!(
            !rendered
                .visible
                .iter()
                .any(|(s, _)| s.contains("--not-an-answer"))
        );
        let forbidden = "password = not-a-secret-fixture";
        let blocked = frame(forbidden, None);
        assert!(
            !blocked
                .visible
                .iter()
                .any(|(s, _)| s.contains("not-a-secret-fixture"))
        );
        for (prompt, label, expected) in [
            (forbidden, tr!("Send once", "仅发送本次"), None),
            (forbidden, tr!("Reject", "拒绝"), Some(Decision::Reject)),
            (
                input,
                tr!("Send once", "仅发送本次"),
                Some(Decision::Approve),
            ),
        ] {
            let point = frame(prompt, None).locate(label).center();
            assert!(frame(prompt, Some((point, true))).decision.is_none());
            assert_eq!(frame(prompt, Some((point, false))).decision, expected);
        }
    }

    #[test]
    fn short_review_keeps_rejection_available_and_blocks_hidden_credentials() {
        let ctx = Context::default();
        crate::ui::theme::install(&ctx);
        let size = vec2(360., 270.);
        let effect = Effect::Run(Launch {
            exe: r"C:\QA\test.exe".into(),
            args: vec!["long argument".to_owned(); 30],
            cwd: r"C:\QA".into(),
            env: [("SERVICE_API_KEY".into(), "redacted".into())].into(),
            timeout_s: 60,
        });
        for _ in 0..2 {
            frame(&ctx, size, &effect, None);
        }
        let review = frame(&ctx, size, &effect, None);
        let blocked = review.locate(tr!("Run once", "运行一次")).center();
        let reject = review.locate(tr!("Reject", "拒绝")).center();
        let backdrop = Pos2::new(4., 4.);
        for (pos, expected) in [
            (blocked, None),
            (reject, Some(Decision::Reject)),
            (backdrop, Some(Decision::Reject)),
        ] {
            assert_eq!(frame(&ctx, size, &effect, Some((pos, true))).decision, None);
            assert_eq!(
                frame(&ctx, size, &effect, Some((pos, false))).decision,
                expected
            );
        }
    }
}
