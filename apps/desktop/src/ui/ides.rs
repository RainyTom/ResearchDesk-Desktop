//! Shared project header. IDE clicks select a linked folder, never a file association.
use super::kit::{self, icons};
use crate::desk::{Desk, Intent};
use egui::{
    Align, Align2, Button, Color32, FontId, Layout, Popup, Rect, Response, Shape, Stroke, Ui, vec2,
};
use rd_core::{RootId, tr, trf};
use rd_platform::{OpenAdapter, ides::IdeApp};

/// Reserve the trailing edge before laying out the title and wrapping code commands.
pub(super) fn header(
    ui: &mut Ui,
    cx: &mut Desk,
    active: Option<RootId>,
    title: impl FnOnce(&mut Ui, &mut Desk),
) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if cx.has_project()
                && cx.project_roots_ready
                && !cx.project_roots.is_empty()
                && active.is_none_or(|id| cx.project_roots.iter().any(|(root, _)| *root == id))
            {
                let direct = active.or_else(|| match cx.project_roots.as_slice() {
                    [(root, _)] => Some(*root),
                    _ => None,
                });
                let mut request = None;
                ui.push_id(("project-ides", cx.project_id, active), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    let label = tr!("Open folder with…", "目录打开方式…");
                    let chooser = if ui.available_width() >= 480. {
                        kit::action(ui, icons::ARROW_SQUARE_OUT, label)
                    } else {
                        kit::tool(ui, icons::ARROW_SQUARE_OUT, label)
                    };
                    if let Some(root) = choose_root(cx, direct, chooser) {
                        request = Some(Intent::Handoff {
                            target: crate::flow::tools::ToolTarget::CodeProject(root),
                            scope: cx.scope(),
                        });
                    }
                    let find = kit::tool(
                        ui,
                        icons::PLUS,
                        tr!("Locate an IDE executable", "选择 IDE 可执行文件"),
                    );
                    if let Some(root) = choose_root(cx, direct, find) {
                        request = Some(Intent::FindIde { root });
                    }
                    for ide in cx.ides.iter().rev() {
                        let button = ide_button(ui, ide);
                        if let Some(root) = choose_root(cx, direct, button) {
                            request = Some(Intent::OpenIde {
                                root,
                                app: ide.app.clone(),
                            });
                        }
                    }
                });
                if let Some(intent) = request {
                    cx.emit(intent);
                }
            }
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 28.),
                Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| title(ui, cx),
            );
        });
    });
}

fn choose_root(cx: &Desk, direct: Option<RootId>, button: Response) -> Option<RootId> {
    if let Some(root) = direct {
        return button.clicked().then_some(root);
    }
    let mut selected = None;
    Popup::menu(&button).show(|ui| {
        ui.set_max_width(420.);
        kit::section(ui, tr!("Choose a code folder", "选择工程目录"));
        for (root, path) in &cx.project_roots {
            if ui
                .add(Button::new(path.display().to_string()).wrap())
                .clicked()
            {
                selected = Some(*root);
                ui.close();
            }
        }
    });
    selected
}

fn ide_button(ui: &mut Ui, ide: &IdeApp) -> Response {
    let label = trf!("Open folder in {}", "使用 {} 打开工程", ide.name);
    let response = ui
        .add(
            Button::new("")
                .frame_when_inactive(false)
                .min_size(vec2(30., 28.)),
        )
        .accessible_name(&label)
        .on_hover_text(label);
    let painter = ui.painter();
    let origin = response.rect.center() - vec2(10., 10.);
    let point = |x, y| origin + vec2(x, y);
    let patch = |corners: [(f32, f32); 4], color| {
        painter.add(Shape::convex_polygon(
            corners.into_iter().map(|(x, y)| point(x, y)).collect(),
            color,
            Stroke::NONE,
        ));
    };
    let rgb = Color32::from_rgb;
    match ide.app.adapter() {
        OpenAdapter::VsCode => {
            patch(
                [(0., 5.), (3., 3.), (16., 13.), (15., 20.)],
                rgb(0, 102, 178),
            );
            patch(
                [(0., 15.), (15., 0.), (16., 7.), (3., 17.)],
                rgb(0, 132, 211),
            );
            patch(
                [(15., 0.), (20., 2.), (20., 18.), (15., 20.)],
                rgb(39, 165, 241),
            );
        }
        OpenAdapter::PyCharm | OpenAdapter::Idea => {
            let (letters, top, base) = if ide.app.adapter() == OpenAdapter::PyCharm {
                ("PC", rgb(31, 209, 158), rgb(190, 227, 48))
            } else {
                ("IJ", rgb(250, 71, 100), rgb(67, 96, 246))
            };
            patch([(0., 3.), (14., 0.), (20., 7.), (5., 18.)], top);
            patch([(0., 15.), (18., 1.), (20., 17.), (6., 20.)], base);
            painter.rect_filled(
                Rect::from_min_max(point(2., 2.), point(18., 18.)),
                1.,
                Color32::BLACK,
            );
            painter.text(
                point(10., 8.),
                Align2::CENTER_CENTER,
                letters,
                FontId::monospace(10.),
                Color32::WHITE,
            );
            painter.line_segment(
                [point(4., 15.), point(10., 15.)],
                Stroke::new(1.5, Color32::WHITE),
            );
        }
        _ => {
            painter.text(
                response.rect.center(),
                Align2::CENTER_CENTER,
                "IDE",
                FontId::proportional(11.),
                ui.visuals().text_color(),
            );
        }
    }
    response
}
