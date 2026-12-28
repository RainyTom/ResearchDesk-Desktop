const KEY: &str = "research-question-pins-v1";
const MAX_QUESTIONS: usize = 32;
const MAX_BYTES: usize = 4096;

fn valid(question: &str) -> bool {
    !question.trim().is_empty()
        && question.len() <= MAX_BYTES
        && rd_research::protect_secrets(question).is_ok()
}

#[derive(Default)]
pub(super) struct Pins {
    scope: Option<(rd_core::WorkspaceId, rd_core::ProjectId)>,
    entries: Vec<String>,
    loaded: bool,
    error: Option<String>,
    confirming: Option<String>,
}

impl Pins {
    pub(super) fn list(&mut self, ui: &mut egui::Ui, cx: &crate::desk::Desk) -> Option<String> {
        self.sync(cx);
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        if !self.loaded || self.entries.is_empty() {
            return None;
        }
        let mut selected = None;
        let mut request = None;
        let mut confirmed = None;
        let mut cancel = false;
        ui.strong(rd_core::tr!("Pinned questions", "已固定问题"));
        for entry in &self.entries {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 37.).max(48.);
                let label = entry.trim().lines().next().unwrap_or_default();
                if ui
                    .add_sized(
                        [width, 26.],
                        egui::Button::new((super::kit::icon(super::icons::PUSH_PIN), label))
                            .frame_when_inactive(false)
                            .truncate(),
                    )
                    .accessible_name(label)
                    .on_hover_text(entry)
                    .clicked()
                {
                    selected = Some(entry.clone());
                }
                if super::kit::tool(
                    ui,
                    super::icons::X,
                    rd_core::tr!("Unpin question", "取消固定"),
                )
                .clicked()
                {
                    request = Some(entry.clone());
                }
            });
            if self.confirming.as_ref() == Some(entry) || request.as_ref() == Some(entry) {
                ui.horizontal_wrapped(|ui| {
                    ui.label(rd_core::tr!("Unpin?", "取消固定？"));
                    if ui.button(rd_core::tr!("Remove", "移除")).clicked() {
                        confirmed = Some(entry.clone());
                    }
                    if ui.button(rd_core::tr!("Cancel", "取消")).clicked() {
                        cancel = true;
                    }
                });
            }
        }
        if cancel {
            self.confirming = None;
        }
        if let Some(entry) = confirmed {
            self.confirming = None;
            self.unpin_from(&cx.store, &cx.key(), &entry);
        } else if let Some(entry) = request {
            self.confirming = Some(entry);
        }
        selected
    }

    pub(super) fn offer(&mut self, ui: &mut egui::Ui, cx: &crate::desk::Desk, question: &str) {
        self.sync(cx);
        ui.set_width(275.);
        if !valid(question) {
            ui.weak(rd_core::tr!(
                "Only short questions without credentials can be pinned.",
                "只能固定不含凭据的简短问题。"
            ));
            return;
        }
        egui::ScrollArea::vertical()
            .max_height(160.)
            .show(ui, |ui| {
                ui.add(egui::Label::new(question).wrap());
            });
        ui.label(rd_core::tr!("Saved only on this device as question text. No answer, attachments, or history are saved.", "仅保存在本设备的问题文本。不保存答案、附件或历史记录。"));
        if self.entries.iter().any(|entry| entry.as_str() == question) {
            ui.label(rd_core::tr!("Pinned", "已固定"));
            return;
        }
        let enabled = self.loaded && self.entries.len() < MAX_QUESTIONS;
        if ui
            .add_enabled(
                enabled,
                egui::Button::new(rd_core::tr!("Pin question", "固定问题")),
            )
            .clicked()
        {
            if self.pin_to(&cx.store, &cx.key(), question) {
                ui.close();
            }
        }
        if self.loaded && self.entries.len() >= MAX_QUESTIONS {
            ui.label(rd_core::tr!("Pin limit reached", "已达固定上限"));
        }
    }

    fn sync(&mut self, cx: &crate::desk::Desk) {
        let scope = (cx.workspace_id, cx.project_id);
        if self.scope.as_ref() == Some(&scope) {
            return;
        }
        self.scope = Some(scope);
        self.confirming = None;
        self.load_from(&cx.store, &cx.key());
    }

    fn load_from(&mut self, store: &rd_store::Store, key: &str) {
        self.entries.clear();
        self.loaded = false;
        self.error = None;
        match store.get::<Vec<String>>(rd_store::Table::Session, key, KEY) {
            Ok(Some(list)) if list.len() <= MAX_QUESTIONS && list.iter().all(|q| valid(q)) => {
                self.entries = list;
                self.loaded = true;
            }
            Ok(None) => self.loaded = true,
            _ => {
                self.error = Some(
                    rd_core::tr!(
                        "Pinned questions could not be loaded.",
                        "固定问题读取失败。"
                    )
                    .into(),
                )
            }
        }
    }

    fn commit(&mut self, store: &rd_store::Store, key: &str, next: Vec<String>) -> bool {
        match store.put(rd_store::Table::Session, key, KEY, &next) {
            Ok(()) => {
                self.entries = next;
                self.error = None;
                true
            }
            Err(e) => {
                self.error = Some(e.to_string());
                false
            }
        }
    }

    fn pin_to(&mut self, store: &rd_store::Store, key: &str, question: &str) -> bool {
        if !self.loaded
            || !valid(question)
            || self.entries.len() >= MAX_QUESTIONS
            || self.entries.iter().any(|entry| entry.as_str() == question)
        {
            return false;
        }
        let mut next = self.entries.clone();
        next.insert(0, question.to_owned());
        self.commit(store, key, next)
    }

    fn unpin_from(&mut self, store: &rd_store::Store, key: &str, question: &str) -> bool {
        if !self.loaded {
            return false;
        }
        let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.as_str() == question)
        else {
            return false;
        };
        let mut next = self.entries.clone();
        next.remove(index);
        self.commit(store, key, next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_isolate_projects_dedup_and_block_secrets() {
        let dir = tempfile::Builder::new()
            .prefix("rd-chat-pins-")
            .tempdir()
            .unwrap();
        let store = rd_store::Store::open(dir.path()).expect("open real store");
        let mut first = Pins::default();
        first.load_from(&store, "workspace/project-a");
        assert!(first.pin_to(&store, "workspace/project-a", "What is the sample size?"));
        assert!(!first.pin_to(&store, "workspace/project-a", "What is the sample size?"));
        assert!(!first.pin_to(&store, "workspace/project-a", "password = synthetic-sample"));
        assert!(!first.pin_to(&store, "workspace/project-a", "   "));
        assert!(!first.pin_to(&store, "workspace/project-a", &"x".repeat(MAX_BYTES + 1)));
        let mut second = Pins::default();
        second.load_from(&store, "workspace/project-b");
        assert!(second.entries.is_empty());
        assert!(second.pin_to(&store, "workspace/project-b", "Second project question?"));
        let mut reloaded_a = Pins::default();
        reloaded_a.load_from(&store, "workspace/project-a");
        assert_eq!(
            reloaded_a.entries,
            vec!["What is the sample size?".to_string()]
        );
        let mut reloaded_b = Pins::default();
        reloaded_b.load_from(&store, "workspace/project-b");
        assert_eq!(
            reloaded_b.entries,
            vec!["Second project question?".to_string()]
        );
        assert!(first.unpin_from(&store, "workspace/project-a", "What is the sample size?"));
        let mut after_remove = Pins::default();
        after_remove.load_from(&store, "workspace/project-a");
        assert!(after_remove.entries.is_empty());
    }
}
