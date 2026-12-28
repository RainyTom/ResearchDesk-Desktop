//! Study tools for the titlebar: one soft pill that collapses to a menu when narrow.
use crate::ui::kit::{self, icons};
use egui::{vec2, Align, Button, Color32, Layout, Popup, Sense, Stroke};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StudyTool {
    Terminal,
    Folders,
    Notes,
    Database,
    Notebook,
    Board,
    Canvas,
    Experiments,
    Git,
}

impl StudyTool {
    pub const ALL: [Self; 9] = [
        Self::Terminal,
        Self::Folders,
        Self::Notes,
        Self::Database,
        Self::Notebook,
        Self::Board,
        Self::Canvas,
        Self::Experiments,
        Self::Git,
    ];
    pub fn icon(self) -> &'static str {
        match self {
            Self::Terminal => icons::TERMINAL_WINDOW,
            Self::Folders => icons::FOLDER_OPEN,
            Self::Notes => icons::NOTE_PENCIL,
            Self::Database => icons::DATABASE,
            Self::Notebook => icons::NOTEBOOK,
            Self::Board => icons::KANBAN,
            Self::Canvas => icons::GRAPH,
            Self::Experiments => icons::WAVEFORM,
            Self::Git => icons::GIT_BRANCH,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Terminal => rd_core::tr!("Terminal", "终端"),
            Self::Folders => rd_core::tr!("Project folders", "课题目录"),
            Self::Notes => rd_core::tr!("Notes", "笔记"),
            Self::Database => rd_core::tr!("Database", "数据库"),
            Self::Notebook => rd_core::tr!("Notebook", "笔记本"),
            Self::Board => rd_core::tr!("Board", "看板"),
            Self::Canvas => rd_core::tr!("Canvas", "画布"),
            Self::Experiments => rd_core::tr!("Experiments", "实验"),
            Self::Git => rd_core::tr!("Git", "Git"),
        }
    }
}

pub(super) fn strip(
    ui: &mut egui::Ui,
    active: Option<StudyTool>,
    has_tabs: bool,
) -> Option<StudyTool> {
    let compact = ui.ctx().content_rect().width() < if has_tabs { 1170. } else { 1050. };
    let width = if compact { 38. } else { 304. };
    let mut chosen = None;
    ui.allocate_ui_with_layout(
        vec2(width, 34.),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing = vec2(2., 0.);
            ui.spacing_mut().button_padding = vec2(1., 2.);
            let rect = ui.max_rect();
            let dark = ui.visuals().dark_mode;
            let (pill, rim, line) = if dark {
                (
                    Color32::from_rgb(40, 42, 48),
                    Color32::from_white_alpha(26),
                    Color32::from_white_alpha(20),
                )
            } else {
                (
                    Color32::from_rgb(250, 250, 251),
                    Color32::from_black_alpha(24),
                    Color32::from_black_alpha(18),
                )
            };
            ui.painter().rect_filled(rect, 17., rim);
            ui.painter().rect_filled(rect.shrink(1.), 16., pill);
            ui.add_space(if compact { 3. } else { 4. });
            if compact {
                let bg = ui.painter().add(egui::Shape::Noop);
                let label = rd_core::tr!("Project tools", "课题工具");
                let resp = ui
                    .add(
                        Button::new(kit::icon(icons::SQUARES_FOUR).size(19.))
                            .frame_when_inactive(false)
                            .min_size(vec2(32., 28.))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                    )
                    .accessible_name(label)
                    .on_hover_text(label);
                let fill = pill_fill(ui, &resp, false);
                if fill != Color32::TRANSPARENT {
                    ui.painter()
                        .set(bg, egui::Shape::rect_filled(resp.rect, 14., fill));
                }
                Popup::menu(&resp).show(|ui| {
                    ui.set_min_width(190.);
                    for tool in StudyTool::ALL {
                        if kit::action(ui, tool.icon(), tool.label()).clicked() {
                            chosen = Some(tool);
                            ui.close();
                        }
                    }
                });
            } else {
                for tool in StudyTool::ALL {
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let resp = ui
                        .add(
                            Button::new(kit::icon(tool.icon()).size(19.).color(
                                if active == Some(tool) {
                                    ui.visuals().hyperlink_color
                                } else {
                                    ui.visuals().text_color()
                                },
                            ))
                            .frame_when_inactive(false)
                            .min_size(vec2(30., 28.))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .accessible_name(tool.label())
                        .on_hover_text(tool.label());
                    let fill = pill_fill(ui, &resp, active == Some(tool));
                    if fill != Color32::TRANSPARENT {
                        ui.painter()
                            .set(bg, egui::Shape::rect_filled(resp.rect, 9., fill));
                    }
                    if resp.clicked() {
                        chosen = Some(tool);
                    }
                    if matches!(tool, StudyTool::Folders | StudyTool::Notebook) {
                        let (sep, _) = ui.allocate_exact_size(vec2(1., 16.), Sense::hover());
                        ui.painter().rect_filled(sep, 0., line);
                    }
                }
                ui.add_space(2.);
            }
        },
    );
    chosen
}
fn pill_fill(ui: &egui::Ui, resp: &egui::Response, selected: bool) -> Color32 {
    let animated = ui.style().animation_time > 0.;
    let hover = resp.hovered() || resp.has_focus();
    let down = resp.is_pointer_button_down_on();
    let t = if animated {
        ui.ctx()
            .animate_bool_with_time(resp.id.with("tool-hover"), hover, 0.09)
    } else {
        f32::from(hover as u8)
    };
    let p = if animated {
        ui.ctx()
            .animate_bool_with_time(resp.id.with("tool-down"), down, 0.06)
    } else {
        f32::from(down as u8)
    };
    if selected {
        let a = ui.visuals().hyperlink_color;
        return Color32::from_rgba_unmultiplied(
            a.r(),
            a.g(),
            a.b(),
            (34. + 24. * t + 17. * p) as u8,
        );
    }
    let alpha = (18. * t + 26. * p) as u8;
    if ui.visuals().dark_mode {
        Color32::from_white_alpha(alpha)
    } else {
        Color32::from_black_alpha(alpha)
    }
}
