use crate::ui::kit::{self, icons};
use egui::{vec2, Grid, Label, RichText, ScrollArea, Ui};
use rd_core::{tr, trf, Result};
use rd_store::inspect::{Page, Snapshot};

pub(super) struct Database {
    pub(super) snapshot: Snapshot,
    page: Result<Option<Page>>,
}

pub(super) struct Request {
    table: String,
    offset: usize,
}

impl Database {
    pub(super) fn new(snapshot: Snapshot) -> Self {
        let mut db = Self {
            snapshot,
            page: Ok(None),
        };
        if let Some(table) = db.snapshot.tables().first().cloned() {
            db.load(Request { table, offset: 0 });
        }
        db
    }

    pub(super) fn load(&mut self, request: Request) {
        self.page = self
            .snapshot
            .page(&request.table, request.offset)
            .map(|mut page| {
                for value in page.rows.iter_mut().flatten() {
                    if rd_research::protect_secrets(value).is_err() {
                        *value = tr!("[hidden]", "[已隐藏]").into();
                    }
                }
                Some(page)
            });
    }

    pub(super) fn outline(&self, ui: &mut Ui, request: &mut Option<Request>) {
        let names = self.snapshot.tables();
        kit::section(ui, &trf!("Tables · {}", "数据表 · {}", names.len()));
        let selected = self.page.as_ref().ok().and_then(|page| page.as_ref());
        ScrollArea::vertical()
            .id_salt("tables")
            .auto_shrink([false, false])
            .show_rows(ui, 33., names.len(), |ui, range| {
                for i in range {
                    let table = &names[i];
                    let active = selected.is_some_and(|page| page.table == *table);
                    if kit::nav_row(ui, active, icons::TABLE, table, None)
                        .on_hover_text(table)
                        .clicked()
                        && !active
                    {
                        *request = Some(Request {
                            table: table.clone(),
                            offset: 0,
                        });
                    }
                }
            });
    }

    pub(super) fn detail(&self, ui: &mut Ui, request: &mut Option<Request>) {
        let page = match &self.page {
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                return;
            }
            Ok(None) => {
                ui.label(tr!("No ordinary tables to preview. Views, virtual and private tables are excluded.", "没有可预览的普通表。视图、虚拟表和敏感表已排除。"));
                return;
            }
            Ok(Some(page)) => page,
        };
        let count = page.columns.len();
        ui.add(Label::new(kit::emphasis(&page.table, 16.)).truncate())
            .on_hover_text(&page.table);
        ui.horizontal_wrapped(|ui| {
            kit::muted(ui, &trf!("{count} columns", "{count} 列"));
            if !page.rows.is_empty() {
                let start = page.offset + 1;
                let end = page.offset + page.rows.len();
                ui.label(trf!("Rows {start}–{end}", "第 {start}–{end} 行"));
                if ui
                    .add_enabled_ui(page.offset > 0, |ui| {
                        kit::tool(ui, icons::CARET_LEFT, tr!("Previous page", "上一页"))
                    })
                    .inner
                    .clicked()
                {
                    *request = Some(Request {
                        table: page.table.clone(),
                        offset: page.offset.saturating_sub(rd_store::inspect::PAGE_ROWS),
                    });
                }
                if ui
                    .add_enabled_ui(page.more, |ui| {
                        kit::tool(ui, icons::CARET_RIGHT, tr!("Next page", "下一页"))
                    })
                    .inner
                    .clicked()
                {
                    *request = Some(Request {
                        table: page.table.clone(),
                        offset: end,
                    });
                }
            } else {
                kit::muted(ui, tr!("Empty table", "空表"));
            }
        });
        if page.omitted_columns {
            kit::muted(
                ui,
                tr!(
                    "Up to 32 stored columns; computed, private or unsupported fields are hidden.",
                    "最多显示 32 个普通列，计算列、敏感列及不支持的字段已隐藏。"
                ),
            );
        }
        ui.add_space(8.);
        ScrollArea::both()
            .id_salt(("rows", &page.table, page.offset))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Grid::new(("preview", &page.table))
                    .striped(true)
                    .spacing(vec2(16., 10.))
                    .min_col_width(36.)
                    .max_col_width(176.)
                    .show(ui, |ui| {
                        ui.label(RichText::new("#").weak());
                        for col in &page.columns {
                            ui.vertical(|ui| {
                                ui.set_width(152.);
                                ui.add(Label::new(kit::emphasis(&col.name, 14.)).truncate())
                                    .on_hover_text(&col.name);
                                let ty = if col.declared_type.is_empty() {
                                    tr!("Untyped", "未声明类型")
                                } else {
                                    &col.declared_type
                                };
                                let ty = if col.primary_key {
                                    format!("PK · {ty}")
                                } else {
                                    ty.to_owned()
                                };
                                ui.add(Label::new(RichText::new(&ty).small().weak()).truncate())
                                    .on_hover_text(ty);
                            });
                        }
                        ui.end_row();
                        for (i, row) in page.rows.iter().enumerate() {
                            ui.label(
                                RichText::new((page.offset + i + 1).to_string())
                                    .small()
                                    .weak(),
                            );
                            for value in row {
                                ui.add(Label::new(value).selectable(true).truncate())
                                    .on_hover_text(value);
                            }
                            ui.end_row();
                        }
                    });
            });
    }
}
