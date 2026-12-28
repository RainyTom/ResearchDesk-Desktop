//! Research Context editor. This is the growing constraint picture that guides the
//! Agent's work across project turns, not a one-off prompt field to fill completely.
use super::*;
use crate::flow::research::standing::{EnvPolicy, StandingProtocol};
use egui::{Frame, Margin, Stroke, TextEdit};

impl Panel {
    pub(super) fn standing_summary_chip(&self) -> Option<String> {
        if self.standing_draft.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if self.standing_draft.env_policy != EnvPolicy::Unspecified {
            parts.push(self.standing_draft.env_policy.label().to_owned());
        }
        if !self.standing_draft.fixed_params.trim().is_empty() {
            parts.push(tr!("fixed params", "固定参数").to_owned());
        }
        if !self.standing_draft.hardware_env.trim().is_empty() {
            parts.push(tr!("env", "环境").to_owned());
        }
        if !self.standing_draft.metrics_protocol.trim().is_empty() {
            parts.push(tr!("metric protocol", "指标口径").to_owned());
        }
        if !self.standing_draft.custom_rules.trim().is_empty() || parts.is_empty() {
            parts.push(tr!("rules", "要求").to_owned());
        }
        Some(parts.join(" · "))
    }

    fn save_standing(&mut self, cx: &mut Desk) {
        let draft = self.standing_draft.clone();
        match draft.save(&cx.store, &cx.key()) {
            Ok(()) => {
                self.standing_msg.clear();
            }
            Err(e) => {
                self.standing_msg = trf!(
                    "Not saved yet ({e}). Check for API keys or passwords and shorten long fields.",
                    "尚未保存（{e}）。请检查是否含密钥口令或字段过长。"
                );
            }
        }
    }

    pub(super) fn open_standing_editor(&mut self, cx: &mut Desk) {
        self.standing_open = true;
        self.standing_draft = StandingProtocol::load(&cx.store, &cx.key());
        self.open(cx, Page::Chat);
    }

    pub(super) fn standing_bar(&mut self, ui: &mut Ui, cx: &mut Desk) {
        let chip_label = match self.standing_summary_chip() {
            Some(summary) => format!("{}：{}", tr!("Research Context", "研究上下文"), summary),
            None => tr!("Research Context (Harness)", "研究上下文（Harness）").to_owned(),
        };
        ui.horizontal_wrapped(|ui| {
            if kit::choice(ui, self.standing_open, icons::SLIDERS, &chip_label).on_hover_text(tr!(
                "The evolving research context that keeps project work grounded: topic and literature, environment, fixed parameters, execution scope and metrics. It can start incomplete and grow as the project does.",
                "随课题研究逐步生长的上下文：研究问题与文献依据、实验环境、固定参数、执行边界与评测口径。开始时可以只有雏形，在研究过程中完善。"
            )).clicked() {
                self.standing_open = !self.standing_open;
            }
            if !self.standing_draft.is_empty() {
                kit::muted(ui, tr!("Guides every AI turn in this project", "贯穿本课题每一次 AI 工作"));
            }
        });

        if !self.standing_open {
            return;
        }
        Frame::NONE
            .fill(ui.visuals().panel_fill)
            .stroke(Stroke::new(1., ui.visuals().widgets.noninteractive.bg_stroke.color))
            .corner_radius(10)
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(kit::icon(icons::SLIDERS).size(16.).color(ui.visuals().hyperlink_color));
                    ui.label(kit::emphasis(tr!("Research Context for this project", "本课题的研究上下文"), 14.));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kit::tool(ui, icons::X, tr!("Close editor", "关闭编辑器")).clicked() {
                            self.standing_open = false;
                        }
                    });
                });
                kit::muted(ui, tr!(
                    "Starts as a sketch and is refined as the research develops. Agent work should use this context together with verified literature, not invent missing constraints. Valid edits save immediately.",
                    "可以从雏形开始，在研究过程中补齐。Agent 需要结合已核对的文献使用这些上下文，不能把未知条件编成规则。有效修改会立即保存。"
                ));
                ui.add_space(6.);

                ui.label(egui::RichText::new(tr!("Execution environment policy", "执行位置策略")).size(12.5).strong());
                ui.horizontal_wrapped(|ui| {
                    for policy in EnvPolicy::ALL {
                        let glyph = match policy {
                            EnvPolicy::Unspecified => icons::COMPASS,
                            EnvPolicy::LocalVerify => icons::CPU,
                            EnvPolicy::RemoteFormal => icons::GLOBE,
                            EnvPolicy::LocalThenRemote => icons::FLOW_ARROW,
                        };
                        if kit::choice(ui, self.standing_draft.env_policy == policy, glyph, policy.label()).clicked() {
                            self.standing_draft.env_policy = policy;
                            self.save_standing(cx);
                        }
                    }
                });
                ui.add_space(4.);

                let mut changed = false;
                changed |= standing_field(
                    ui,
                    tr!("Environment (hardware, OS, remote cluster / partition, dependency versions)", "实验环境（本机硬件、系统，远端集群/分区/队列，依赖与编译器版本）"),
                    &mut self.standing_draft.hardware_env,
                    tr!("e.g. Local: 16C/64GB for smoke only; Remote: slurm partition a100, CUDA 12.4, conda env bench", "例如：本机 16C/64GB 只做冒烟；远端 slurm 分区 a100、CUDA 12.4、环境 bench"),
                    2,
                );
                changed |= standing_field(
                    ui,
                    tr!("Fixed parameters (apply unless changed by user in current message)", "固定实验参数（除非当前消息明确要求改，否则保持不变）"),
                    &mut self.standing_draft.fixed_params,
                    tr!("e.g. k=10, threads=8, M=16, efConstruction=200, warm-up 10s", "例如：k=10、线程数 8、M=16、efConstruction=200、预热 10 秒"),
                    2,
                );
                changed |= standing_field(
                    ui,
                    tr!("Dataset & split protocol", "数据集与划分口径"),
                    &mut self.standing_draft.dataset_protocol,
                    tr!("e.g. Fixed SIFT1M subset hash/version, disjoint query split, no leakage", "例如：固定某版本 SIFT1M 子集、查询集与库集严格不重叠"),
                    2,
                );
                changed |= standing_field(
                    ui,
                    tr!("Metric, unit, direction, seeds & repetitions", "指标、单位、方向、seed 与重复次数"),
                    &mut self.standing_draft.metrics_protocol,
                    tr!("e.g. recall@10 higher is better; seeds 0/1/2, report mean and sample std", "例如：recall@10 越大越好；seed 0/1/2，报告均值和样本标准差"),
                    2,
                );
                changed |= standing_field(
                    ui,
                    tr!("Other research constraints", "其他研究约束"),
                    &mut self.standing_draft.custom_rules,
                    tr!("e.g. Never run formal full-scale jobs locally; do not install dependencies without asking; non-zero exit never counts as success.", "例如：正式全量实验绝不在本机跑；未经询问不装依赖；非零退出的数字不算有效结果。"),
                    3,
                );
                if changed {
                    self.save_standing(cx);
                }

                if !self.standing_msg.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.standing_msg);
                }

                ui.horizontal_wrapped(|ui| {
                    if kit::action(ui, icons::ARROW_COUNTER_CLOCKWISE, tr!("Clear all", "清空全部常驻要求")).clicked() {
                        self.standing_draft = StandingProtocol::default();
                        self.save_standing(cx);
                    }
                    kit::muted(ui, tr!(
                        "This is the context the Agent receives with the project's verified materials.",
                        "这是 Agent 在课题中配合已核对材料收到的研究上下文。"
                    ));
                });
                if let Ok(Some(block)) = self.standing_draft.system_block() {
                    egui::CollapsingHeader::new(tr!("View the Research Context sent to the Agent", "查看交给 Agent 的研究上下文"))
                        .id_salt("standing-preview")
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(block).monospace().size(11.5)).wrap());
                        });
                }
            });
    }
}

fn standing_field(ui: &mut Ui, title: &str, value: &mut String, hint: &str, rows: usize) -> bool {
    ui.label(egui::RichText::new(title).size(12.5).strong());
    let changed = ui
        .add(
            TextEdit::multiline(value)
                .desired_rows(rows)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
        )
        .accessible_name(title)
        .changed();
    ui.add_space(4.);
    changed
}
