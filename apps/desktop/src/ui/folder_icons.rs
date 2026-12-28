//! Built-in folder icon library. Uses the embedded Phosphor vector font only (no external
//! assets or network), with role defaults, folder-name keyword matching and user overrides.
use crate::ui::kit::{self, icons};
use egui::Ui;
use rd_core::tr;
use rd_store::{Store, Table};
use std::collections::BTreeMap;

pub(crate) type Overrides = BTreeMap<String, String>;

const TEMPLATE_KEY: &str = "project-template-icons-v1";
const PROJECT_KEY: &str = "project-folder-icons-v1";

pub(crate) struct Entry {
    pub id: &'static str,
    pub glyph: &'static str,
    pub en: &'static str,
    pub zh: &'static str,
}

pub(crate) const CATALOG: &[Entry] = &[
    Entry {
        id: "folder",
        glyph: icons::FOLDER,
        en: "Folder",
        zh: "普通文件夹",
    },
    Entry {
        id: "code",
        glyph: icons::CODE,
        en: "Source code",
        zh: "源代码",
    },
    Entry {
        id: "terminal",
        glyph: icons::TERMINAL,
        en: "Scripts / CLI",
        zh: "脚本与命令",
    },
    Entry {
        id: "file_text",
        glyph: icons::FILE_TEXT,
        en: "Manuscript",
        zh: "文稿与章节",
    },
    Entry {
        id: "edit",
        glyph: icons::PENCIL_LINE,
        en: "Drafts",
        zh: "草稿编辑",
    },
    Entry {
        id: "books",
        glyph: icons::BOOKS,
        en: "References",
        zh: "参考资料",
    },
    Entry {
        id: "bookmarks",
        glyph: icons::BOOKMARKS,
        en: "Bibliography",
        zh: "参考文献",
    },
    Entry {
        id: "notebook",
        glyph: icons::NOTEBOOK,
        en: "Notes",
        zh: "研究笔记",
    },
    Entry {
        id: "database",
        glyph: icons::DATABASE,
        en: "Datasets",
        zh: "数据集",
    },
    Entry {
        id: "scales",
        glyph: icons::SCALES,
        en: "Baselines",
        zh: "基线对照",
    },
    Entry {
        id: "target",
        glyph: icons::TARGET,
        en: "Benchmarks",
        zh: "基准测试",
    },
    Entry {
        id: "crosshair",
        glyph: icons::CROSSHAIR,
        en: "Targets / Aims",
        zh: "目标指标",
    },
    Entry {
        id: "chart_line",
        glyph: icons::CHART_LINE,
        en: "Results",
        zh: "实验结果",
    },
    Entry {
        id: "chart_bar",
        glyph: icons::CHART_BAR,
        en: "Plots",
        zh: "图表",
    },
    Entry {
        id: "chart_polar",
        glyph: icons::CHART_POLAR,
        en: "Analysis",
        zh: "统计分析",
    },
    Entry {
        id: "file_csv",
        glyph: icons::FILE_CSV,
        en: "Tables / CSV",
        zh: "表格数据",
    },
    Entry {
        id: "image",
        glyph: icons::IMAGE,
        en: "Figures / Assets",
        zh: "图片素材",
    },
    Entry {
        id: "flask",
        glyph: icons::FLASK,
        en: "Experiments",
        zh: "实验与测试",
    },
    Entry {
        id: "cpu",
        glyph: icons::CPU,
        en: "Models / Weights",
        zh: "模型与权重",
    },
    Entry {
        id: "brain",
        glyph: icons::BRAIN,
        en: "AI / Agents",
        zh: "智能体与模型",
    },
    Entry {
        id: "git_branch",
        glyph: icons::GIT_BRANCH,
        en: "Versions",
        zh: "版本分支",
    },
    Entry {
        id: "stack",
        glyph: icons::STACK,
        en: "Stacks / Layers",
        zh: "分层模块",
    },
    Entry {
        id: "tree",
        glyph: icons::TREE_STRUCTURE,
        en: "Structure",
        zh: "目录结构",
    },
    Entry {
        id: "flow",
        glyph: icons::FLOW_ARROW,
        en: "Pipeline",
        zh: "流程管线",
    },
    Entry {
        id: "sliders",
        glyph: icons::SLIDERS,
        en: "Configs",
        zh: "配置文件",
    },
    Entry {
        id: "package",
        glyph: icons::PACKAGE,
        en: "Packages",
        zh: "依赖与包",
    },
    Entry {
        id: "archive",
        glyph: icons::ARCHIVE,
        en: "Archives",
        zh: "归档备份",
    },
    Entry {
        id: "search",
        glyph: icons::MAGNIFYING_GLASS,
        en: "Retrieval",
        zh: "检索查找",
    },
    Entry {
        id: "wrench",
        glyph: icons::WRENCH,
        en: "Tools",
        zh: "工具脚本",
    },
    Entry {
        id: "screwdriver",
        glyph: icons::SCREWDRIVER,
        en: "Build",
        zh: "构建工具",
    },
    Entry {
        id: "lightbulb",
        glyph: icons::LIGHTBULB,
        en: "Ideas",
        zh: "研究想法",
    },
    Entry {
        id: "compass",
        glyph: icons::COMPASS,
        en: "Directions",
        zh: "方向探索",
    },
    Entry {
        id: "sparkle",
        glyph: icons::SPARKLE,
        en: "Highlights",
        zh: "亮点特性",
    },
    Entry {
        id: "signpost",
        glyph: icons::SIGNPOST,
        en: "Roadmap",
        zh: "路线规划",
    },
    Entry {
        id: "path",
        glyph: icons::PATH,
        en: "Paths",
        zh: "路径轨迹",
    },
    Entry {
        id: "kanban",
        glyph: icons::KANBAN,
        en: "Tasks",
        zh: "任务看板",
    },
    Entry {
        id: "check_circle",
        glyph: icons::CHECK_CIRCLE,
        en: "Verified",
        zh: "已核验",
    },
    Entry {
        id: "timer",
        glyph: icons::TIMER,
        en: "Benchmarks time",
        zh: "计时基准",
    },
    Entry {
        id: "hash",
        glyph: icons::HASH,
        en: "Index / Hash",
        zh: "索引与哈希",
    },
    Entry {
        id: "tag",
        glyph: icons::TAG,
        en: "Tags",
        zh: "标签",
    },
    Entry {
        id: "polygon",
        glyph: icons::POLYGON,
        en: "Geometry",
        zh: "几何结构",
    },
    Entry {
        id: "circuitry",
        glyph: icons::CIRCUITRY,
        en: "Hardware",
        zh: "硬件算子",
    },
    Entry {
        id: "cloud",
        glyph: icons::CLOUD,
        en: "Remote / Cloud",
        zh: "远端同步",
    },
    Entry {
        id: "globe",
        glyph: icons::GLOBE,
        en: "Web / Public",
        zh: "公开网络",
    },
];

pub(crate) fn glyph(id: &str) -> Option<&'static str> {
    CATALOG.iter().find(|e| e.id == id).map(|e| e.glyph)
}

pub(crate) fn label(id: &str) -> String {
    CATALOG
        .iter()
        .find(|e| e.id == id)
        .map(|e| tr!(e.en, e.zh).to_owned())
        .unwrap_or_else(|| tr!("Auto (by folder name)", "自动（按文件夹名匹配）").into())
}

pub(crate) fn role_default(role: usize) -> &'static str {
    match role {
        0 => icons::CODE,
        1 => icons::FILE_TEXT,
        2 => icons::SCALES,
        3 => icons::DATABASE,
        4 => icons::CHART_LINE,
        _ => icons::CHART_BAR,
    }
}

fn keyword_glyph(text: &str) -> Option<&'static str> {
    let t = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let pick = if has(&["data", "corpus", "sift", "gist", "数据"]) {
        Some("database")
    } else if has(&["base", "baseline", "reference", "基线", "基准"]) {
        Some("scales")
    } else if has(&["plot", "fig", "figure", "chart", "vis", "绘图", "图表"]) {
        Some("chart_bar")
    } else if has(&[
        "result", "log", "out", "metric", "output", "result", "结果", "日志",
    ]) {
        Some("chart_line")
    } else if has(&[
        "model",
        "weight",
        "ckpt",
        "checkpoint",
        "gguf",
        "模型",
        "权重",
    ]) {
        Some("cpu")
    } else if has(&["test", "bench", "eval", "测试", "评测"]) {
        Some("flask")
    } else if has(&["code", "src", "source", "script", "rust", "cpp", "代码"]) {
        Some("code")
    } else if has(&[
        "write",
        "manuscript",
        "paper",
        "tex",
        "draft",
        "文稿",
        "论文",
    ]) {
        Some("file_text")
    } else if has(&["note", "idea", "memo", "笔记", "想法"]) {
        Some("notebook")
    } else if has(&["cite", "bib", "ref", "参考"]) {
        Some("bookmarks")
    } else if has(&["config", "cfg", "toml", "yaml", "配置"]) {
        Some("sliders")
    } else if has(&[
        "asset", "media", "image", "png", "svg", "素材", "附件", "图片",
    ]) {
        Some("image")
    } else if has(&["git", "repo", "仓库", "分支"]) {
        Some("git_branch")
    } else if has(&["env", "venv", "dep", "pkg", "依赖", "环境"]) {
        Some("package")
    } else if has(&["doc", "manual", "readme", "文档", "说明"]) {
        Some("books")
    } else if has(&["tool", "cli", "util", "工具"]) {
        Some("terminal")
    } else {
        None
    };
    pick.and_then(glyph)
}

/// Resolve a folder icon by explicit user choice, then folder name keywords, then role default.
pub(crate) fn resolve(
    role: Option<usize>,
    name: &str,
    label: &str,
    purpose: &str,
    explicit: &str,
) -> &'static str {
    if let Some(g) = glyph(explicit) {
        return g;
    }
    if let Some(g) = keyword_glyph(name) {
        return g;
    }
    if let Some(r) = role.filter(|r| *r < 6) {
        return role_default(r);
    }
    keyword_glyph(&format!("{label} {purpose}")).unwrap_or(icons::FOLDER)
}

pub(crate) fn role_key(i: usize) -> String {
    format!("role:{i}")
}

pub(crate) fn link_key(relative: &str) -> String {
    format!("link:{relative}")
}

fn template_entry_key(template_id: &str, folder_name: &str) -> String {
    format!("{template_id}::{folder_name}")
}

pub fn template_explicit(overrides: &Overrides, template_id: &str, folder_name: &str) -> String {
    overrides
        .get(&template_entry_key(template_id, folder_name))
        .cloned()
        .unwrap_or_default()
}

pub fn project_role_explicit(overrides: &Overrides, i: usize) -> String {
    overrides.get(&role_key(i)).cloned().unwrap_or_default()
}

pub fn project_link_explicit(overrides: &Overrides, relative: &str) -> String {
    overrides
        .get(&link_key(relative))
        .cloned()
        .unwrap_or_default()
}

fn load_map(store: &Store, scope: &str, key: &str) -> Overrides {
    let raw = store
        .get::<Overrides>(Table::Session, scope, key)
        .ok()
        .flatten()
        .unwrap_or_default();
    raw.into_iter()
        .filter(|(_, v)| glyph(v).is_some())
        .take(512)
        .collect()
}

fn save_map(store: &Store, scope: &str, key: &str, map: &Overrides) {
    let clean: Overrides = map
        .iter()
        .filter(|(k, v)| glyph(v).is_some() && !k.is_empty() && k.len() <= 160)
        .take(512)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let _ = store.put(Table::Session, scope, key, &clean);
}

pub(crate) fn load_template_overrides(store: &Store) -> Overrides {
    load_map(store, "desktop", TEMPLATE_KEY)
}

pub(crate) fn save_template_overrides(store: &Store, map: &Overrides) {
    save_map(store, "desktop", TEMPLATE_KEY, map);
}

pub(crate) fn load_project_overrides(store: &Store, project_scope_key: &str) -> Overrides {
    load_map(store, project_scope_key, PROJECT_KEY)
}

pub(crate) fn save_project_overrides(store: &Store, project_scope_key: &str, map: &Overrides) {
    save_map(store, project_scope_key, PROJECT_KEY, map);
}

pub(crate) fn set_template_explicit(
    map: &mut Overrides,
    template_id: &str,
    folder_name: &str,
    icon_id: &str,
) {
    let key = template_entry_key(template_id, folder_name);
    if icon_id.is_empty() || glyph(icon_id).is_none() {
        map.remove(&key);
    } else {
        map.insert(key, icon_id.to_owned());
    }
}

pub(crate) fn set_project_explicit(map: &mut Overrides, key: String, icon_id: &str) {
    if icon_id.is_empty() || glyph(icon_id).is_none() {
        map.remove(&key);
    } else {
        map.insert(key, icon_id.to_owned());
    }
}

fn picker_body(ui: &mut Ui, explicit: &mut String) -> bool {
    let mut changed = false;
    ui.set_min_width(286.);
    if kit::action(
        ui,
        icons::FOLDER,
        tr!("Auto by folder name", "按名称自动匹配"),
    )
    .clicked()
    {
        explicit.clear();
        changed = true;
    }
    ui.separator();
    egui::Grid::new(ui.auto_id_with("folder-icon-grid"))
        .num_columns(8)
        .spacing([4., 4.])
        .show(ui, |ui| {
            for (i, entry) in CATALOG.iter().enumerate() {
                if i % 8 == 0 && i > 0 {
                    ui.end_row();
                }
                let chosen = explicit == entry.id;
                let fill = if chosen {
                    ui.visuals().selection.bg_fill
                } else {
                    egui::Color32::TRANSPARENT
                };
                let button = egui::Button::new(kit::icon(entry.glyph).size(17.))
                    .fill(fill)
                    .min_size(egui::vec2(28., 28.));
                if ui.add(button).on_hover_text(label(entry.id)).clicked() {
                    *explicit = entry.id.to_owned();
                    changed = true;
                }
            }
        });
    changed
}

/// A single menu button showing the current icon that opens the built-in icon chooser.
pub(crate) fn picker_button(
    ui: &mut Ui,
    current_glyph: &'static str,
    explicit: &mut String,
) -> bool {
    let mut changed = false;
    ui.menu_button(kit::icon(current_glyph).size(16.), |ui| {
        if picker_body(ui, explicit) {
            changed = true;
            ui.close();
        }
    })
    .response
    .on_hover_text(tr!("Choose a built-in folder icon", "选择内置文件夹图标"));
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_resolve_by_override_keyword_then_role_without_duplicates() {
        assert_eq!(resolve(None, "datasets", "", "", ""), icons::DATABASE);
        assert_eq!(
            resolve(Some(3), "corpus", "Corpus", "", ""),
            icons::DATABASE
        );
        assert_eq!(
            resolve(Some(0), "custom_folder_x", "Code", "", ""),
            icons::CODE
        );
        assert_eq!(resolve(None, "notebooks", "", "", "cpu"), icons::CPU);
        assert!(glyph("nonexistent-icon").is_none());
    }

    #[test]
    fn overrides_roundtrip_and_drop_unknown_icons() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut map = Overrides::new();
        set_template_explicit(&mut map, "standard", "code", "terminal");
        set_template_explicit(&mut map, "standard", "bad", "not-an-icon");
        save_template_overrides(&store, &map);
        let loaded = load_template_overrides(&store);
        assert_eq!(template_explicit(&loaded, "standard", "code"), "terminal");
        assert_eq!(template_explicit(&loaded, "standard", "bad"), "");
    }
}
