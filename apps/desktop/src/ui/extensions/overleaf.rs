mod link;
use link::ProjectLink;

const KEY: &str = "overleaf_project_link";

fn load(store: &rd_store::Store, scope: &str) -> rd_core::Result<Option<ProjectLink>> {
    let raw: Option<String> = store.get(rd_store::Table::Session, scope, KEY)?;
    let Some(raw) = raw else { return Ok(None) };
    ProjectLink::parse(&raw).map(Some).ok_or_else(|| {
        rd_core::DeskError::Invalid(
            rd_core::tr!(
                "Saved Overleaf link is invalid.",
                "已保存的 Overleaf 链接无效。"
            )
            .to_owned(),
        )
    })
}

fn bind(store: &rd_store::Store, scope: &str, draft: &str) -> rd_core::Result<ProjectLink> {
    let Some(link) = ProjectLink::parse(draft) else {
        return Err(rd_core::DeskError::Invalid(
            rd_core::tr!(
                "Invalid Overleaf URL. Nothing was saved.",
                "Overleaf URL 无效，未保存任何内容。"
            )
            .to_owned(),
        ));
    };
    store.put(rd_store::Table::Session, scope, KEY, &link.web())?;
    Ok(link)
}

fn unlink(store: &rd_store::Store, scope: &str) -> rd_core::Result<()> {
    store.remove(rd_store::Table::Session, scope, KEY)?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Overleaf {
    editing: String,
    link: Option<ProjectLink>,
    error: Option<String>,
    confirm_unlink: bool,
    scope: String,
}

impl Overleaf {
    pub(crate) fn button(&mut self, ui: &mut egui::Ui, cx: &crate::desk::Desk) {
        if !cx.has_project() {
            return;
        }
        let trigger =
            crate::ui::kit::action(ui, crate::ui::kit::icons::ARROW_SQUARE_OUT, "Overleaf");
        egui::Popup::menu(&trigger)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(310.);
                let scope = cx.key();
                if self.scope != scope {
                    self.scope.clone_from(&scope);
                    self.editing.clear();
                    self.link = None;
                    self.confirm_unlink = false;
                    match load(&cx.store, &scope) {
                        Ok(Some(link)) => {
                            self.error = None;
                            self.link = Some(link);
                        }
                        Ok(None) => self.error = None,
                        Err(_) => self.error = Some(
                            rd_core::tr!(
                                "Saved Overleaf link is invalid. Paste a valid URL to replace it.",
                                "已保存的 Overleaf 链接无效，请粘贴有效 URL 以替换。"
                            )
                            .to_owned(),
                        ),
                    }
                }
                if let Some(link) = &self.link {
                    ui.label(link.web());
                    if ui
                        .button(rd_core::tr!("Open in Overleaf", "在 Overleaf 中打开"))
                        .clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(link.web()));
                        ui.close();
                    }
                    if ui
                        .button(rd_core::tr!("Copy Git URL", "复制 Git URL"))
                        .clicked()
                    {
                        ui.ctx().copy_text(link.git());
                        ui.close();
                    }
                    if self.confirm_unlink {
                        ui.label(rd_core::tr!("Unlink this project?", "确认取消链接此项目？"));
                        if ui
                            .button(rd_core::tr!("Confirm unlink", "确认取消链接"))
                            .clicked()
                        {
                            match unlink(&cx.store, &scope) {
                                Ok(()) => {
                                    self.link = None;
                                    self.editing.clear();
                                    self.error = None;
                                    self.confirm_unlink = false;
                                }
                                Err(_) => {
                                    self.error = Some(
                                        rd_core::tr!(
                                            "Could not unlink project.",
                                            "无法取消链接项目。"
                                        )
                                        .to_owned(),
                                    );
                                    self.confirm_unlink = false;
                                }
                            }
                        }
                        if ui.button(rd_core::tr!("Cancel", "取消")).clicked() {
                            self.confirm_unlink = false;
                        }
                    } else if ui.button(rd_core::tr!("Unlink", "取消链接")).clicked() {
                        self.confirm_unlink = true;
                    }
                } else {
                    ui.label(rd_core::tr!(
                        "Overleaf project or Git URL",
                        "Overleaf 项目或 Git 网址"
                    ));
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.editing)
                            .desired_width(f32::INFINITY)
                            .hint_text("https://www.overleaf.com/project/…")
                            .char_limit(160),
                    );
                    if field.changed() {
                        self.error = None;
                    }
                    if ui
                        .button(rd_core::tr!("Link project", "关联项目"))
                        .clicked()
                    {
                        match bind(&cx.store, &scope, &self.editing) {
                            Ok(link) => {
                                self.editing.clear();
                                self.link = Some(link);
                                self.error = None;
                            }
                            Err(error) => self.error = Some(error.to_string()),
                        }
                    }
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_invalid_and_unlink() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::Builder::new().prefix("workspace-").tempdir()?;
        let store = rd_store::Store::open(dir.path())?;
        let a = format!("https://www.overleaf.com/project/{}", "a".repeat(24));
        let b = format!("https://www.overleaf.com/project/{}", "b".repeat(24));
        store.put(
            rd_store::Table::Session,
            "ws/a",
            KEY,
            &"invalid".to_string(),
        )?;
        assert!(load(&store, "ws/a").is_err());
        assert!(bind(&store, "ws/a", "https://example.com/x").is_err());
        let linked_a = bind(&store, "ws/a", &a)?;
        let linked_b = bind(&store, "ws/b", &b)?;
        assert_eq!(load(&store, "ws/a")?, Some(linked_a.clone()));
        assert_eq!(load(&store, "ws/b")?, Some(linked_b.clone()));
        assert!(bind(&store, "ws/a", "not a url").is_err());
        assert_eq!(load(&store, "ws/a")?, Some(linked_a));
        unlink(&store, "ws/a")?;
        assert!(load(&store, "ws/a")?.is_none());
        assert_eq!(load(&store, "ws/b")?, Some(linked_b));
        Ok(())
    }
}
