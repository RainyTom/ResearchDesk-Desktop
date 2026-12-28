//! Evidence proof scenes over the public 32-paper fixture.
//!
//! Entry is the product's own route: the rail's Evidence Search row calls
//! `begin_evidence_search` and then emits `Intent::LibraryCenter`, so the
//! scenes do exactly that on the shared harness app instead of driving the
//! toolbar by hand. Assertions read paint text and app state produced by
//! the real Workbench; the review draft and the paper trail are local and
//! unsent, and no scene clicks anything that would reach a network, a
//! native picker, or a model.

use super::*;

/// Search phrase for the ranked pass. The public library is a graph-index
/// collection, so this must match a non-trivial slice of its 32 papers.
const GRAPH_QUERY: &str = "graph";

/// Title fragments of papers shipped with the public fixture (HNSW, NSG,
/// ACORN, SPANN, DiskANN, Faiss). Used only to pick a visible hit row the
/// way a user would: by the text actually painted.
const HIT_NEEDLES: [&str; 7] = [
    "acorn",
    "hierarchical navigable",
    "spann",
    "diskann",
    "billion-scale similarity",
    "nsg",
    "faiss",
];

/// First few visible labels, for failure diagnostics only (no paths).
fn short_labels(h: &Harness) -> String {
    h.labels()
        .iter()
        .take(12)
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The matched-count receipt currently painted in the evidence bar, as
/// `(count, receipt text)`. The bar paints `0 papers match` while a search
/// is pending, so a parse alone proves nothing about settled results.
fn matched_receipt(h: &Harness) -> Option<(usize, String)> {
    let label = h
        .labels()
        .into_iter()
        .find(|label| label.contains("papers match") || label.contains("paper matches"))?;
    let count = label
        .split_whitespace()
        .next()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    Some((count, label))
}

/// Poll frames until the search is fully settled, not merely painted
/// once: a nonzero receipt in `1..=32` for the public fixture, no
/// pending "Searching…" state, the host still carrying 32 papers, and
/// the exact receipt text unchanged for a continuous 1.2s interval.
/// Background page indexing can move the match count (observed 9 → 10)
/// while it runs; any change resets the interval, so a click never
/// lands on a still-indexing, possibly disabled, surface. A persisted
/// zero (or a receipt that never settles) is a hard failure with the
/// painted button/state text reported, never a pass.
fn wait_settled_receipt(h: &mut Harness) -> anyhow::Result<usize> {
    use std::time::{Duration, Instant};
    const SETTLE_FOR: Duration = Duration::from_millis(1200);
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut last: Option<(usize, String)> = None;
    let mut stable_since: Option<Instant> = None;
    loop {
        h.settle();
        let current = matched_receipt(&h);
        let searching = h.seen("Searching");
        let settled_now = current.as_ref().is_some_and(|(count, text)| {
            (1..=32).contains(count)
                && !searching
                && h.app.cx.papers.len() == 32
                && last.as_ref().is_some_and(|(prev_count, prev_text)| {
                    *prev_count == *count && prev_text == text
                })
        });
        match (&current, settled_now) {
            (Some((count, text)), true) => {
                let since = *stable_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= SETTLE_FOR {
                    return Ok(*count);
                }
                let _ = text;
            }
            (Some((count, text)), false) => {
                stable_since = None;
                // A first nonzero paint starts continuity only once the
                // same text is seen again; record it as the baseline.
                if (1..=32).contains(count) && !searching && h.app.cx.papers.len() == 32 {
                    last = Some((*count, text.clone()));
                } else {
                    last = current.clone();
                }
            }
            (None, _) => {
                stable_since = None;
                last = None;
            }
        }
        if Instant::now() >= deadline {
            let _ = h.save("evidence-zero-receipt");
            anyhow::bail!(
                "no settled nonzero receipt within 30s: last receipt {:?}, searching={}, \
                 build_review_visible={}, papers={}, labels: {}",
                last.as_ref().map(|(_, text)| text.as_str()),
                searching,
                h.seen("Build review"),
                h.app.cx.papers.len(),
                short_labels(&h)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait for the bound public catalog to actually load, on real product
/// state rather than painted chrome (the inspector holding the visible
/// loaded signal can be closed or hidden at any width): the library
/// panel reports its catalog ready and the host Desk carries exactly
/// the fixture's 32 papers.
pub(super) fn wait_loaded_catalog(h: &mut Harness) -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        h.settle();
        let ready = h.app.panels.library.catalog_ready();
        let papers = h.app.cx.papers.len();
        if ready && papers == 32 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "public catalog did not load within 30s: catalog_ready={ready}, \
                 cx.papers.len()={papers} (expected 32); labels: {}",
                short_labels(&h)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Enter Evidence Search for `graph` through the same call the rail
/// entry makes, then opt in to Reranked explicitly. Hybrid is the
/// default surface, so this first proves the Hybrid bar is showing
/// (captured at this width even if a later assertion stops here), then
/// clicks the real Reranked control; the settled nonzero receipt below
/// proves that clicked path ran over the loaded catalog.
fn open_graph_evidence(h: &mut Harness, early_label: &str) -> anyhow::Result<()> {
    h.settle();
    // Early actual frame, captured before any interaction and before
    // any gate that could stop travel, so a later assertion failure
    // still has the real first render at this width to inspect.
    h.save(early_label)?;
    wait_loaded_catalog(h)?;
    if !h
        .app
        .panels
        .library
        .begin_evidence_search(&mut h.app.cx, Some(GRAPH_QUERY.into()), None)
    {
        anyhow::bail!(
            "begin_evidence_search refused the switch on a fresh library panel; labels: {}",
            short_labels(&h)
        );
    }
    h.app.cx.emit(crate::desk::Intent::LibraryCenter);
    h.settle();
    // Default surface first: the Hybrid evidence bar must be showing
    // (mode choices plus the review action) before any Reranked opt-in.
    h.wait("Hybrid")?;
    anyhow::ensure!(
        h.seen_exact("Hybrid") && h.seen_exact("Build review"),
        "Hybrid evidence surface is missing its exact mode/review controls; labels: {}",
        short_labels(&h)
    );
    h.save(&format!("{early_label}-hybrid"))?;
    // Explicit opt-in to the Reranked path via its painted control;
    // never assumed from the default.
    h.click_exact("Reranked")?;
    h.settle();
    wait_settled_receipt(h)?;
    Ok(())
}

/// Click the first visible hit row whose painted title fragment names a
/// public-fixture paper, and return the exact label that was clicked.
fn click_first_hit(h: &mut Harness) -> anyhow::Result<String> {
    let labels = h.labels();
    for needle in HIT_NEEDLES {
        if let Some(label) = labels
            .iter()
            .find(|label| label.to_lowercase().contains(needle))
        {
            let label = label.clone();
            h.click_exact(&label)?;
            return Ok(label);
        }
    }
    anyhow::bail!(
        "no known public hit row visible to inspect; labels: {}",
        short_labels(&h)
    );
}

/// Build the review draft from the current hits and verify activation
/// by the draft itself, never by a status receipt: the compact status
/// bar can elide the long "Review draft ready…" line, so instead the
/// comparative-review prompt must sit in the editable composer and the
/// sourced attachments must be active ("Attached" scope, or a carried
/// paper named in the draft). A diagnostic frame is saved immediately
/// after the click, before any assertion, at every width. The draft is
/// never sent: no send control is clicked, and the prompt staying
/// composed (not a completed reply) is the unsent proof.
fn build_review(h: &mut Harness, diag_label: &str) -> anyhow::Result<()> {
    h.click_exact("Build review")?;
    h.save(diag_label)?;
    h.settle();
    let prompt = h.seen("comparative review");
    let attached = h.seen_exact("Attached")
        || h.labels().iter().any(|label| {
            let label = label.to_lowercase();
            HIT_NEEDLES.iter().any(|needle| label.contains(needle))
        });
    anyhow::ensure!(
        prompt && attached,
        "review draft not active in composer (prompt={prompt}, attached={attached}); labels: {}",
        short_labels(&h)
    );
    Ok(())
}

/// Wide light pass: Reranked `graph` over the real public library, inspect
/// a hit row in the inspector, then build (but never send) the review
/// draft from those hits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn evidence_graph_reranked_inspect_and_build_review() -> anyhow::Result<()> {
    let mut h = Harness::new(true, 1440, 900, false)?;
    open_graph_evidence(&mut h, "evidence-early-wide")?;
    h.save("evidence-graph-reranked")?;
    let picked = click_first_hit(&mut h)?;
    h.settle();
    anyhow::ensure!(
        h.seen(&picked),
        "inspecting {picked:?} left the Papers surface; labels: {}",
        short_labels(&h)
    );
    h.save("evidence-graph-inspect")?;
    build_review(&mut h, "evidence-review-click-wide")?;
    h.save("evidence-review-draft")?;
    Ok(())
}

/// Dark compact pass: the same ranked search and draft at a 720px window,
/// where the evidence bar wraps and the chat becomes a sheet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn evidence_dark_compact_720_panel() -> anyhow::Result<()> {
    let mut h = Harness::new(true, 720, 480, true)?;
    open_graph_evidence(&mut h, "evidence-early-narrow")?;
    h.save("evidence-dark-compact-720")?;
    build_review(&mut h, "evidence-compact-build-review-click")?;
    h.save("evidence-dark-compact-720-draft")?;
    Ok(())
}

/// Settings > Data providers in its default, never-logged-in state: the
/// page opens on Providers, every platform reports that no key is saved,
/// and nothing claims a verified connection. No connect/test control is
/// clicked, so nothing leaves the device.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn evidence_providers_default_no_login() -> anyhow::Result<()> {
    let mut h = Harness::new(true, 1440, 900, false)?;
    h.settle();
    h.app
        .open_settings(Some(crate::ui::settings::Page::Providers));
    h.settle();
    h.wait("Data providers")?;
    anyhow::ensure!(
        h.app.settings.page() == crate::ui::settings::Page::Providers,
        "settings did not land on the Providers page"
    );
    anyhow::ensure!(h.app.settings_open, "settings overlay is not open");
    anyhow::ensure!(
        h.seen("No key saved"),
        "default provider state is not the no-key state; labels: {}",
        short_labels(&h)
    );
    anyhow::ensure!(
        !h.seen("Connected and verified"),
        "a fresh public profile must not claim a verified provider connection"
    );
    h.save("evidence-providers-default")?;
    Ok(())
}

/// The public NSG bibliography contains HNSW on page 13. Following the page
/// chip must open that citing version, not page 13 of the focused HNSW PDF.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "offscreen citation navigation (RD_PUBLIC_REVIEW, RD_UI_PROOF)"]
async fn paper_universe_directions_open_the_citing_pdf() -> anyhow::Result<()> {
    use crate::desk::Intent;
    use crate::tabs::Target;
    use crate::ui::shell::Section;

    let mut h = Harness::new(true, 1600, 960, false)?;
    wait_loaded_catalog(&mut h)?;
    let nsg = h
        .app
        .cx
        .papers
        .iter()
        .find(|p| {
            p.title
                .to_lowercase()
                .contains("navigating spreading-out graph")
                && p.pdf.is_some()
        })
        .and_then(|p| p.sha)
        .ok_or_else(|| anyhow::anyhow!("NSG PDF missing"))?;
    h.app.cx.emit(Intent::Navigate(Section::Library));
    h.wait("Paper universe")?;
    h.click_exact("Paper universe")?;
    h.wait("HNSW")?;
    h.frame(vec![egui::Event::PointerGone]);
    h.save("paper-universe")?;
    h.click("Find a paper, author or tag")?;
    h.input("Hierarchical Navigable");
    h.wait("1 of 1")?;
    h.click_exact("1 of 1")?;
    h.frame(vec![egui::Event::PointerGone]);
    h.save("paper-universe-focus")?;
    h.click_exact("Review branches")?;
    h.wait("Paper trail")?;
    h.save("paper-universe-review")?;
    h.wait("Citations")?;
    h.click_exact("Citations")?;
    h.wait("Cited by")?;
    h.wait("PDF · p. 13")?;
    h.frame(vec![egui::Event::PointerGone]);
    h.save("citations-hnsw")?;
    let left = h.find_point("References")?;
    let right = h.find_point("Cited by")?;
    anyhow::ensure!(
        left.x < right.x && h.find_point("NSG")?.x > (left.x + right.x) * 0.5,
        "NSG must appear in the incoming column"
    );
    h.click_exact("NSG")?;
    h.wait("Previous paper")?;
    h.click_exact("Previous paper")?;
    h.wait("PDF · p. 13")?;
    h.resize(720, 600);
    h.frame(vec![egui::Event::PointerGone]);
    h.save("citations-narrow")?;
    anyhow::ensure!(
        h.seen_fully("HNSW"),
        "lost selected paper after following a neighbor"
    );
    h.resize(1600, 960);
    h.wait("PDF · p. 13")?;
    h.click_exact("PDF · p. 13")?;
    h.wait("Fit width")?;
    anyhow::ensure!(
        h.app.cx.reading
            && h.app.panels.reader.active_revision() == Some(nsg)
            && matches!(h.app.tabs.active(),
                Some(Target::Pdf { sha: Some(revision), page: Some(13), .. }) if *revision == nsg),
        "expected NSG source page 13, not the paper it cites"
    );
    h.frame(vec![egui::Event::PointerGone]);
    h.save("citation-source-nsg")?;
    Ok(())
}

/// Local paper trail from the review draft's scope: the "Trace field
/// evolution" control builds the trail from catalog relations only (no
/// model call, nothing sent). The opened pane must be headed "Paper
/// trail" and list the fixture papers the draft carried (HNSW/ACORN).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn evidence_trace_field_evolution_local_trail() -> anyhow::Result<()> {
    let mut h = Harness::new(true, 1440, 900, false)?;
    open_graph_evidence(&mut h, "evidence-early-wide-trace")?;
    build_review(&mut h, "evidence-review-click-trace")?;
    anyhow::ensure!(
        !h.seen_exact("Paper trail"),
        "trail pane already open before tracing; labels: {}",
        short_labels(&h)
    );
    h.click_exact("Trace field evolution")?;
    // The trail builds asynchronously (bibliography/relations), and a
    // status line mentioning the trail is not the trail: require the
    // exact "Paper trail" heading, the "Library papers" legend, and a
    // fully visible carried source (HNSW/ACORN class) together, stable
    // across two polls, within a bounded wait.
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut stable = 0usize;
    // Title-case fragments for the fully-visible check (`seen_fully` is
    // case-sensitive; the lowercase HIT_NEEDLES elsewhere only mine
    // labels case-insensitively).
    const TITLE_NEEDLES: [&str; 7] = [
        "ACORN",
        "Hierarchical",
        "SPANN",
        "DiskANN",
        "Billion-scale",
        "NSG",
        "Faiss",
    ];
    let trail_visible = |h: &Harness| {
        h.seen_exact("Paper trail")
            && h.seen_exact("Library papers")
            && TITLE_NEEDLES.iter().any(|needle| h.seen_fully(needle))
    };
    loop {
        h.settle();
        if trail_visible(&h) {
            stable += 1;
            if stable >= 2 {
                break;
            }
        } else {
            stable = 0;
        }
        if Instant::now() >= deadline {
            let _ = h.save("evidence-trace-not-visible");
            anyhow::bail!(
                "trail heading/legend/sources never co-visible on a stable frame; \
                 exact_heading={}, legend={}, labels: {}",
                h.seen_exact("Paper trail"),
                h.seen_exact("Library papers"),
                short_labels(&h)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.save("evidence-trace-local-trail")?;
    // Narrow pass: resize the already-open trail and prove the chart
    // and the still-unsent composer coexist at 720px. Frame saved
    // before the assertion so a failure keeps the actual narrow paint.
    h.resize(720, 480);
    h.settle();
    h.save("evidence-trace-narrow")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        h.settle();
        if h.seen_exact("Paper trail") && h.seen("comparative review") {
            break;
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "narrow trail/composer do not coexist after resize; \
                 exact_heading={}, composer_prompt={}, labels: {}",
                h.seen_exact("Paper trail"),
                h.seen("comparative review"),
                short_labels(&h)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// AI answer citing two retrieved HNSW passages: clicking the second
/// marker must open exactly its passage, highlight that region in the
/// source on the right, and highlight its own claim on the way back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "offscreen AI citation round-trip (RD_PUBLIC_REVIEW, RD_UI_PROOF)"]
async fn ai_answer_citation_round_trip() -> anyhow::Result<()> {
    use crate::desk::Intent;
    use crate::ui::shell::Section;
    use rd_core::Source;

    let mut h = Harness::new(true, 1600, 960, false)?;
    wait_loaded_catalog(&mut h)?;
    let (pid, sha, title, pdf) = h
        .app
        .cx
        .papers
        .iter()
        .find(|p| p.title.to_lowercase().contains("hierarchical navigable") && p.pdf.is_some())
        .map(|p| (p.id, p.sha, p.title.clone(), p.pdf.clone()))
        .ok_or_else(|| anyhow::anyhow!("HNSW PDF missing from the public fixture"))?;
    let sha = sha.ok_or_else(|| anyhow::anyhow!("HNSW PDF has no revision"))?;
    let path = pdf.unwrap_or_else(|| h.app.cx.store.object_path(sha));
    let cancel = tokio_util::sync::CancellationToken::new();
    let retrieved = crate::flow::library::passages::retrieve(
        vec![crate::flow::library::passages::Document { id: pid, path, sha }],
        "zoom-in heuristic greedy search from the upper layer logarithmic number of layers",
        &cancel,
    )?;
    let pick = |needle: &str, exclude: Option<&str>| {
        retrieved
            .iter()
            .find(|p| p.text.to_lowercase().contains(needle) && Some(p.text.as_str()) != exclude)
            .cloned()
    };
    let first = pick("zoom-in", None)
        .ok_or_else(|| anyhow::anyhow!("retrieval returned no zoom-in passage"))?;
    let second = pick("logarithmic", Some(&first.text))
        .or_else(|| pick("logarithm", Some(&first.text)))
        .ok_or_else(|| anyhow::anyhow!("retrieval returned no logarithmic-complexity passage"))?;
    let (second_text, second_page) = match &second.source {
        Source::Pdf { page, boxes, .. } => {
            anyhow::ensure!(
                !boxes.is_empty(),
                "an excerpt citation must carry its highlighted region"
            );
            (second.text.clone(), *page)
        }
        _ => anyhow::bail!("retrieved passage is not a PDF excerpt"),
    };
    h.app.panels.library.seed_test_exchange(
        &h.app.cx,
        "How does HNSW navigate across distance scales?".into(),
        "Greedy search starts in the top layer and moves down when it reaches \
         a local minimum in the current layer [E1]. The authors attribute \
         logarithmic scaling of the expected search cost to the separation \
         of link scales and the upper-layer start [E2]."
            .into(),
        vec![first, second],
        vec![(pid, Some(sha), title)],
        Some(rd_core::TaskId::new()),
    );
    h.app.cx.emit(Intent::Navigate(Section::Library));
    h.wait("expected search cost")?;
    h.frame(vec![egui::Event::PointerGone]);
    h.save("citation-roundtrip-before")?;
    h.click_exact(&format!("E2 · p. {second_page}"))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        h.settle();
        if h.seen("Efficient and robust") && !h.seen("Reading original") {
            break;
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "paired PDF did not settle after clicking E2; paired={:?}, labels: {}",
                h.app.cx.paired,
                short_labels(&h)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    anyhow::ensure!(
        h.app
            .cx
            .paired
            .as_ref()
            .is_some_and(|(_, _, excerpt)| excerpt == &second_text),
        "clicking E2 must pair its own passage, got {:?}",
        h.app.cx.paired
    );
    h.frame(vec![egui::Event::PointerGone]);
    h.save("citation-roundtrip-after")?;
    Ok(())
}

/// Retrieval probe: can the lexical pipeline find the pruning mechanism in
/// the HNSW paper from a natural question, from keywords, and from a
/// Chinese question? Prints every returned passage; asserts only that the
/// keyword query surfaces pruning text, so the Chinese gap stays visible
/// in the output instead of hiding behind a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "retrieval probe (RD_PUBLIC_REVIEW, RD_RUNTIME_DIR)"]
async fn hnsw_pruning_retrieval_probe() -> anyhow::Result<()> {
    let mut h = Harness::new(true, 1600, 960, false)?;
    wait_loaded_catalog(&mut h)?;
    let (pid, sha, pdf) = h
        .app
        .cx
        .papers
        .iter()
        .find(|p| p.title.to_lowercase().contains("hierarchical navigable") && p.pdf.is_some())
        .map(|p| (p.id, p.sha, p.pdf.clone()))
        .ok_or_else(|| anyhow::anyhow!("HNSW PDF missing from the public fixture"))?;
    let sha = sha.ok_or_else(|| anyhow::anyhow!("HNSW PDF has no revision"))?;
    let path = pdf.unwrap_or_else(|| h.app.cx.store.object_path(sha));
    let cancel = tokio_util::sync::CancellationToken::new();
    let queries = [
        (
            "en-natural",
            "How does HNSW prune neighbor candidates during graph construction?",
        ),
        (
            "en-keywords",
            "pruning heuristic neighbor selection diversity closer to an already selected neighbor",
        ),
        ("zh-natural", "HNSW的剪枝机制是怎样的？"),
        ("zh-short", "剪枝机制"),
    ];
    let mut keyword_hit = false;
    let mut zh_hit = false;
    for (label, query) in queries {
        let found = crate::flow::library::passages::retrieve(
            vec![crate::flow::library::passages::Document {
                id: pid,
                path: path.clone(),
                sha,
            }],
            query,
            &cancel,
        )?;
        eprintln!("== {label}: {query} -> {} passages", found.len());
        for (i, p) in found.iter().enumerate() {
            let (page, boxes) = match &p.source {
                rd_core::Source::Pdf { page, boxes, .. } => (*page, boxes.len()),
                _ => (0, usize::MAX),
            };
            let lower = p.text.to_lowercase();
            let on_topic = lower.contains("prun")
                || (lower.contains("heuristic") && lower.contains("selected"));
            if label == "en-keywords" && on_topic {
                keyword_hit = true;
            }
            if label == "zh-natural" && i < 4 && on_topic {
                zh_hit = true;
            }
            eprintln!(
                "  [{i}] p.{page} boxes={boxes} on_topic={on_topic} :: {}",
                p.text
                    .chars()
                    .take(180)
                    .collect::<String>()
                    .replace('\n', " ")
            );
        }
    }
    anyhow::ensure!(
        keyword_hit,
        "keyword pruning query must surface pruning text from HNSW"
    );
    anyhow::ensure!(
        zh_hit,
        "Chinese pruning question must surface pruning text in its top passages"
    );
    Ok(())
}

/// Project-scoped fork: NSG is a contrasting construction, while ACORN
/// explicitly builds on HNSW. Neither viewing nor editing sends an AI call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "offscreen research direction (RD_PUBLIC_REVIEW, RD_UI_PROOF)"]
async fn chat_trail_branch_review_and_reversal() -> anyhow::Result<()> {
    use crate::desk::Intent;
    use crate::flow::library::passages::{Document, Passage, retrieve};
    use crate::ui::shell::Section;

    let mut h = Harness::new(true, 1600, 1000, false)?;
    wait_loaded_catalog(&mut h)?;
    let project = super::research_flow::create_managed_project(&mut h, "Vector search").await?;
    wait_loaded_catalog(&mut h)?;
    let find = |needle: &str| {
        h.app
            .cx
            .papers
            .iter()
            .find(|p| p.title.to_lowercase().contains(needle) && p.pdf.is_some())
            .map(|p| (p.id, p.sha, p.title.clone(), p.pdf.clone()))
    };
    let (hid, hsha, htitle, hpdf) = find("hierarchical navigable")
        .ok_or_else(|| anyhow::anyhow!("HNSW PDF missing from the public fixture"))?;
    let (nid, nsha, ntitle, npdf) = find("navigating spreading-out graph")
        .ok_or_else(|| anyhow::anyhow!("NSG PDF missing from the public fixture"))?;
    let (aid, asha, atitle, apdf) = find("acorn:")
        .ok_or_else(|| anyhow::anyhow!("ACORN PDF missing from the public fixture"))?;
    let asha = asha.ok_or_else(|| anyhow::anyhow!("ACORN PDF has no revision"))?;
    let hsha = hsha.ok_or_else(|| anyhow::anyhow!("HNSW PDF has no revision"))?;
    let nsha = nsha.ok_or_else(|| anyhow::anyhow!("NSG PDF has no revision"))?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let one = |id,
               sha,
               pdf: Option<std::path::PathBuf>,
               q: &str,
               anchor: &str|
     -> anyhow::Result<Passage> {
        let path = pdf.unwrap_or_else(|| h.app.cx.store.object_path(sha));
        retrieve(vec![Document { id, path, sha }], q, &cancel)?
            .into_iter()
            .find(|p| p.text.to_lowercase().contains(anchor))
            .ok_or_else(|| anyhow::anyhow!("no supporting passage for {anchor}"))
    };
    let first = one(
        hid,
        hsha,
        hpdf,
        "hierarchical graph upper layer distance scales zoom-in",
        "layer",
    )?;
    let second = one(
        nid,
        nsha,
        npdf,
        "approximating the MRNG Navigating Spreading-out Graph",
        "mrng",
    )?;
    let third = one(
        aid,
        asha,
        apdf,
        "ACORN builds on HNSW predicate subgraph traversal hybrid search",
        "subgraph",
    )?;
    h.app.cx.emit(Intent::LinkPapers(vec![hid, nid, aid]));
    let deadline = Instant::now() + Duration::from_secs(20);
    while ![hid, nid, aid].iter().all(|id| {
        h.app
            .cx
            .papers
            .iter()
            .any(|p| p.id == *id && p.projects.contains(&project))
    }) {
        anyhow::ensure!(Instant::now() < deadline, "project papers were not linked");
        h.settle();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.app.cx.emit(Intent::Navigate(Section::Library));
    h.settle();
    h.app.panels.library.seed_test_exchange(
        &h.app.cx,
        "How did graph-based vector search evolve beyond unfiltered nearest neighbors?".into(),
        "Comparison: NSG approximates the MRNG, whereas HNSW separates links by scale [E1] [E2].\n\n\
         Extension: ACORN builds on HNSW to traverse a predicate subgraph for filtered search [E1] [E3].".into(),
        vec![first, second, third],
        vec![(hid, Some(hsha), htitle), (nid, Some(nsha), ntitle), (aid, Some(asha), atitle)],
        Some(rd_core::TaskId::new()),
    );
    h.wait("Development trail")?;
    h.frame(vec![egui::Event::PointerGone]);
    h.save("chat-trajectory-branches")?;
    use crate::flow::research::direction::load;
    use crate::flow::trail::direction::Mark;
    let choose_acorn = |h: &mut Harness| -> anyhow::Result<()> {
        let node = h
            .labels()
            .into_iter()
            .find(|s| s.contains("2024") && s.contains("ACORN"))
            .ok_or_else(|| anyhow::anyhow!("ACORN branch not drawn: {}", h.bounded_labels()))?;
        h.click_exact(&node)
    };
    choose_acorn(&mut h)?;
    h.click_exact("Exclude")?;
    anyhow::ensure!(load(&h.app.cx)?.is_empty(), "preview changed the project");
    h.save("chat-trajectory-review")?;
    h.click_exact("Apply to AI Research")?;
    let first = load(&h.app.cx)?;
    let acorn = first
        .papers
        .iter()
        .position(|p| p.id == aid)
        .ok_or_else(|| anyhow::anyhow!("direction not applied: {}", h.bounded_labels()))?;
    anyhow::ensure!(first.nodes[acorn] == Mark::Excluded);
    anyhow::ensure!(
        first
            .edges
            .iter()
            .enumerate()
            .any(|(i, e)| e.to == nid && first.edge_mark(i) == Mark::Normal)
    );
    anyhow::ensure!(
        first
            .edges
            .iter()
            .enumerate()
            .any(|(i, e)| e.to == aid && first.edge_mark(i) == Mark::Excluded)
    );
    choose_acorn(&mut h)?;
    h.click_exact("Pin")?;
    anyhow::ensure!(load(&h.app.cx)? == first);
    h.save("chat-trajectory-reconsider")?;
    h.click_exact("Apply to AI Research")?;
    let next = load(&h.app.cx)?;
    anyhow::ensure!(next.revision > first.revision && next.nodes[acorn] == Mark::Pinned);
    anyhow::ensure!(
        next.edges == first.edges,
        "revising the direction rewrote a claim"
    );
    // A narrow window deliberately collapses the right inspector. Move
    // the active chat into the central work area before resizing it.
    h.click_exact("Chat")?;
    h.wait("Development trail")?;
    h.save("chat-trajectory-central")?;
    h.click_exact("Paper trail")?;
    h.wait("Library papers")?;
    h.save("chat-trajectory-detail")?;
    h.resize(760, 690);
    h.settle();
    h.wait("Paper trail")?;
    h.save("chat-trajectory-narrow")?;
    Ok(())
}
