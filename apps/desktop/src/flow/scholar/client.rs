//! Fixed-origin HTTP for scholarly providers. Blocking by design: callers run
//! on a background thread, never in egui layout.
//!
//! Credentials travel only in documented headers (OpenAlex
//! `Authorization: Bearer`, Semantic Scholar `x-api-key`, Zotero
//! `Zotero-API-Key` + `Zotero-API-Version: 3`), never in URLs. Errors are
//! translated from the status code alone: response bodies, request URLs and
//! header values are never read into an error, so a provider reply cannot
//! leak a key back into UI text, history or logs. Redirects are refused and
//! bodies are capped, so a credentialed request can never be replayed to a
//! different origin.

use super::{Platform, parse};
use rd_core::{DeskError, Result, tr, trf};
use rd_library::Candidate;
use reqwest::blocking::{Client, Request};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderName, HeaderValue};
use serde_json::Value;
use std::io::Read;
use std::time::Duration;
use url::Url;

/// Hard cap on one provider response body. Search pages are at most 20
/// lightweight records; anything larger is a protocol violation, not data.
const BODY_CAP: usize = 2 * 1024 * 1024;
/// Maximum results one user-confirmed request may return.
pub(super) const MAX_RESULTS: usize = 20;

/// Outcome of a provider validation probe with a candidate or saved key.
pub(super) struct Probe {
    /// True only when the provider exposes a distinct authentication check
    /// and the key passed it. Always false for Semantic Scholar.
    pub verified: bool,
    /// Non-secret display handle when the provider reports one (Zotero).
    pub account: Option<String>,
    /// Non-secret Zotero numeric user ID, when probed.
    pub user_id: Option<String>,
}

/// Build the shared client. HTTPS only, no redirects, no automatic retry,
/// no referer, bounded connect/total timeouts.
pub(super) fn blocking_client() -> Result<Client> {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .https_only(true)
        .user_agent("ResearchDesk/0.1")
        .build()
        .map_err(|_| {
            DeskError::Unavailable(
                tr!(
                    "Cannot initialize the provider connection. Check system TLS settings.",
                    "无法初始化服务连接，请检查系统 TLS 配置"
                )
                .into(),
            )
        })
}

fn endpoint(platform: Platform, path: &str) -> Url {
    // Both halves are compile-time constants; a failure here is a code bug.
    Url::parse(&format!("{}{path}", platform.origin())).expect("fixed provider endpoint")
}

fn header_value(secret: &str) -> Result<HeaderValue> {
    // Sensitive values are redacted from every Debug rendering of the
    // request, so a key can never surface through a panic or log line.
    HeaderValue::from_str(secret)
        .map(|mut value| {
            value.set_sensitive(true);
            value
        })
        .map_err(|_| {
        DeskError::Invalid(
            tr!(
                "The key contains characters that cannot be sent to the provider. Paste it again.",
                "密钥含有无法发送的字符，请重新粘贴"
            )
            .into(),
        )
        })
}

/// Attach the provider's documented credential headers. With no secret this
/// adds nothing (guest mode); Zotero always sends its API version header.
/// Header names are lowercase: `HeaderName::from_static` rejects uppercase,
/// and header names are case-insensitive on the wire.
fn with_secret(
    platform: Platform,
    builder: reqwest::blocking::RequestBuilder,
    secret: Option<&str>,
) -> Result<reqwest::blocking::RequestBuilder> {
    let builder = builder.header(ACCEPT, "application/json");
    let builder = match platform {
        Platform::OpenAlex => match secret {
            Some(key) => builder.header(AUTHORIZATION, header_value(&format!("Bearer {key}"))?),
            None => builder,
        },
        Platform::SemanticScholar => match secret {
            Some(key) => builder.header(HeaderName::from_static("x-api-key"), header_value(key)?),
            None => builder,
        },
        Platform::Zotero => {
            let builder = builder.header(HeaderName::from_static("zotero-api-version"), "3");
            match secret {
                Some(key) => builder.header(
                    HeaderName::from_static("zotero-api-key"),
                    header_value(key)?,
                ),
                None => builder,
            }
        }
    };
    Ok(builder)
}

/// The fixed validation request for `platform` carrying `secret` in headers
/// only. OpenAlex: key-scoped `GET /rate-limit`. Semantic Scholar: a
/// `limit=1` paper search probe (accepted keys are saved but never reported
/// verified; a public 200 proves nothing). Zotero: `GET /keys/current`.
pub(super) fn validate_request(
    client: &Client,
    platform: Platform,
    secret: &str,
) -> Result<Request> {
    let builder = match platform {
        Platform::OpenAlex => with_secret(
            platform,
            client.get(endpoint(platform, "/rate-limit")),
            Some(secret),
        )?,
        Platform::SemanticScholar => {
            let mut url = endpoint(platform, "/graph/v1/paper/search");
            {
                let mut query = url.query_pairs_mut();
                query.append_pair("query", "test");
                query.append_pair("limit", "1");
                query.append_pair("fields", "title");
            }
            with_secret(platform, client.get(url), Some(secret))?
        }
        Platform::Zotero => with_secret(
            platform,
            client.get(endpoint(platform, "/keys/current")),
            Some(secret),
        )?,
    };
    builder.build().map_err(|_| {
        DeskError::Invalid(
            tr!(
                "The key cannot be sent to the provider. Paste it again.",
                "密钥无法发送到服务，请重新粘贴"
            )
            .into(),
        )
    })
}

/// One search request against the fixed origin. `secret: None` is guest mode
/// (OpenAlex / Semantic Scholar only; Zotero callers must supply a key and a
/// numeric user ID, both validated here before any URL is built).
pub(super) fn search_request(
    client: &Client,
    platform: Platform,
    query: &str,
    limit: usize,
    secret: Option<&str>,
    zotero_user_id: Option<&str>,
) -> Result<Request> {
    let limit = limit.min(MAX_RESULTS);
    let builder = match platform {
        Platform::OpenAlex => {
            let mut url = endpoint(platform, "/works");
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("search", query);
                pairs.append_pair("per_page", &limit.to_string());
                pairs.append_pair(
                    "select",
                    "id,doi,display_name,publication_year,authorships,primary_location",
                );
            }
            with_secret(platform, client.get(url), secret)?
        }
        Platform::SemanticScholar => {
            let mut url = endpoint(platform, "/graph/v1/paper/search");
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("query", query);
                pairs.append_pair("limit", &limit.to_string());
                pairs.append_pair("fields", "title,year,venue,authors,externalIds");
            }
            with_secret(platform, client.get(url), secret)?
        }
        Platform::Zotero => {
            let user_id = zotero_user_id
                .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
            let Some(user_id) = user_id else {
                return Err(DeskError::Missing(
                    tr!(
                        "Connect Zotero first so your own library can be searched.",
                        "请先连接 Zotero，才能搜索你自己的文献库"
                    )
                    .into(),
                ));
            };
            let Some(secret) = secret else {
                return Err(DeskError::Missing(
                    tr!(
                        "Connect Zotero first so your own library can be searched.",
                        "请先连接 Zotero，才能搜索你自己的文献库"
                    )
                    .into(),
                ));
            };
            let mut url = endpoint(platform, &format!("/users/{user_id}/items/top"));
            {
                let mut pairs = url.query_pairs_mut();
                pairs.append_pair("q", query);
                pairs.append_pair("limit", &limit.to_string());
                pairs.append_pair("sort", "dateAdded");
                pairs.append_pair("direction", "desc");
            }
            with_secret(platform, client.get(url), Some(secret))?
        }
    };
    builder.build().map_err(|_| {
        DeskError::Invalid(
            tr!(
                "The search request cannot be built. Check the terms and try again.",
                "搜索请求无法建立，请检查检索词后重试"
            )
            .into(),
        )
    })
}

fn network_error(error: &reqwest::Error) -> DeskError {
    // Never format the underlying error: it can embed the request URL.
    if error.is_timeout() {
        DeskError::Unavailable(
            tr!(
                "The provider request timed out. No automatic retry; try again manually.",
                "服务请求超时；不会自动重试，可手动再试"
            )
            .into(),
        )
    } else {
        DeskError::Unavailable(
            tr!(
                "Cannot reach the provider. Check the network, HTTPS certificate and service status.",
                "无法连接服务，请检查网络、HTTPS 证书和服务状态"
            )
            .into(),
        )
    }
}

/// Translate an HTTP status into a safe error. No body is read, so provider
/// error text (which may echo request details) never reaches the UI.
pub(super) fn http_error(status: u16) -> DeskError {
    let message: &str = match status {
        401 => tr!(
            "Authentication failed. The saved key was rejected; reconnect it for this provider.",
            "认证失败：已保存的密钥被拒绝，请重新连接该服务"
        ),
        403 => tr!(
            "Access denied. The key may be inactive or lack permission for this provider.",
            "访问被拒绝：密钥可能未激活或无此服务权限"
        ),
        404 | 405 => tr!(
            "This provider endpoint is unavailable. The service may have changed its API.",
            "该服务接口不可用，服务可能已调整 API"
        ),
        408 | 504 => tr!(
            "The provider timed out. No automatic retry; try again manually.",
            "服务超时；不会自动重试，可手动再试"
        ),
        429 => tr!(
            "Rate limit reached. Wait before retrying manually; no automatic retry was made.",
            "请求受限；不会自动重试，请稍后再手动重试"
        ),
        300..=399 => tr!(
            "The provider tried to redirect the request; it was refused so credentials cannot be replayed elsewhere.",
            "服务试图重定向请求；已拒绝，以防密钥被转发到其他地址"
        ),
        _ => tr!(
            "The provider request failed. Try again later; check the service status first.",
            "服务请求失败；请稍后再试，先检查服务状态"
        ),
    };
    let text = trf!("HTTP {status}: {message}", "HTTP {status}：{message}");
    if matches!(status, 401 | 403) {
        DeskError::Denied(text)
    } else {
        DeskError::Unavailable(text)
    }
}

fn execute(client: &Client, request: Request) -> Result<Value> {
    let response = client.execute(request).map_err(|e| network_error(&e))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(http_error(status));
    }
    let mut bytes = Vec::new();
    response
        .take(u64::try_from(BODY_CAP + 1).unwrap_or(u64::MAX))
        .read_to_end(&mut bytes)
        .map_err(|_| {
            DeskError::Unavailable(
                tr!(
                    "Reading the provider response failed. Try again manually.",
                    "读取服务响应失败，请手动再试"
                )
                .into(),
            )
        })?;
    if bytes.len() > BODY_CAP {
        return Err(DeskError::Protocol(
            tr!(
                "The provider response is too large and was discarded.",
                "服务响应过大，已丢弃"
            )
            .into(),
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        DeskError::Protocol(
            tr!(
                "The provider response could not be read as its documented JSON.",
                "服务响应不符合其文档约定的 JSON 格式"
            )
            .into(),
        )
    })
}

fn protocol(english: &str, chinese: &str) -> DeskError {
    DeskError::Protocol(tr!(english, chinese).into())
}

/// Validate `secret` against the provider's fixed test endpoint. The secret
/// is NOT persisted here; the caller commits it only after this returns `Ok`.
pub(super) fn validate(client: &Client, platform: Platform, secret: &str) -> Result<Probe> {
    let value = execute(client, validate_request(client, platform, secret)?)?;
    match platform {
        Platform::OpenAlex => {
            // /rate-limit is scoped to the presented key and reports its
            // budget object; a bare public 200 without it proves nothing.
            if value.get("rate_limit").is_some_and(Value::is_object) {
                Ok(Probe {
                    verified: true,
                    account: None,
                    user_id: None,
                })
            } else {
                Err(protocol(
                    "The OpenAlex response did not confirm the key. It was not saved.",
                    "OpenAlex 响应未确认该密钥，未予保存",
                ))
            }
        }
        Platform::SemanticScholar => {
            // No distinct validation exists: a 200 here also succeeds for
            // guests, so acceptance only means the key was not rejected.
            if value.get("data").is_some_and(Value::is_array) {
                Ok(Probe {
                    verified: false,
                    account: None,
                    user_id: None,
                })
            } else {
                Err(protocol(
                    "The Semantic Scholar response was not understood. The key was not saved.",
                    "Semantic Scholar 响应无法核对，未保存密钥",
                ))
            }
        }
        Platform::Zotero => {
            let Some((user_id, username, library)) = parse::parse_zotero_key(&value) else {
                return Err(protocol(
                    "The Zotero response did not identify the account. The key was not saved.",
                    "Zotero 响应未确认账户，未保存密钥",
                ));
            };
            if !library {
                return Err(DeskError::Denied(
                    tr!(
                        "This Zotero key does not grant library access. Create a key with library read access, or do not save it.",
                        "此 Zotero 密钥未授予文献库读取权限；请创建具备读取权限的密钥，或不要保存"
                    )
                    .into(),
                ));
            }
            Ok(Probe {
                verified: true,
                account: username.or_else(|| Some(user_id.clone())),
                user_id: Some(user_id),
            })
        }
    }
}

/// Run one explicit search. `secret: None` is guest mode and is rejected by
/// the caller for Zotero before this point.
pub(super) fn search(
    client: &Client,
    platform: Platform,
    query: &str,
    limit: usize,
    secret: Option<&str>,
    zotero_user_id: Option<&str>,
) -> Result<Vec<Candidate>> {
    let value = execute(
        client,
        search_request(client, platform, query, limit, secret, zotero_user_id)?,
    )?;
    let mut found = match platform {
        Platform::OpenAlex => parse::parse_openalex(&value),
        Platform::SemanticScholar => parse::parse_semantic_scholar(&value),
        Platform::Zotero => parse::parse_zotero_items(&value),
    };
    found.truncate(limit.min(MAX_RESULTS));
    Ok(found)
}
