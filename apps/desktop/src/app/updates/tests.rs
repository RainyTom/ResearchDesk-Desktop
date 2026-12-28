use super::*;
use reqwest::header::{HeaderMap, HeaderValue};

fn tag(value: &str) -> Version {
    Version::from_tag(value).unwrap()
}

#[test]
fn numeric_stable_tags_are_the_only_source_of_release_links() {
    let release = decode_release(br#"{"tag_name":"v1.10.0","draft":false,"prerelease":false,"html_url":"https://elsewhere.invalid/install","assets":[{"browser_download_url":"file:///install"}]}"#);
    let Outcome::Release(version) = release else {
        panic!("valid stable release rejected")
    };
    assert!(version > tag("v1.9.99"));
    assert!(tag("v2.0.0") > version && tag("v1.10.12") > tag("v1.10.9"));
    assert_eq!(
        version.release_url(),
        "https://github.com/RainyTom/ResearchDesk-Desktop/releases/tag/v1.10.0"
    );
    for invalid in [
        "1.2.3",
        "v01.2.3",
        "v1.02.3",
        "v1.2",
        "v1.2.3.4",
        "v1.2.3-rc.1",
        "v1.2.3+tag",
        "v1.2.3/../other",
        "v1.2.3%2Fother",
        "v1.2.3?next=x",
        "v1.2.3#x",
        "v1.2.+3",
        "v1.2.３",
        "v1.2.3\n",
        "v18446744073709551616.0.0",
    ] {
        let json = serde_json::json!({"tag_name":invalid,"draft":false,"prerelease":false});
        assert_eq!(
            decode_release(&serde_json::to_vec(&json).unwrap()),
            Outcome::Invalid,
            "accepted {invalid:?}"
        );
    }
    for body in [
        br#"{"tag_name":"v1.2.3","draft":true,"prerelease":false}"#.as_slice(),
        br#"{"tag_name":"v1.2.3","draft":false,"prerelease":true}"#,
    ] {
        assert_eq!(decode_release(body), Outcome::NotStable);
    }
    assert_eq!(
        decode_release(br#"{"tag_name":"v1.2.3","draft":false}"#),
        Outcome::Invalid
    );
}

#[tokio::test]
async fn latest_request_is_a_fixed_anonymous_get() {
    let request = latest_request().unwrap().build().unwrap();
    assert_eq!(request.method(), &reqwest::Method::GET);
    assert_eq!(
        request.url().as_str(),
        "https://api.github.com/repos/RainyTom/ResearchDesk-Desktop/releases/latest"
    );
    assert!(request.body().is_none());
    assert_eq!(
        request.headers()[reqwest::header::ACCEPT],
        "application/vnd.github+json"
    );
    assert_eq!(
        request.headers()[reqwest::header::USER_AGENT],
        "ResearchDesk-Desktop"
    );
    assert!(
        !request
            .headers()
            .contains_key(reqwest::header::AUTHORIZATION)
    );
    assert!(!request.headers().contains_key(reqwest::header::COOKIE));
}

#[test]
fn missing_release_rate_limit_and_redirect_are_not_version_results() {
    let mut headers = HeaderMap::new();
    assert_eq!(http_outcome(StatusCode::OK, &headers), None);
    assert_eq!(
        http_outcome(StatusCode::NOT_FOUND, &headers),
        Some(Outcome::NotFound)
    );
    assert_eq!(
        http_outcome(StatusCode::TOO_MANY_REQUESTS, &headers),
        Some(Outcome::RateLimited)
    );
    headers.insert(
        reqwest::header::LOCATION,
        HeaderValue::from_static("https://elsewhere.invalid"),
    );
    assert_eq!(
        http_outcome(StatusCode::FOUND, &headers),
        Some(Outcome::Http(302))
    );
    assert_eq!(
        http_outcome(StatusCode::FORBIDDEN, &headers),
        Some(Outcome::Http(403))
    );
    headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
    assert_eq!(
        http_outcome(StatusCode::FORBIDDEN, &headers),
        Some(Outcome::RateLimited)
    );
}

#[test]
fn an_oversized_chunked_response_is_not_buffered_or_parsed() {
    let mut body = vec![b' '; MAX_BODY - 2];
    assert!(append_chunk(&mut body, b"{}"));
    assert!(!append_chunk(&mut body, b"x"));
    assert_eq!(body.len(), MAX_BODY);
}

#[test]
fn daily_checks_survive_restart_without_retrying_a_404_or_overlapping() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut updates = Updates::load(&store);
    let start = 100_000;
    let forbidden = || panic!("unexpected network check");
    updates.advance(Check::Scheduled, start, &store, forbidden);
    assert_eq!(updates.delay(start), None);
    updates.set_daily(true, &store);
    let (send, receive) = oneshot::channel();
    updates.advance(Check::Scheduled, start, &store, || receive);
    updates.advance(Check::Manual, start, &store, forbidden);
    send.send(Outcome::NotFound).unwrap();
    updates.advance(Check::Scheduled, start + 1, &store, forbidden);
    assert_eq!(updates.last_check(), Some(Outcome::NotFound));
    assert_eq!(updates.notification(), None);

    let mut reopened = Updates::load(&store);
    assert_eq!(reopened.delay(start + 86_399), Some(Duration::from_secs(1)));
    reopened.advance(Check::Scheduled, start + 86_399, &store, forbidden);
    let (next, receive) = oneshot::channel();
    reopened.advance(Check::Scheduled, start + 86_400, &store, || receive);
    assert!(reopened.checking());
    // A suspended app can wake with a request still pending, even another day later.
    reopened.advance(Check::Scheduled, start + 2 * 86_400, &store, forbidden);
    assert!(!next.is_closed());
}

#[test]
fn a_clock_rollback_neither_repeats_the_check_nor_postpones_it_indefinitely() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut updates = Updates::load(&store);
    updates.set_daily(true, &store);
    let (send, receive) = oneshot::channel();
    send.send(Outcome::NotFound).unwrap();
    updates.advance(Check::Scheduled, 500_000, &store, || receive);
    updates.advance(Check::Scheduled, 20_000, &store, || {
        panic!("retried on clock rollback")
    });
    let reopened = Updates::load(&store);
    assert_eq!(reopened.delay(20_000), Some(Duration::from_secs(86_400)));
    assert_eq!(reopened.delay(106_400), Some(Duration::ZERO));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "offline GUI proof: cached release and real opt-in/dismiss controls"]
async fn cached_update_can_be_dismissed_outside_settings() -> anyhow::Result<()> {
    use crate::{app::proof::Harness, ui::settings::Page};
    let mut h = Harness::new(false, 1440, 900, false)?;
    let version = Version([INSTALLED.0[0] + 1, 0, 0]);
    // Only the worker reply is a fixture. The normal app loop consumes it;
    // the just-reserved daily slot precludes a remote check in this scene.
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let (send, receive) = oneshot::channel();
    send.send(Outcome::Release(version)).unwrap();
    h.app
        .updates
        .advance(Check::Manual, now, &h.app.cx.store, || receive);
    h.app.open_settings(Some(Page::About));
    h.wait("Latest stable release:")?;
    h.click_exact("Check daily for updates")?;
    h.app.close_settings();
    let notice = format!("ResearchDesk {version} is available");
    h.wait(&notice)?;
    assert!(h.seen_fully("View release on GitHub"));
    h.click_exact("Dismiss this version")?;
    assert!(!h.seen(&notice));
    assert_eq!(Updates::load(&h.app.cx.store).notification(), None);
    Ok(())
}

#[test]
fn opting_out_cancels_pending_delivery_but_allows_an_explicit_retry() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut updates = Updates::load(&store);
    updates.set_daily(true, &store);
    let (old, receive) = oneshot::channel();
    updates.advance(Check::Scheduled, 100, &store, || receive);
    updates.set_daily(false, &store);
    assert!(old.send(Outcome::Release(tag("v7.0.0"))).is_err());
    let mut reopened = Updates::load(&store);
    reopened.advance(Check::Scheduled, 200_000, &store, || {
        panic!("opt-out was lost")
    });
    for outcome in [Outcome::Network, Outcome::Release(tag("v8.0.0"))] {
        let (send, receive) = oneshot::channel();
        reopened.advance(Check::Manual, 200_000, &store, || receive);
        assert!(reopened.checking());
        send.send(outcome).unwrap();
        reopened.advance(Check::Scheduled, 200_000, &store, || {
            panic!("manual check opted in")
        });
        assert_eq!(reopened.last_check(), Some(outcome));
        assert_eq!(reopened.notification(), None);
    }
    assert!(!Updates::load(&store).daily());
}

#[test]
fn dismissing_a_version_survives_reopen_but_notifies_for_the_next_release() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut updates = Updates::load(&store);
    updates.set_daily(true, &store);
    let checked = |updates: &mut Updates, version| {
        let (send, receive) = oneshot::channel();
        updates.advance(Check::Manual, 1_000, &store, || receive);
        send.send(Outcome::Release(version)).unwrap();
        updates.advance(Check::Scheduled, 1_000, &store, || {
            panic!("duplicate check")
        });
    };
    checked(&mut updates, tag("v0.0.0"));
    assert_eq!(
        updates.notification(),
        None,
        "an older release is not an update"
    );
    checked(&mut updates, *INSTALLED);
    if env!("CARGO_PKG_VERSION_PRE").is_empty() {
        assert_eq!(
            updates.notification(),
            None,
            "the installed stable version is not an update"
        );
    }
    let first = tag("v9.1.0");
    checked(&mut updates, first);
    assert_eq!(updates.notification(), Some(first));
    updates.dismiss(first, &store);
    let mut reopened = Updates::load(&store);
    assert_eq!(reopened.notification(), None);
    assert_eq!(
        reopened.last_check(),
        Some(Outcome::Release(first)),
        "manual result remains available in About"
    );
    let second = tag("v9.2.0");
    checked(&mut reopened, second);
    assert_eq!(reopened.notification(), Some(second));
    reopened.dismiss(second, &store);
    checked(&mut reopened, first);
    assert_eq!(
        reopened.notification(),
        None,
        "a previously dismissed tag resurfaced"
    );
}
