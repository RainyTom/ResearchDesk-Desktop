//! Desktop display preferences, independent of model effort and permission policy.
use crate::{desk::Desk, ui::kit};
use egui::{Label, RichText, ScrollArea, Ui};
use rd_core::{tr, trf, Result};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};

const SCOPE: &str = "desktop";
const KEY: &str = "ai-output-v1";

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    pub show_reasoning: bool,
    pub show_tools: bool,
}

impl Preferences {
    pub(crate) fn load(store: &Store) -> Result<Self> {
        Ok(store.get(Table::Session, SCOPE, KEY)?.unwrap_or_default())
    }

    fn save(&self, store: &Store) -> Result<()> {
        store.put(Table::Session, SCOPE, KEY, self)
    }
}

fn explanation(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).size(13.5).weak()).wrap());
}

pub(crate) fn show(ui: &mut Ui, cx: &mut Desk, customize: impl FnOnce(&mut Ui, &Desk)) {
    ScrollArea::vertical().id_salt(KEY).auto_shrink([false, true]).min_scrolled_height(0.).show(ui, |ui| {
        super::page_title(ui, super::Page::Output.label());
        let mut next = cx.output;
        ui.checkbox(&mut next.show_reasoning, kit::emphasis(tr!("Show reasoning summaries", "显示思考摘要"), 14.));
        explanation(ui, tr!(
            "Only when the service provides one. Summaries stay out of copied answers, citations and follow-up messages.",
            "仅在服务返回公开摘要时显示。复制回答、定位引文和发送后续对话时均不包含摘要。"
        ));
        ui.add_space(8.);
        ui.separator();
        ui.add_space(8.);
        ui.checkbox(&mut next.show_tools, kit::emphasis(tr!("Show tool activity", "显示工具调用"), 14.));
        explanation(ui, tr!(
            "Show local retrieval and source checks alongside the answer. No tool arguments are displayed.",
            "在回答旁显示本地检索、来源核对等操作，不展示调用参数。"
        ));
        ui.add_space(8.);
        ui.separator();
        ui.add_space(8.);
        explanation(ui, tr!(
            "Changes save immediately. These settings do not enable tools or change model effort. Approval requests and errors always appear.",
            "更改会立即保存，不会开启工具或调整推理强度。授权请求和错误提示始终显示。"
        ));

        ui.add_space(12.);
        ui.collapsing(tr!("Advanced · Current conversation", "高级 · 当前会话"), |ui| {
            explanation(ui,tr!("Built-in assistance adapts to each question. Optional local preferences apply to this conversation only.",
                "内置能力随问题自动选择。手动指定的本地偏好只用于当前会话。"));
            customize(ui, cx);
        });
        let id = ui.scope_id().with("save-error");
        if next != cx.output {
            match next.save(&cx.store) {
                Ok(()) => {
                    cx.output = next;
                    ui.data_mut(|data| data.remove::<String>(id));
                    ui.ctx().request_repaint();
                }
                Err(error) => { ui.data_mut(|data| data.insert_temp(id, error.to_string())); }
            }
        }
        if let Some(error) = ui.data(|data| data.get_temp::<String>(id)) {
            ui.colored_label(ui.visuals().error_fg_color, trf!("Not saved: {error}", "未保存：{error}"));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_visibility_defaults_to_hidden_and_survives_reopen_independently(
    ) -> rd_core::Result<()> {
        let root = tempfile::Builder::new().prefix("rd-output-").tempdir()?;
        let path = root.path().join("app");
        let store = Store::open(&path)?;
        let initial = Preferences::load(&store)?;
        assert!(!initial.show_reasoning && !initial.show_tools);
        store.put(
            Table::Session,
            SCOPE,
            KEY,
            &serde_json::json!({"show_tools":true}),
        )?;
        let mut saved = Preferences::load(&store)?;
        assert!(!saved.show_reasoning && saved.show_tools);
        saved.show_reasoning = true;
        saved.show_tools = false;
        saved.save(&store)?;
        drop(store);
        let reopened = Store::open(&path)?;
        let saved = Preferences::load(&reopened)?;
        assert!(saved.show_reasoning && !saved.show_tools);
        Ok(())
    }
}
