use rd_core::{DeskError, Result};
use std::{io::Read, time::Duration};

const URL: &str = "http://127.0.0.1:23119/api/users/0/items/top?format=bibtex&limit=50&sort=dateModified&direction=desc";
const LIMIT: u64 = 4 * 1024 * 1024;

/// Reads only the 50 most recently modified top-level items (no paging) via the official
/// Zotero Local API v3; no auth, cookies, proxies, redirects, files, or database access.
pub fn zotero_bibliography() -> rd_core::Result<Vec<crate::Candidate>> {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .user_agent("ResearchDesk/0.1 (Zotero local import)")
        .build()
        .map_err(|_| {
            DeskError::Unavailable(
                rd_core::tr!(
                    "Could not initialize the Zotero client.",
                    "无法初始化 Zotero 客户端"
                )
                .into(),
            )
        })?;
    let mut response = client
        .get(URL)
        .header("Zotero-API-Version", "3")
        .timeout(Duration::from_secs(5))
        .send()
        .map_err(|error| {
            if error.is_timeout() {
                DeskError::Unavailable(rd_core::tr!("Zotero did not respond in time. Is Zotero running?", "Zotero 未及时响应，请确认 Zotero 正在运行").into())
            } else if error.is_connect() {
                DeskError::Unavailable(rd_core::tr!("Could not connect to Zotero at 127.0.0.1:23119. Open Zotero and try again.", "无法连接到本机 Zotero（127.0.0.1:23119），请打开 Zotero 后重试").into())
            } else {
                DeskError::Unavailable(rd_core::tr!("Could not reach the Zotero local API.", "无法访问 Zotero 本地 API").into())
            }
        })?;
    let status = response.status();
    if status.as_u16() == 403 {
        return Err(DeskError::Unavailable(rd_core::tr!("Zotero local API is disabled (HTTP 403). Enable it in Zotero settings and try again.", "Zotero 本地 API 未启用（HTTP 403），请在 Zotero 设置中启用后重试").into()));
    }
    if !status.is_success() {
        return Err(DeskError::Protocol(
            rd_core::trf!(
                "Zotero local API returned HTTP {status}.",
                "Zotero 本地 API 返回 HTTP {status}"
            )
            .into(),
        ));
    }
    crate::parse_bibtex(&read_body(&mut response)?)
}

fn read_body(response: &mut impl Read) -> Result<String> {
    let mut bytes = Vec::new();
    response
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            DeskError::Protocol(
                rd_core::tr!(
                    "Could not read the Zotero response.",
                    "无法读取 Zotero 响应"
                )
                .into(),
            )
        })?;
    if bytes.len() > LIMIT as usize {
        return Err(DeskError::Protocol(
            rd_core::tr!(
                "Zotero response exceeds the 4 MiB limit.",
                "Zotero 响应超过 4 MiB 限制"
            )
            .into(),
        ));
    }
    String::from_utf8(bytes).map_err(|_| {
        DeskError::Protocol(
            rd_core::tr!(
                "Zotero response is not valid UTF-8.",
                "Zotero 响应不是有效的 UTF-8"
            )
            .into(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hnsw_arxiv_and_publication_entries() {
        let bib = r#"@misc{malkov2016hnsw,
    title = {Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs},
    author = {Malkov, Yu A. and Yashunin, Dmitry A.},
    year = {2016}, eprint = {1603.09320}, archivePrefix = {arXiv}, doi = {10.48550/arXiv.1603.09320}
}
@article{malkov2020hnsw,
    title = {Efficient and Robust Approximate Nearest Neighbor Search Using Hierarchical Navigable Small World Graphs},
    author = {Malkov, Yu A. and Yashunin, Dmitry A.},
    journal = {IEEE Transactions on Pattern Analysis and Machine Intelligence},
    volume = {42}, number = {4}, pages = {824--836}, year = {2020}, doi = {10.1109/TPAMI.2018.2889473}
}"#;
        let items = crate::parse_bibtex(bib).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|c| c
            .title
            .to_ascii_lowercase()
            .contains("hierarchical navigable small world")));
        assert!(items
            .iter()
            .any(|c| c.doi.to_ascii_lowercase().contains("1603.09320")));
        assert!(items.iter().any(|c| c
            .doi
            .to_ascii_lowercase()
            .contains("10.1109/tpami.2018.2889473")));
    }

    #[test]
    fn rejects_malformed_bibtex() {
        assert!(crate::parse_bibtex("this is not BibTeX").is_err());
        assert!(crate::parse_bibtex("@misc{broken, title = {Unclosed").is_err());
    }

    #[test]
    fn rejects_oversized_and_invalid_utf8_responses() {
        let oversized = vec![b'a'; LIMIT as usize + 1];
        assert!(read_body(&mut oversized.as_slice()).is_err());
        let invalid = [0xff_u8];
        assert!(read_body(&mut invalid.as_slice()).is_err());
    }
}
