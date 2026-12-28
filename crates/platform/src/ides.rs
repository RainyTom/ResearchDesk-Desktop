//! Passive discovery of native Windows IDEs. Registry entries are hints, not launch commands.
use crate::{
    paths::{Access, Dir},
    OpenAdapter, OpenApp,
};
use rd_core::{DeskError, Result};
use std::{env, fs, path::{Path, PathBuf}, ptr};
use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
        HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, RRF_RT_REG_SZ,
    },
};

/// An installed IDE and its validated project-folder adapter.
#[derive(Clone, Debug)]
pub struct IdeApp {
    pub name: &'static str,
    pub app: OpenApp,
}

struct Product {
    name: &'static str,
    adapter: OpenAdapter,
    exe: &'static str,
    display: &'static str,
}

const PRODUCTS: &[Product] = &[
    Product { name: "VS Code", adapter: OpenAdapter::VsCode, exe: "Code.exe", display: "Microsoft Visual Studio Code" },
    Product { name: "PyCharm", adapter: OpenAdapter::PyCharm, exe: "pycharm64.exe", display: "PyCharm" },
    Product { name: "IntelliJ IDEA", adapter: OpenAdapter::Idea, exe: "idea64.exe", display: "IntelliJ IDEA" },
    Product { name: "VS Code Insiders", adapter: OpenAdapter::VsCode, exe: "Code - Insiders.exe", display: "Microsoft Visual Studio Code Insiders" },
    Product { name: "VS Code Insiders", adapter: OpenAdapter::VsCode, exe: "code-insiders.exe", display: "Microsoft Visual Studio Code Insiders" },
];

fn product(path: &Path) -> Option<&'static Product> {
    let file = path.file_name()?.to_str()?;
    PRODUCTS.iter().find(|p| file.eq_ignore_ascii_case(p.exe))
}

impl Product {
    fn installed(&self, dir: &Path) -> PathBuf {
        if self.adapter == OpenAdapter::VsCode {
            dir.join(self.exe)
        } else {
            dir.join("bin").join(self.exe)
        }
    }

    fn icon<'a>(&self, text: &'a str) -> Option<&'a Path> {
        let file = match text.rsplit_once(',') {
            Some((file, index)) if index.trim().parse::<i32>().is_ok() => file,
            _ => text,
        };
        let path = unquote(file);
        (product(path)?.exe == self.exe).then_some(path)
    }
}

fn unquote(value: &str) -> &Path {
    let value = value.trim();
    Path::new(value.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(value))
}

/// Reject missing, aliased or unsupported programs using the same checks as handoff.
pub fn inspect(path: &Path) -> Result<IdeApp> {
    let ide = product(path).ok_or_else(|| DeskError::Invalid(rd_core::tr!(
        "Select the VS Code, PyCharm or IntelliJ IDEA executable.",
        "请选择 VS Code、PyCharm 或 IntelliJ IDEA 的可执行文件"
    ).into()))?;
    let app = OpenApp::Program { exe: path.to_owned(), adapter: ide.adapter };
    app.validate()?;
    Ok(IdeApp { name: ide.name, app })
}

/// Return one validated installation per adapter, preferring stable VS Code over Insiders.
pub fn discover() -> Vec<IdeApp> {
    let mut found = Vec::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for ide in PRODUCTS {
            let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{}", ide.exe);
            if let Some(value) = value(hive, &key, "") {
                consider(&mut found, ide, unquote(&value));
            }
        }
    }
    if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        programs(&mut found, &local.join("Programs"));
        toolbox(&mut found, &local.join(r"JetBrains\Toolbox\apps"));
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = env::var_os(var) {
            programs(&mut found, Path::new(&root));
        }
    }
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        uninstall(&mut found, hive, r"Software\Microsoft\Windows\CurrentVersion\Uninstall");
    }
    uninstall(&mut found, HKEY_LOCAL_MACHINE, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall");
    found.sort_by_key(|app| PRODUCTS.iter().position(|p| p.adapter == app.app.adapter()));
    found
}

fn consider(found: &mut Vec<IdeApp>, ide: &Product, path: &Path) {
    if product(path).is_none_or(|p| p.exe != ide.exe) {
        return;
    }
    let previous = found.iter().position(|old| old.app.adapter() == ide.adapter);
    if previous.is_some_and(|i| found[i].name == ide.name || ide.name != "VS Code") {
        return;
    }
    if let Ok(app) = inspect(path) {
        if let Some(i) = previous {
            found[i] = app;
        } else {
            found.push(app);
        }
    }
}

fn programs(found: &mut Vec<IdeApp>, root: &Path) {
    for ide in PRODUCTS.iter().filter(|p| p.adapter == OpenAdapter::VsCode) {
        let folder = if ide.exe == "Code.exe" { "Microsoft VS Code" } else { "Microsoft VS Code Insiders" };
        consider(found, ide, &ide.installed(&root.join(folder)));
    }
    for dir in [root.to_owned(), root.join("JetBrains")] {
        jetbrains(found, &dir);
    }
}

// Only inspect immediate product directories, never arbitrary descendant trees.
fn directories(parent: &Path, limit: usize, mut visit: impl FnMut(&str, &Path)) {
    let Ok(dir) = Dir::open(parent, Access::Material) else { return };
    let Ok(entries) = fs::read_dir(&dir.path) else { return };
    for entry in entries.take(limit).flatten() {
        if let Some(name) = entry.file_name().to_str() {
            visit(name, &entry.path());
        }
    }
}

fn jetbrains(found: &mut Vec<IdeApp>, dir: &Path) {
    directories(dir, 256, |name, path| {
        let lower = name.to_ascii_lowercase();
        let adapter = if lower.starts_with("pycharm") {
            OpenAdapter::PyCharm
        } else if lower.starts_with("intellij idea") || lower.starts_with("intellijidea") {
            OpenAdapter::Idea
        } else {
            return;
        };
        if let Some(ide) = PRODUCTS.iter().find(|p| p.adapter == adapter) {
            consider(found, ide, &ide.installed(path));
        }
    });
}

fn toolbox(found: &mut Vec<IdeApp>, apps: &Path) {
    jetbrains(found, apps);
    // Legacy Toolbox used apps/<product>/ch-<channel>/<build>/bin.
    for (vendor, exe) in [("PyCharm-P", "pycharm64.exe"), ("PyCharm-C", "pycharm64.exe"),
                          ("IDEA-U", "idea64.exe"), ("IDEA-C", "idea64.exe")] {
        let Some(ide) = product(Path::new(exe)) else { continue };
        for channel in ["ch-0", "ch-1"] {
            directories(&apps.join(vendor).join(channel), 24, |name, build| {
                if name.starts_with(|c: char| c.is_ascii_digit()) {
                    consider(found, ide, &ide.installed(build));
                }
            });
        }
    }
}

// REG_SZ only. Never expand environment references, read uninstall commands or parse shell syntax.
fn value(hive: HKEY, key: &str, field: &str) -> Option<String> {
    let key: Vec<_> = key.encode_utf16().chain([0]).collect();
    let field: Vec<_> = field.encode_utf16().chain([0]).collect();
    let mut buf = [0u16; 2048];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    // SAFETY: both strings are terminated, and bytes is the writable buffer size in bytes.
    let status = unsafe {
        RegGetValueW(hive, key.as_ptr(), field.as_ptr(), RRF_RT_REG_SZ,
            ptr::null_mut(), buf.as_mut_ptr().cast(), &mut bytes)
    };
    if status != ERROR_SUCCESS || bytes % 2 != 0 {
        return None;
    }
    let text = buf.get(..bytes as usize / 2)?.strip_suffix(&[0])?;
    if text.is_empty() || text.contains(&0) {
        return None;
    }
    String::from_utf16(text).ok()
}

fn uninstall(found: &mut Vec<IdeApp>, hive: HKEY, branch: &str) {
    let key: Vec<_> = branch.encode_utf16().chain([0]).collect();
    let mut handle = ptr::null_mut();
    // SAFETY: the predefined hive is valid, key is terminated and handle is writable.
    if unsafe { RegOpenKeyExW(hive, key.as_ptr(), 0, KEY_ENUMERATE_SUB_KEYS, &mut handle) } != ERROR_SUCCESS {
        return;
    }
    let mut name = [0u16; 256];
    for index in 0..2048 {
        if found.len() == 3 && found.iter().any(|app| app.name == "VS Code") {
            break;
        }
        let mut len = name.len() as u32;
        // SAFETY: handle stays open, len counts writable UTF-16 units; optional outputs are null.
        let status = unsafe {
            RegEnumKeyExW(handle, index, name.as_mut_ptr(), &mut len,
                ptr::null(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut())
        };
        if status != ERROR_SUCCESS {
            break;
        }
        let Ok(subkey) = String::from_utf16(&name[..len as usize]) else { continue };
        let key = format!(r"{branch}\{subkey}");
        let Some(display) = value(hive, &key, "DisplayName") else { continue };
        let display = display.strip_prefix("JetBrains ").unwrap_or(&display);
        for ide in PRODUCTS.iter().filter(|p| display.starts_with(p.display)) {
            if let Some(dir) = value(hive, &key, "InstallLocation") {
                consider(found, ide, &ide.installed(unquote(&dir)));
            }
            if let Some(icon) = value(hive, &key, "DisplayIcon")
                && let Some(path) = ide.icon(&icon)
            {
                consider(found, ide, path);
            }
        }
    }
    // SAFETY: the successful RegOpenKeyExW above transferred one handle; no further users.
    unsafe { RegCloseKey(handle) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_names_select_the_matching_project_adapter() {
        for (file, name, adapter) in [
            ("Code.exe", "VS Code", OpenAdapter::VsCode),
            (
                "Code - Insiders.exe",
                "VS Code Insiders",
                OpenAdapter::VsCode,
            ),
            ("PYCHARM64.EXE", "PyCharm", OpenAdapter::PyCharm),
            ("idea64.exe", "IntelliJ IDEA", OpenAdapter::Idea),
        ] {
            let ide = product(Path::new(file)).unwrap();
            assert_eq!((ide.name, ide.adapter), (name, adapter));
            assert!(inspect(Path::new(file)).is_err());
        }
        for file in [
            "idea.exe",
            "idea64.exe.lnk",
            "pycharm.cmd",
            "code.exe --reuse-window",
        ] {
            assert!(product(Path::new(file)).is_none());
        }
    }

    #[test]
    fn uninstall_icon_accepts_paths_not_commands_or_other_products() {
        let ide = product(Path::new("idea64.exe")).unwrap();
        let path = r"C:\开发工具\IDEA\bin\idea64.exe";
        assert_eq!(ide.icon(&format!("\"{path}\",0")), Some(Path::new(path)));
        assert!(ide.icon(&format!("\"{path}\" --flag")).is_none());
        assert!(ide.icon(r"C:\other\pycharm64.exe,0").is_none());
        assert!(ide.icon(r"C:\other\idea64.exe,bad").is_none());
    }
}
