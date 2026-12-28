//! Keep the mutable process language isolated from unrelated unit tests.
use rd_core::{trf, DeskError, Language};

#[test]
fn display_language_changes_messages_not_user_content() {
    let title = "目录/研究想法/跨语言检索.md";
    let error = DeskError::Missing(title.to_owned());
    let describe = || trf!("Open {title} (page {})", "打开 {title}（第 {} 页）", 7);
    assert_eq!(describe(), "Open 目录/研究想法/跨语言检索.md (page 7)");
    Language::SimplifiedChinese.activate();
    assert_eq!(describe(), "打开 目录/研究想法/跨语言检索.md（第 7 页）");
    assert_eq!(error.to_string(), "未找到：目录/研究想法/跨语言检索.md");
    Language::English.activate();
    assert_eq!(error.to_string(), "Not found: 目录/研究想法/跨语言检索.md");
}
