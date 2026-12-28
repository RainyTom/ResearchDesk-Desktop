//! Fixed commands below a separately scrolling catalog. Sizes are logical points.
use super::{
    icons, kit, size, Choices, Desk, Engine, Follow, Operation, Panel, Pick, TranslationPreset,
};
use egui::{
    vec2, Align, Button, Color32, Label, Layout, Response, RichText, Stroke, Ui, UiBuilder,
};
use rd_core::{tr, trf};

pub(super) struct Bar {
    command: f32,
    notice: f32,
    terms: f32,
}

impl Bar {
    pub fn new(ui: &Ui, choices: &Choices<'_>, panel: &Panel) -> Self {
        let busy = panel.work.is_some();
        let command = if ui.available_width() < 430. && !busy {
            if choices.provider().is_some_and(|p| choices.assigned_to(p)) {
                32.
            } else {
                68.
            }
        } else {
            60.
        };
        let notice = if !busy && !panel.notice.is_empty() {
            24.
        } else {
            0.
        };
        let terms = if !busy && choices.preset() == Some(TranslationPreset::Gemma4) {
            let room = ui.available_height() - command - notice;
            if room < 104. {
                24.
            } else if ui.available_width() < 540. {
                62.
            } else {
                44.
            }
        } else {
            0.
        };
        Self {
            command,
            notice,
            terms,
        }
    }

    pub fn height(&self) -> f32 {
        self.command + self.notice + self.terms
    }

    pub fn show(
        &self,
        ui: &mut Ui,
        panel: &mut Panel,
        cx: &Desk,
        engine: &Engine,
        choices: &Choices<'_>,
    ) {
        let (rect, _) = ui.allocate_exact_size(
            vec2(ui.available_width(), self.height()),
            egui::Sense::hover(),
        );
        ui.painter()
            .hline(rect.x_range(), rect.top(), ui.visuals().window_stroke);
        let mut command = rect;
        command.max.x = command.right().min(ui.clip_rect().right()) - 4.;
        command.min.y = rect.bottom() - self.command + 5.;
        if self.notice > 0. {
            let mut area = rect;
            area.min.y += 4.;
            area.max.y = rect.top() + self.notice;
            let mut feedback = ui.new_child(UiBuilder::new().max_rect(area));
            let mut text = RichText::new(&panel.notice).small();
            if panel.error {
                text = text.color(ui.visuals().error_fg_color);
            }
            feedback.add(Label::new(text).truncate());
        }
        if self.terms > 0. {
            let mut area = rect;
            area.min.y += self.notice + 4.;
            area.max.y = command.min.y - 2.;
            let mut terms = ui.new_child(UiBuilder::new().max_rect(area));
            terms.shrink_clip_rect(area);
            gemma_terms(&mut terms, self.terms > 24.);
        }
        let mut bar = ui.new_child(
            UiBuilder::new()
                .id_salt("translator-command")
                .max_rect(command),
        );
        if panel.work.is_some() {
            panel.feedback(&mut bar, cx);
        } else {
            panel.local_actions(&mut bar, cx, engine, choices);
        }
    }
}

fn gemma_terms(ui: &mut Ui, detailed: bool) {
    let restrictions = tr!(
        "No infringement, unlawful use or misuse of personal data. Redistribution: see §3.1.",
        "不得侵权、违法或滥用个人信息；再分发须遵守第 3.1 条。"
    );
    ui.spacing_mut().item_spacing = vec2(4., 1.);
    ui.spacing_mut().interact_size.y = 17.;
    ui.horizontal(|ui| {
        ui.small(tr!("Use implies acceptance:", "使用即接受"));
        ui.hyperlink_to(
            RichText::new(tr!("Terms", "Gemma 使用条款")).small(),
            "https://gemma.ai/resources/terms/",
        );
        ui.small(tr!("and", "和"));
        ui.hyperlink_to(
            RichText::new(tr!("Usage policy", "禁止用途政策")).small(),
            "https://gemma.ai/resources/prohibited-use/",
        );
    })
    .response
    .on_hover_text(restrictions);
    if detailed {
        ui.add(Label::new(RichText::new(restrictions).small().weak()).wrap());
    }
}

fn primary(ui: &mut Ui, glyph: &'static str, label: &str) -> Response {
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for (widget, color) in [
            (&mut widgets.inactive, Color32::from_rgb(15, 101, 215)),
            (&mut widgets.hovered, Color32::from_rgb(8, 86, 195)),
            (&mut widgets.active, Color32::from_rgb(7, 70, 165)),
        ] {
            widget.weak_bg_fill = color;
            widget.bg_stroke = Stroke::NONE;
        }
        let text = RichText::new(label).color(Color32::WHITE);
        let button = if ui.available_width() < 246. {
            Button::new(text)
        } else {
            Button::new((kit::icon(glyph).color(Color32::WHITE), kit::row_text(text))).gap(6.)
        };
        ui.add(button.min_size(vec2(0., 32.)).corner_radius(8).truncate())
            .accessible_name(label)
    })
    .inner
}

impl Panel {
    fn local_actions(&mut self, ui: &mut Ui, cx: &Desk, engine: &Engine, choices: &Choices<'_>) {
        let provider = choices.provider();
        let preset = choices.preset();
        let assigned = provider.is_some_and(|p| choices.assigned_to(p));
        let paused = preset.is_some_and(|p| self.translation.paused[p as usize]);
        let name = match preset {
            Some(preset) => preset.name(),
            None => provider.expect("imported GGUF").label.as_str(),
        };
        let status = match provider {
            Some(_) if assigned => tr!("Selected for translation", "已选为翻译模型"),
            Some(_) => tr!("Installed", "已安装"),
            None if paused => tr!("Download paused", "下载已暂停"),
            None => tr!("Auto-select on install", "安装后自动选用"),
        };
        let compact = ui.available_width() < 430.;
        let mut summary = ui.max_rect();
        if !assigned {
            let mut buttons = summary;
            if compact {
                summary.max.y = summary.top() + 22.;
                buttons.min.y = summary.bottom() + 2.;
            }
            let mut row = ui.new_child(
                UiBuilder::new()
                    .max_rect(buttons)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            if let Some(provider) = provider {
                if primary(
                    &mut row,
                    icons::CHECK,
                    tr!("Use for translation", "用于翻译"),
                )
                .clicked()
                {
                    self.select_local(ui.ctx(), cx, provider);
                }
            } else if let Some(preset) = preset {
                let item = preset.item();
                let bytes = size(item.bytes);
                let label = if paused {
                    trf!("Resume · {bytes}", "继续下载 · {bytes}")
                } else {
                    trf!("Download & install · {bytes}", "下载并安装 · {bytes}")
                };
                if primary(&mut row, icons::DOWNLOAD_SIMPLE, &label)
                    .on_hover_ui(|ui| {
                        ui.label(format!(
                            "Hugging Face  ·  {}  ·  {}",
                            item.repo, item.license
                        ));
                        ui.label(item.file);
                        ui.label(engine.directory().display().to_string());
                        ui.weak(tr!(
                        "Stay on this page to select the model automatically after installation.",
                        "留在此页，安装完成后会自动选用该模型。"
                    ));
                    })
                    .clicked()
                {
                    self.translation.pick = Some(Pick::Preset(preset));
                    self.begin_then(
                        Operation::DownloadTranslation(preset, cx.roots.clone()),
                        Follow::Download(choices.assigned.cloned()),
                        ui.ctx(),
                        cx,
                    );
                }
            }
            if !compact {
                summary.max.x = row.available_rect_before_wrap().right();
            }
        }
        let mut info = ui.new_child(UiBuilder::new().max_rect(summary));
        info.spacing_mut().item_spacing.y = 1.;
        let title = Label::new(kit::emphasis(name, 14.5)).truncate();
        let description = Label::new(RichText::new(status).small().weak()).truncate();
        if compact {
            info.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(description);
                if assigned {
                    ui.label(kit::icon(icons::CHECK));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(title));
            });
        } else {
            info.add_space(5.);
            info.add(title);
            info.add(description);
        }
    }
}
