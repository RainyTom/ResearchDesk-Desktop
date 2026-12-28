use rd_library::{arxiv_id, normalize_doi, Field};

pub(super) fn resolver(field: Field, raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let (base, id) = match field {
        Field::Arxiv => ("https://arxiv.org/abs/", arxiv_id(raw)?),
        Field::Doi => ("https://doi.org/", normalize_doi(raw)?),
        _ => return None,
    };
    if !id.is_ascii()
        || id.contains(['%', '?', '#', '@', ':', '\\', '<', '>', '"'])
        || id.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return None;
    }
    Some(format!("{base}{id}"))
}
pub(super) fn show(ui: &mut egui::Ui, field: Field, value: &str) {
    let Some(url) = resolver(field, value) else {
        ui.add(egui::Label::new(value).wrap().selectable(true));
        return;
    };
    let resp = ui.link(value).on_hover_text(&url);
    resp.context_menu(|ui| {
        if ui
            .button(rd_core::tr!("Copy identifier", "复制标识符"))
            .clicked()
        {
            ui.ctx().copy_text(value.trim().into());
            ui.close();
        }
        if ui.button(rd_core::tr!("Copy link", "复制链接")).clicked() {
            ui.ctx().copy_text(url.clone());
            ui.close();
        }
    });
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hnsw_doi_and_arxiv_forms() {
        assert_eq!(
            resolver(Field::Doi, "10.48550/arXiv.1603.09320").as_deref(),
            Some("https://doi.org/10.48550/arxiv.1603.09320")
        );
        assert_eq!(
            resolver(Field::Doi, "https://doi.org/10.1145/3150218.3150219").as_deref(),
            Some("https://doi.org/10.1145/3150218.3150219")
        );
        assert_eq!(
            resolver(Field::Doi, "doi:10.1000/(abc)/123").as_deref(),
            Some("https://doi.org/10.1000/(abc)/123")
        );
        assert_eq!(
            resolver(Field::Arxiv, "arXiv:1603.09320v2").as_deref(),
            Some("https://arxiv.org/abs/1603.09320v2")
        );
        assert_eq!(
            resolver(Field::Arxiv, "https://arxiv.org/abs/1603.09320v3").as_deref(),
            Some("https://arxiv.org/abs/1603.09320v3")
        );
        assert_eq!(
            resolver(Field::Arxiv, "10.48550/arXiv.1603.09320").as_deref(),
            Some("https://arxiv.org/abs/1603.09320")
        );
    }
    #[test]
    fn old_arxiv_and_fields() {
        assert_eq!(
            resolver(Field::Arxiv, "hep-th/9901001v1").as_deref(),
            Some("https://arxiv.org/abs/hep-th/9901001v1")
        );
        assert_eq!(
            resolver(Field::Arxiv, "https://arxiv.org/pdf/cs/0601001.pdf").as_deref(),
            Some("https://arxiv.org/abs/cs/0601001")
        );
        assert_eq!(resolver(Field::Title, "1603.09320"), None);
    }
    #[test]
    fn rejects_injection_and_malicious() {
        let doi_bad = [
            "https://evil.com/10.1234/x",
            "https://doi.org@evil.com/10.1234/x",
            "//doi.org/10.1234/x",
            "https://doi.org/10.1234/x?r=1",
            "https://doi.org/10.1234/x#f",
            "10.1234/a b",
            "10.1234/a\tb",
            "10.1234/a\u{1}b",
            "10.1234/a@b",
            "10.1234/a:b",
            "10.1234/a\\b",
            "10.1234/../x",
            "10.1234/%2e%2e/x",
            "10.1234/%252e%252e/x",
            "10.1234/a%2fb",
            "javascript:10.1234/x",
            "",
        ];
        assert!(doi_bad.iter().all(|v| resolver(Field::Doi, v).is_none()));
        let arxiv_bad = [
            "https://evil.com/abs/1603.09320",
            "https://arxiv.org.evil.com/abs/1603.09320",
            "https://arxiv.org/abs/1603.09320?x=1",
            "https://arxiv.org/abs/1603.09320/../1603.09321",
            "1603.09320/extra",
            "../1603.09320",
            "1603.09320#f",
        ];
        assert!(arxiv_bad
            .iter()
            .all(|v| resolver(Field::Arxiv, v).is_none()));
    }
}
