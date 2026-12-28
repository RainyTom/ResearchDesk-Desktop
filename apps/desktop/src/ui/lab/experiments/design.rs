//! Explicit, editable protocol and argv rows. No implicit shell quoting or path resolution.
use crate::{
    flow::lab::{Field, Form, Format, Mode, ProgramFields},
    ui::kit::{self, icons},
};
use egui::{TextEdit, Ui};
use rd_core::{tr, trf};
use rd_lab::{Direction, Run};
use std::sync::Arc;

fn field_row(ui: &mut Ui, label: &str, field: impl FnOnce(&mut Ui)) {
    let label_width = kit::text_width(ui, egui::RichText::new(label)).max(128.);
    let label = egui::Label::new(egui::RichText::new(label).weak()).wrap();
    if ui.available_width() < label_width + 290. {
        ui.add(label);
        ui.horizontal(field);
    } else {
        ui.horizontal(|ui| {
            ui.add_sized([label_width, 26.], label.halign(egui::Align::Min));
            field(ui);
        });
    }
}

fn text(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    field_row(ui, label, |ui| {
        ui.add(
            TextEdit::singleline(value)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
        )
        .accessible_name(label);
    });
}
fn path(
    ui: &mut Ui,
    label: &str,
    value: &mut String,
    hint: &str,
    field: Field,
    picked: &mut Option<Field>,
) {
    field_row(ui, label, |ui| {
        if kit::tool(ui, icons::FOLDER_OPEN, tr!("Browse…", "选择…")).clicked() {
            *picked = Some(field);
        }
        ui.add(
            TextEdit::singleline(value)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
        )
        .accessible_name(label);
    });
}
fn program(ui: &mut Ui, step: &mut ProgramFields, field: Field, picked: &mut Option<Field>) {
    path(
        ui,
        tr!("Program", "程序"),
        &mut step.exe,
        tr!(
            "Absolute .exe path or build output in the code folder",
            "本机绝对 .exe 或工程内生成路径"
        ),
        field,
        picked,
    );
    ui.horizontal_wrapped(|ui| {
        if kit::action(ui, icons::PLUS, tr!("Add argument", "添加参数")).clicked() {
            step.args.push(String::new());
        }
        kit::muted(
            ui,
            tr!(
                "Arguments are passed separately. Do not quote paths with spaces.",
                "每项独立传入，含空格的路径无需引号。"
            ),
        );
    });
    let mut remove = None;
    for (n, arg) in step.args.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.monospace(format!("{:>2}", n + 1));
            if kit::tool(ui, icons::X, tr!("Remove argument", "移除参数")).clicked() {
                remove = Some(n);
            }
            ui.add(TextEdit::singleline(arg).desired_width(f32::INFINITY));
        });
    }
    if let Some(i) = remove {
        step.args.remove(i);
    }
}

fn summary(ui: &mut Ui, form: &Form) {
    let Some(review) = &form.draft else { return };
    let unknown = tr!("Unspecified", "未指定");
    ui.label(kit::emphasis(tr!("Experiment draft", "实验草稿"), 16.));
    ui.weak(tr!(
        "These are proposed conditions, not results. Previewing does not start a run.",
        "以下是拟议条件，不是实测结果。预览不会启动运行。"
    ));
    ui.add(egui::Label::new(&form.hypothesis).wrap());
    let direction = if review.missing_direction {
        unknown
    } else {
        match form.direction {
            Direction::Higher => tr!("Higher is better", "越大越好"),
            Direction::Lower => tr!("Lower is better", "越小越好"),
        }
    };
    let seeds = match &review.pending_seed {
        Some(text) if text.is_empty() => unknown.to_owned(),
        Some(_) => tr!("Invalid first seed", "首个种子无效").to_owned(),
        None if form.more_seeds.is_empty() => form.seed.to_string(),
        None => format!("{}, {}", form.seed, form.more_seeds),
    };
    for (label, value) in [
        (tr!("Protocol", "评价协议"), form.name.as_str()),
        (tr!("Data scope", "数据范围"), form.data_scope.as_str()),
        (tr!("Constraints", "固定约束"), form.constraints.as_str()),
        (tr!("Primary metric", "主指标列"), form.metric.as_str()),
        (tr!("Unit", "指标单位"), form.unit.as_str()),
        (tr!("Direction", "方向"), direction),
        (tr!("Seeds", "种子"), seeds.as_str()),
    ] {
        let value = if value.trim().is_empty() { unknown } else { value };
        ui.add(egui::Label::new(trf!("{label}: {value}", "{label}：{value}")).wrap());
    }
}

pub(super) fn detached(ui: &mut Ui, form: &mut Form) {
    ui.collapsing(tr!("Correct protocol", "修订协议"), |ui| {
        protocol(ui, form);
        schedule(ui, form);
    });
    summary(ui, form);
}

pub(super) fn fields(ui: &mut Ui, form: &mut Form, parents: &[Arc<Run>]) -> Option<Field> {
    let parent = match &form.mode {
        Mode::Baseline => None,
        Mode::Branch(run) | Mode::Repair(run) => Some(run.id),
    };
    if !matches!(form.mode, Mode::Repair(_)) {
        let mut selected = parent;
        field_row(ui, tr!("Inherit from", "继承自"), |ui| {
            kit::combo("parent-run")
                .width(ui.available_width())
                .wrap()
                .selected_text(
                    parents
                        .iter()
                        .find(|r| Some(r.id) == parent)
                        .map_or(tr!("Independent baseline", "独立基线"), |r| {
                            r.experiment.hypothesis.as_str()
                        }),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut selected,
                        None,
                        tr!("Independent baseline", "独立基线"),
                    );
                    for run in parents {
                        ui.selectable_value(
                            &mut selected,
                            Some(run.id),
                            format!(
                                "{} · {}",
                                run.experiment.hypothesis,
                                &run.id.to_string()[..8]
                            ),
                        );
                    }
                });
        });
        if selected != parent {
            if let Some(run) = parents.iter().find(|r| Some(r.id) == selected) {
                form.choose_parent(run.clone());
            } else {
                form.choose_baseline();
            }
        }
    }
    if form.draft.is_none() {
        return corrections(ui, form);
    }
    summary(ui, form);
    let mut picked = None;
    ui.collapsing(tr!("Correct protocol and run settings", "修订协议与运行设置"), |ui| {
        picked = corrections(ui, form);
    });
    ui.separator();
    ui.label(kit::emphasis(tr!("Evaluation program", "最终评价程序"), 16.));
    program(ui, &mut form.program, Field::Program, &mut picked);
    picked
}

fn protocol(ui: &mut Ui, form: &mut Form) {
    let objective = tr!("Experiment objective", "实验目标");
    ui.weak(objective);
    ui.add(
        TextEdit::multiline(&mut form.hypothesis)
            .desired_rows(2)
            .desired_width(f32::INFINITY),
    )
    .accessible_name(objective);
    text(
        ui,
        tr!("Fixed evaluation", "固定评价协议"),
        &mut form.name,
        tr!("Evaluation protocol and version", "评价协议与版本"),
    );
    text(
        ui,
        tr!("Data scope", "数据范围"),
        &mut form.data_scope,
        tr!("Dataset, split and range", "数据集、划分及范围"),
    );
    text(
        ui,
        tr!("Constraints", "固定约束"),
        &mut form.constraints,
        tr!(
            "k, threads, budget and other fixed conditions",
            "k、线程数、预算及其他约束"
        ),
    );
    ui.add_space(6.);
    ui.separator();
    ui.label(kit::emphasis(tr!("Metric mapping", "指标映射"), 16.));
    text(
        ui,
        tr!("Primary metric", "主指标列"),
        &mut form.metric,
        tr!("Numeric column name", "数值列名"),
    );
    text(
        ui,
        tr!("Unit", "指标单位"),
        &mut form.unit,
        tr!("e.g. ratio, ms or QPS", "如 ratio、ms 或 QPS"),
    );
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("Direction", "方向"));
        let missing = form.draft.as_ref().is_some_and(|review| review.missing_direction);
        let mut selected = (!missing).then_some(form.direction);
        for (direction, title) in [
            (Direction::Higher, tr!("Higher is better", "越大越好")),
            (Direction::Lower, tr!("Lower is better", "越小越好")),
        ] {
            if ui.selectable_value(&mut selected, Some(direction), title).clicked() {
                form.direction = direction;
                if let Some(review) = &mut form.draft {
                    review.choose_direction();
                }
            }
        }
    });
}

fn corrections(ui: &mut Ui, form: &mut Form) -> Option<Field> {
    let mut picked = None;
    protocol(ui, form);
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(
            &mut form.format,
            Format::Jsonl,
            tr!("JSONL on stdout", "标准输出 JSONL"),
        );
        ui.selectable_value(
            &mut form.format,
            Format::Project,
            tr!("CSV in code folder", "工程内 CSV"),
        );
        ui.selectable_value(
            &mut form.format,
            Format::Artifact,
            tr!("CSV in output folder", "输出目录 CSV"),
        );
    });
    match form.format {
        Format::Jsonl => (),
        Format::Project => path(
            ui,
            tr!("CSV path", "CSV 路径"),
            &mut form.csv,
            tr!(
                "Relative to code folder; copied when the run ends",
                "工程相对路径，结束时复制该文件"
            ),
            Field::Csv,
            &mut picked,
        ),
        Format::Artifact => text(
            ui,
            tr!("Artifact path", "产物路径"),
            &mut form.csv,
            tr!(
                "File relative to RD_OUTPUT_DIR",
                "相对 RD_OUTPUT_DIR 的文件名"
            ),
        ),
    }
    ui.collapsing(tr!("Steps and filters", "步号与筛选条件"), |ui| {
        text(
            ui,
            tr!("Step column", "步号列"),
            &mut form.step,
            tr!(
                "Leave blank only if exactly one row matches",
                "留空时应只有一条匹配记录"
            ),
        );
        ui.label(tr!(
            "Filters · One per line, all must match exactly",
            "筛选条件 · 每行一组，全部精确匹配"
        ));
        ui.add(
            TextEdit::multiline(&mut form.filters)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text(tr!("column=value, e.g. ef=32", "列名=值，例如 ef=32")),
        );
    });
    if form.draft.is_none() {
        ui.add_space(6.);
        ui.separator();
        ui.label(kit::emphasis(tr!("Evaluation program", "最终评价程序"), 16.));
        program(ui, &mut form.program, Field::Program, &mut picked);
    }
    ui.collapsing(tr!("Comparison and rerun settings", "对照与重跑 · 评价脚本、变量和输入"), |ui| {
        path(
            ui,
            tr!("Evaluation script", "评价脚本"),
            &mut form.evaluator,
            tr!("Relative to code folder; required to compare or rerun", "工程相对路径，比较与重跑需要"),
            Field::Evaluator,
            &mut picked,
        );
        path(
            ui,
            tr!("Current change", "本次改动"),
            &mut form.variable,
            tr!("Source or configuration path allowed to vary", "允许在对照中变化的源码或配置路径"),
            Field::Variable,
            &mut picked,
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("Extra configuration and lockfiles", "额外配置 / 锁文件"));
            if kit::action(ui, icons::FILE_PLUS, tr!("Choose file…", "选择文件…")).clicked() {
                picked = Some(Field::Config);
            }
        });
        ui.add(
            TextEdit::multiline(&mut form.extra)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text(tr!("One relative path per line. Source and common build files are included by default.", "每行一个相对路径；默认包含源码及常用构建文件")),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("External data and weights · Fingerprinted, not copied", "外部数据 / 权重 · 只计算指纹，不复制"));
            if kit::action(ui, icons::FILE_PLUS, tr!("File…", "文件…")).clicked() {
                picked = Some(Field::Input);
            }
            if kit::action(ui, icons::FOLDER_OPEN, tr!("Folder…", "目录…")).clicked() {
                picked = Some(Field::DataFolder);
            }
        });
        ui.add(
            TextEdit::multiline(&mut form.inputs)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text(tr!("One absolute path per line. Required to compare or rerun under the same conditions.", "每行一个绝对路径；未声明时不比较、不作原条件重跑")),
        );
    });
    egui::CollapsingHeader::new(trf!("Build steps · {}", "预构建步骤 · {}", form.build.len()))
        .id_salt("lab-build-steps")
        .show(ui, |ui| {
            if kit::action(ui, icons::PLUS, tr!("Add build step", "添加预构建步骤")).clicked() {
                form.build.push(ProgramFields::default());
            }
            if !form.build.is_empty() {
                kit::muted(
                    ui,
                    tr!("Build steps must produce the specified executable in the code folder. All steps share the working directory, timeout and explicit environment.", "预构建必须生成指定的工程内最终程序。各步骤使用相同工作目录、超时和显式环境。"),
                );
            }
            let mut remove = None;
            for (i, step) in form.build.iter_mut().enumerate() {
                ui.push_id(("build", i), |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(trf!("Build {}", "构建 {}", i + 1));
                        if kit::tool(ui, icons::X, tr!("Remove step", "移除此步")).clicked() {
                            remove = Some(i);
                        }
                    });
                    program(ui, step, Field::Builder(i), &mut picked);
                });
            }
            if let Some(i) = remove {
                form.build.remove(i);
            }
        });
    schedule(ui, form);
    ui.collapsing(tr!("Working directory and environment", "工作目录与环境变量"), |ui| {
        path(
            ui,
            tr!("Working directory", "工作目录"),
            &mut form.cwd,
            tr!("Leave blank for the code folder root", "留空表示工程根目录"),
            Field::Cwd,
            &mut picked,
        );
        ui.label(tr!("Environment · One name=value pair per line. Never enter secrets.", "环境变量 · 每行 名称=值，禁止填入密钥"));
        ui.add(
            TextEdit::multiline(&mut form.env)
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        );
        kit::muted(ui, tr!("RD_RUN_ID, RD_OUTPUT_DIR and RD_SEED are set automatically, plus PYTHONHASHSEED for Python. Check that the evaluator uses the seed.", "自动注入 RD_RUN_ID、RD_OUTPUT_DIR、RD_SEED，Python 同时固定 PYTHONHASHSEED。请确认评价器确实使用了该种子。"));
    });
    picked
}

fn schedule(ui: &mut Ui, form: &mut Form) {
    ui.separator();
    ui.label(kit::emphasis(tr!("Run schedule", "运行安排"), 16.));
    ui.horizontal_wrapped(|ui| {
        let label = tr!("First seed", "首个种子");
        ui.label(label);
        if let Some(review) = &mut form.draft {
            let mut input = review.pending_seed.take().unwrap_or_else(|| form.seed.to_string());
            let response = ui.add(
                TextEdit::singleline(&mut input)
                    .desired_width(106.)
                    .hint_text(tr!("Unspecified", "未指定")),
            );
            if response.changed() {
                review.edit_seed();
            }
            response.accessible_name(label);
            if let Ok(seed) = input.parse::<u32>()
                && input.bytes().all(|b| b.is_ascii_digit())
            {
                form.seed = seed;
            } else {
                review.pending_seed = Some(input);
            }
        } else {
            ui.add(egui::DragValue::new(&mut form.seed))
                .accessible_name(label);
        }
        let label = tr!("Timeout per step", "每步超时");
        ui.label(label);
        ui.add(
            egui::DragValue::new(&mut form.timeout_s)
                .range(1..=u64::MAX)
                .suffix(tr!(" s", " 秒")),
        )
        .accessible_name(label);
    });
    text(
        ui,
        tr!("More seeds", "追加种子"),
        &mut form.more_seeds,
        tr!("Optional · comma separated", "可选，逗号分隔"),
    );
    let limit = crate::flow::lab::MAX_SEEDS;
    kit::muted(ui, &trf!(
        "Leave blank to run once. A series allows {limit} distinct seeds and 30 minutes total. Review the full list before running.",
        "留空只运行一次。批次含首个种子最多 {limit} 个，不可重复，合计限时 30 分钟。运行前核对完整清单。"
    ));
}
