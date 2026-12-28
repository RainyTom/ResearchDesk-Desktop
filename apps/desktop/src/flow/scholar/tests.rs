//! Offline protocol tests: fixed provider samples, request-builder shape
//! (credentials never in URLs), error translation without body leakage, and
//! account state transitions against a throwaway store. No network, no real
//! keys. The single live probe at the bottom is `#[ignore]`d and additionally
//! gated on `RD_SCHOLAR_PUBLIC=1`; only the parent runs it.

use super::{Accounts, Platform, client, parse};
use rd_core::DeskError;
use rd_store::Store;
use serde_json::json;
use tokio_util::sync::CancellationToken;

const SECRET: &str = "sk-test-SECRET-value-1234567890";

fn fresh_accounts() -> (tempfile::TempDir, Accounts) {
    let temp = tempfile::Builder::new()
        .prefix("rd-s74-scholar-")
        .tempdir()
        .expect("tempdir");
    let store = Store::open(temp.path()).expect("store");
    (temp, Accounts::new(&store))
}

fn header(request: &reqwest::blocking::Request, name: &str) -> Option<String> {
    request
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned)
}

#[test]
fn platform_metadata_is_fixed_and_official() {
    assert_eq!(Platform::ALL.len(), 3);
    let expected = [
        (
            Platform::OpenAlex,
            "OpenAlex",
            "api.openalex.org",
            "https://openalex.org/settings/api",
        ),
        (
            Platform::SemanticScholar,
            "Semantic Scholar",
            "api.semanticscholar.org",
            "https://www.semanticscholar.org/product/api#api-key-form",
        ),
        (
            Platform::Zotero,
            "Zotero",
            "api.zotero.org",
            "https://www.zotero.org/settings/keys",
        ),
    ];
    for (platform, name, host, account_url) in expected {
        assert_eq!(platform.name(), name);
        assert_eq!(platform.host(), host);
        assert_eq!(platform.account_url(), account_url);
        assert!(platform.account_url().starts_with("https://"));
        assert!(!platform.host().contains('/'));
        assert!(!platform.host().contains(':'));
    }
}

#[test]
fn openalex_validate_request_uses_header_never_url() {
    let client = client::blocking_client().unwrap();
    let request = client::validate_request(&client, Platform::OpenAlex, SECRET).unwrap();
    let url = request.url().to_string();
    assert_eq!(request.url().host_str(), Some("api.openalex.org"));
    assert_eq!(request.url().path(), "/rate-limit");
    assert!(!url.contains("api_key"), "key leaked into URL: {url}");
    assert!(!url.contains(SECRET));
    let bearer = format!("Bearer {SECRET}");
    assert_eq!(
        header(&request, "authorization").as_deref(),
        Some(bearer.as_str())
    );
    assert!(
        request
            .headers()
            .get("authorization")
            .is_some_and(|value| value.is_sensitive()),
        "credential header values must be sensitive so Debug redacts them"
    );
}

#[test]
fn semantic_scholar_validate_request_uses_x_api_key_header() {
    let client = client::blocking_client().unwrap();
    let request = client::validate_request(&client, Platform::SemanticScholar, SECRET).unwrap();
    let url = request.url().to_string();
    assert_eq!(request.url().host_str(), Some("api.semanticscholar.org"));
    assert_eq!(request.url().path(), "/graph/v1/paper/search");
    assert!(!url.contains(SECRET));
    assert_eq!(header(&request, "x-api-key").as_deref(), Some(SECRET));
    assert!(
        request
            .headers()
            .get("x-api-key")
            .is_some_and(|value| value.is_sensitive())
    );
}

#[test]
fn zotero_validate_request_sends_key_and_version_headers() {
    let client = client::blocking_client().unwrap();
    let request = client::validate_request(&client, Platform::Zotero, SECRET).unwrap();
    let url = request.url().to_string();
    assert_eq!(request.url().host_str(), Some("api.zotero.org"));
    assert_eq!(request.url().path(), "/keys/current");
    assert!(!url.contains(SECRET));
    assert_eq!(header(&request, "zotero-api-key").as_deref(), Some(SECRET));
    assert_eq!(header(&request, "zotero-api-version").as_deref(), Some("3"));
    assert!(
        request
            .headers()
            .get("zotero-api-key")
            .is_some_and(|value| value.is_sensitive())
    );
}

#[test]
fn openalex_search_request_is_guest_by_default_and_caps_limit() {
    let client = client::blocking_client().unwrap();
    let guest = client::search_request(&client, Platform::OpenAlex, "HNSW 图索引", 100, None, None)
        .unwrap();
    let url = guest.url();
    assert_eq!(url.path(), "/works");
    assert_eq!(
        header(&guest, "authorization"),
        None,
        "guest must not send credentials"
    );
    let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(
        pairs.get("per_page").map(String::as_str),
        Some("20"),
        "limit capped at 20"
    );
    assert!(pairs.get("search").is_some());
    assert!(
        pairs
            .get("select")
            .is_some_and(|s| s.contains("display_name"))
    );

    let keyed =
        client::search_request(&client, Platform::OpenAlex, "HNSW", 5, Some(SECRET), None).unwrap();
    assert!(!keyed.url().to_string().contains(SECRET));
    let bearer = format!("Bearer {SECRET}");
    assert_eq!(
        header(&keyed, "authorization").as_deref(),
        Some(bearer.as_str())
    );
}

#[test]
fn semantic_scholar_search_request_fields_and_guest() {
    let client = client::blocking_client().unwrap();
    let guest =
        client::search_request(&client, Platform::SemanticScholar, "diskann", 3, None, None)
            .unwrap();
    assert_eq!(header(&guest, "x-api-key"), None);
    let pairs: std::collections::HashMap<_, _> = guest.url().query_pairs().into_owned().collect();
    assert_eq!(pairs.get("limit").map(String::as_str), Some("3"));
    assert_eq!(
        pairs.get("fields").map(String::as_str),
        Some("title,year,venue,authors,externalIds")
    );
    let keyed = client::search_request(
        &client,
        Platform::SemanticScholar,
        "diskann",
        3,
        Some(SECRET),
        None,
    )
    .unwrap();
    assert!(!keyed.url().to_string().contains(SECRET));
    assert_eq!(header(&keyed, "x-api-key").as_deref(), Some(SECRET));
}

#[test]
fn zotero_search_request_scopes_to_owned_top_items() {
    let client = client::blocking_client().unwrap();
    let request = client::search_request(
        &client,
        Platform::Zotero,
        "hnsw",
        7,
        Some(SECRET),
        Some("12345"),
    )
    .unwrap();
    assert_eq!(request.url().path(), "/users/12345/items/top");
    assert!(!request.url().to_string().contains(SECRET));
    let pairs: std::collections::HashMap<_, _> = request.url().query_pairs().into_owned().collect();
    assert_eq!(pairs.get("q").map(String::as_str), Some("hnsw"));
    assert_eq!(pairs.get("limit").map(String::as_str), Some("7"));

    // No key, no user ID, or a non-numeric user ID: refused before any URL.
    for (secret, user_id) in [
        (None, Some("12345")),
        (Some(SECRET), None),
        (Some(SECRET), Some("../9")),
    ] {
        let refused = client::search_request(&client, Platform::Zotero, "hnsw", 7, secret, user_id);
        assert!(
            matches!(refused, Err(DeskError::Missing(_))),
            "zotero search without full identity must refuse"
        );
    }
}

#[test]
fn http_errors_never_carry_provider_body_or_secret() {
    let denied = client::http_error(401);
    assert!(matches!(denied, DeskError::Denied(_)));
    let text = denied.to_string();
    assert!(text.contains("401"));
    assert!(!text.contains(SECRET));

    let forbidden = client::http_error(403);
    assert!(matches!(forbidden, DeskError::Denied(_)));

    let limited = client::http_error(429);
    assert!(matches!(limited, DeskError::Unavailable(_)));
    assert!(limited.to_string().contains("429"));

    assert!(matches!(client::http_error(302), DeskError::Unavailable(_)));
    assert!(matches!(client::http_error(500), DeskError::Unavailable(_)));
    assert!(matches!(client::http_error(503), DeskError::Unavailable(_)));
}

#[test]
fn parses_openalex_sample_without_fabricating() {
    let value = json!({
        "results": [
            {
                "id": "https://openalex.org/W123",
                "doi": "https://doi.org/10.48550/arXiv.1603.09320",
                "display_name": "Efficient and robust approximate nearest neighbor search with HNSW",
                "publication_year": 2016,
                "authorships": [
                    { "author": { "display_name": "Yu A. Malkov" } },
                    { "author": { "display_name": "Dmitry A. Yashunin" } },
                    { "author": {} }
                ],
                "primary_location": { "source": { "display_name": "arXiv" } }
            },
            {
                "id": "https://openalex.org/W124",
                "doi": null,
                "display_name": "No identifiers",
                "publication_year": null,
                "authorships": [],
                "primary_location": null
            },
            { "id": "https://openalex.org/W125", "display_name": "  " }
        ]
    });
    let found = parse::parse_openalex(&value);
    assert_eq!(found.len(), 2, "title-less items are skipped");
    let first = &found[0];
    assert!(first.title.contains("HNSW"));
    assert_eq!(first.doi, "10.48550/arxiv.1603.09320");
    assert_eq!(first.arxiv, "1603.09320");
    assert_eq!(first.year, "2016");
    assert_eq!(first.authors, "Yu A. Malkov, Dmitry A. Yashunin");
    assert_eq!(first.venue, "arXiv");
    assert!(first.sha.is_none());
    let second = &found[1];
    assert_eq!(second.doi, "");
    assert_eq!(second.arxiv, "");
    assert_eq!(second.year, "");
    assert_eq!(second.venue, "");
}

#[test]
fn parses_semantic_scholar_sample() {
    let value = json!({
        "total": 1, "offset": 0,
        "data": [{
            "paperId": "abc123",
            "title": "DiskANN: Fast Accurate Billion-point Nearest Neighbor Search on Matching Data",
            "year": "2020",
            "venue": "NeurIPS",
            "authors": [
                { "authorId": "1", "name": "Suhas Jayaram Subramanya" },
                { "authorId": "2", "name": "" }
            ],
            "externalIds": { "DOI": "10.48550/arXiv.1909.00214", "ArXiv": "1909.00214" }
        }, {
            "paperId": "def456", "title": "Numeric Year Entry", "year": 2021,
            "venue": null, "authors": [], "externalIds": {}
        }]
    });
    let found = parse::parse_semantic_scholar(&value);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].authors, "Suhas Jayaram Subramanya");
    assert_eq!(found[0].venue, "NeurIPS");
    assert_eq!(found[0].year, "2020");
    assert_eq!(found[0].doi, "10.48550/arxiv.1909.00214");
    assert_eq!(found[0].arxiv, "1909.00214");
    assert_eq!(found[1].year, "2021");
    assert_eq!(found[1].venue, "");
    assert!(found[1].sha.is_none());
}

#[test]
fn parses_zotero_key_and_items_scoped() {
    let key = json!({
        "userID": 12345,
        "username": "Z User",
        "access": { "user": { "library": true, "files": true, "notes": true, "write": true } }
    });
    assert_eq!(
        parse::parse_zotero_key(&key),
        Some(("12345".to_owned(), Some("Z User".to_owned()), true))
    );
    let denied = json!({ "userID": 12345, "username": "Z User", "access": { "user": { "library": false } } });
    assert_eq!(
        parse::parse_zotero_key(&denied).map(|(_, _, library)| library),
        Some(false)
    );
    assert_eq!(parse::parse_zotero_key(&json!({ "userID": null })), None);

    let items = json!([
        {
            "key": "ABCD",
            "data": {
                "itemType": "journalArticle",
                "title": "Efficient and robust approximate nearest neighbor search with HNSW",
                "creators": [
                    { "creatorType": "author", "firstName": "Yu A.", "lastName": "Malkov" },
                    { "creatorType": "author", "name": "Dmitry A. Yashunin" },
                    { "creatorType": "editor", "firstName": "Ignored", "lastName": "Editor" }
                ],
                "date": "2016-03-01",
                "publicationTitle": "arXiv",
                "DOI": "10.48550/arXiv.1603.09320"
            }
        },
        { "key": "FILE", "data": { "itemType": "attachment", "title": "hnsw.pdf" } },
        { "key": "NOTE", "data": { "itemType": "note", "title": "a note" } },
        {
            "key": "CONF",
            "data": {
                "itemType": "conferencePaper",
                "title": "DiskANN",
                "creators": [{ "creatorType": "contributor", "name": "Suhas Jayaram Subramanya" }],
                "date": "March 2020",
                "proceedingsTitle": "NeurIPS"
            }
        }
    ]);
    let found = parse::parse_zotero_items(&items);
    assert_eq!(found.len(), 2, "attachments and notes never surface");
    assert_eq!(found[0].authors, "Yu A. Malkov, Dmitry A. Yashunin");
    assert_eq!(found[0].year, "2016");
    assert_eq!(found[0].venue, "arXiv");
    assert_eq!(found[0].doi, "10.48550/arxiv.1603.09320");
    assert_eq!(found[1].year, "2020");
    assert_eq!(
        found[1].authors, "Suhas Jayaram Subramanya",
        "non-author fallback keeps names"
    );
}

#[test]
fn fresh_accounts_default_local_only_and_disconnected() {
    let (_temp, accounts) = fresh_accounts();
    assert!(
        accounts.local_only(),
        "fresh profile must default to local-only"
    );
    for platform in Platform::ALL {
        let status = accounts.status(platform);
        assert!(
            !status.connected,
            "{} must not start connected",
            platform.name()
        );
        assert!(!status.verified);
        assert!(!status.session_only);
        assert_eq!(status.account, None);
    }
}

#[test]
fn local_only_persists_and_bumps_revision_once_per_change() {
    let (temp, accounts) = fresh_accounts();
    let before = accounts.revision();
    accounts.set_local_only(true).unwrap();
    assert_eq!(accounts.revision(), before, "unchanged value must not bump");
    accounts.set_local_only(false).unwrap();
    assert!(!accounts.local_only());
    assert_eq!(accounts.revision(), before + 1);

    // Reopen the same directory only after the first handle is gone: one data
    // directory has one process lease, exactly as in the real app.
    drop(accounts);
    let store = Store::open(temp.path()).unwrap();
    let reopened = Accounts::new(&store);
    assert!(
        !reopened.local_only(),
        "consent must persist in the profile record across reopen"
    );
    reopened.set_local_only(true).unwrap();
    assert!(Accounts::new(&store).local_only());
}

#[test]
fn local_only_blocks_search_without_network() {
    let (_temp, accounts) = fresh_accounts();
    let result = accounts.search(Platform::OpenAlex, "HNSW", 5, &CancellationToken::new());
    assert!(
        matches!(result, Err(DeskError::Denied(_))),
        "got {result:?}"
    );
    let result = accounts.test(Platform::OpenAlex);
    assert!(
        matches!(result, Err(DeskError::Denied(_))),
        "got {result:?}"
    );
}

#[test]
fn invalid_search_inputs_fail_before_any_request() {
    let (_temp, accounts) = fresh_accounts();
    // Default local-only would also refuse, but input validation comes first.
    let empty = accounts.search(Platform::OpenAlex, "  ", 5, &CancellationToken::new());
    assert!(matches!(empty, Err(DeskError::Invalid(_))), "got {empty:?}");
    let zero = accounts.search(Platform::OpenAlex, "HNSW", 0, &CancellationToken::new());
    assert!(matches!(zero, Err(DeskError::Invalid(_))), "got {zero:?}");
}

#[test]
fn connect_rejects_malformed_secrets_before_network() {
    let (_temp, accounts) = fresh_accounts();
    accounts.set_local_only(false).unwrap();
    for bad in ["", "   ", "has space", "line\nbreak"] {
        let result = accounts.connect(Platform::OpenAlex, bad.to_owned());
        assert!(
            matches!(result, Err(DeskError::Invalid(_))),
            "secret {bad:?} must be refused pre-network, got {result:?}"
        );
        assert!(!accounts.status(Platform::OpenAlex).connected);
    }
}

#[test]
fn test_without_saved_key_is_missing_never_guest_verified() {
    let (_temp, accounts) = fresh_accounts();
    accounts.set_local_only(false).unwrap();
    let revision = accounts.revision();
    for platform in Platform::ALL {
        let result = accounts.test(platform);
        assert!(
            matches!(result, Err(DeskError::Missing(_))),
            "{} test without key must be Missing, got {result:?}",
            platform.name()
        );
        let status = accounts.status(platform);
        assert!(!status.connected && !status.verified);
    }
    assert_eq!(
        accounts.revision(),
        revision,
        "test() is a probe and must never bump revision, even on failure"
    );
}

#[test]
fn zotero_search_without_connection_is_missing() {
    let (_temp, accounts) = fresh_accounts();
    accounts.set_local_only(false).unwrap();
    let result = accounts.search(Platform::Zotero, "hnsw", 5, &CancellationToken::new());
    assert!(
        matches!(result, Err(DeskError::Missing(_))),
        "got {result:?}"
    );
}

#[test]
fn cancelled_token_stops_search_before_network() {
    let (_temp, accounts) = fresh_accounts();
    accounts.set_local_only(false).unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let result = accounts.search(Platform::OpenAlex, "HNSW", 5, &token);
    assert!(
        matches!(result, Err(DeskError::Cancelled)),
        "got {result:?}"
    );
}

#[test]
fn disconnect_clears_state_and_bumps_revision() {
    let (_temp, accounts) = fresh_accounts();
    let before = accounts.revision();
    let result = accounts.disconnect(Platform::Zotero);
    // Deleting a nonexistent credential is Ok where the OS store answers;
    // where it cannot, removal is reported yet local state is still cleared.
    assert!(
        matches!(result, Ok(()) | Err(DeskError::Unavailable(_))),
        "got {result:?}"
    );
    let status = accounts.status(Platform::Zotero);
    assert!(!status.connected && !status.verified && !status.session_only);
    assert_eq!(status.account, None);
    assert_eq!(accounts.revision(), before + 1);
}

/// Opt-in live guest probe (parent-run only): public OpenAlex query "HNSW"
/// with no key. Requires `--ignored` and `RD_SCHOLAR_PUBLIC=1`. Asserts the
/// guest path parses real metadata and reports no account anywhere.
#[test]
#[ignore = "live guest OpenAlex probe; run with RD_SCHOLAR_PUBLIC=1"]
fn public_guest_openalex_hnsw_metadata_only() {
    if std::env::var("RD_SCHOLAR_PUBLIC").as_deref() != Ok("1") {
        return;
    }
    let (_temp, accounts) = fresh_accounts();
    accounts.set_local_only(false).unwrap();
    let found = accounts
        .search(Platform::OpenAlex, "HNSW", 5, &CancellationToken::new())
        .expect("guest OpenAlex search");
    assert!(!found.is_empty(), "guest search returned no works");
    assert!(
        found
            .iter()
            .any(|c| c.title.to_ascii_lowercase().contains("hnsw")),
        "expected an HNSW work in guest results: {found:?}"
    );
    assert!(
        found.iter().all(|c| c.sha.is_none()),
        "guest candidates carry no PDF digest"
    );
    let status = accounts.status(Platform::OpenAlex);
    assert!(!status.connected, "a guest 200 is not a configured account");
    assert!(!status.verified, "a guest 200 must never read as verified");
    assert_eq!(status.account, None);
}
