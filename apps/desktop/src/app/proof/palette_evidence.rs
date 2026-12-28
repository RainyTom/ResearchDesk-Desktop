//! Palette evidence refusal over a real Workbench and a real reader.
//!
//! The public fixture catalog is loaded through the harness, the HNSW
//! paper's own PDF is opened with the production `Intent::OpenPdf` route
//! (the same intent a palette paper row emits), and the reader receipt is
//! the derived `cx.reading` the app rewrites from the live surface every
//! frame — never a hand-set flag. From that real reader, the command
//! palette is opened with its configured chord and an evidence search is
//! submitted with Ctrl+Enter: the switch is refused, so the same palette
//! invocation must stay open with the typed query intact, the reading
//! reason painted inline and on the status line, no context change, and
//! no re-submission on idle frames. Escaping closes the palette through
//! the usual route and leaves the reader untouched.

use super::*;

/// Bounded diagnostics with any absolute-path token replaced.
fn visible(h: &Harness) -> String {
    let mut out = String::new();
    for label in h.labels() {
        for token in label.split_whitespace() {
            let absolute =
                token.contains(":\\") || (token.contains(":/") && !token.starts_with("%DATA%"));
            out.push_str(if absolute { "<path>" } else { token });
            out.push(' ');
        }
        out.push_str("| ");
        if out.chars().count() > 2000 {
            break;
        }
    }
    out.chars().take(2000).collect()
}

fn ensure(h: &Harness, condition: bool, what: &str) {
    assert!(
        condition,
        "palette evidence proof: {what}; visible: {}",
        visible(h)
    );
}

/// Queued intents that would navigate, open, or switch surface. Background
/// refresh work emitted by a real opening PDF (indexing pages, vault
/// indexing, change notifications) is expected and allowed; anything else
/// queued during the refusal would mean context moved behind the user.
fn navigation_queued(h: &Harness) -> Vec<&'static str> {
    use crate::desk::Intent;
    h.app
        .cx
        .queue
        .iter()
        .filter_map(|intent| match intent {
            Intent::Changed
            | Intent::VaultIndexed
            | Intent::Refresh
            | Intent::IndexPage { .. }
            | Intent::IndexPdf { .. }
            | Intent::Saved(_)
            | Intent::Renamed { .. } => None,
            Intent::LibraryCenter => Some("LibraryCenter"),
            Intent::Navigate(_) => Some("Navigate"),
            Intent::Search(_) => Some("Search"),
            Intent::OpenPdf { .. } => Some("OpenPdf"),
            Intent::OpenFile(_) => Some("OpenFile"),
            Intent::JumpText { .. } => Some("JumpText"),
            Intent::JumpRun { .. } => Some("JumpRun"),
            Intent::Tab { .. } => Some("Tab"),
            Intent::SwitchProject(_) => Some("SwitchProject"),
            Intent::LeaveProject => Some("LeaveProject"),
            Intent::StandaloneLibrary => Some("StandaloneLibrary"),
            _ => Some("other user-action intent"),
        })
        .collect()
}

fn ensure_no_navigation_queued(h: &Harness, what: &str) {
    let queued = navigation_queued(h);
    assert!(
        queued.is_empty(),
        "palette evidence proof: {what}: {queued:?}; visible: {}",
        visible(h)
    );
}

/// Press and release a chord the way a real Windows integration reports
/// it: a modifiers-changed event mirroring ctrl into command, then the
/// key events carrying the same modifiers.
fn press_chord(h: &mut Harness, key: egui::Key, modifiers: egui::Modifiers) {
    h.frame(vec![
        egui::Event::ModifiersChanged(modifiers),
        key_event(key, true, modifiers),
    ]);
    h.frame(vec![
        key_event(key, false, modifiers),
        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
    ]);
}

/// Wait for the bound catalog to be ready with an HNSW paper carrying its
/// own PDF path and version sha, and return that allowed version.
fn wait_hnsw_pdf(
    h: &mut Harness,
) -> anyhow::Result<(std::path::PathBuf, Option<rd_core::Revision>)> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        h.settle();
        let ready = h.app.panels.library.catalog_ready();
        let hnsw = h.app.cx.papers.iter().find(|paper| {
            paper.pdf.is_some()
                && paper.sha.is_some()
                && (paper.title.to_lowercase().contains("hnsw")
                    || paper
                        .title
                        .to_lowercase()
                        .contains("hierarchical navigable")
                    || paper.key.to_lowercase().contains("hnsw"))
        });
        if ready {
            if let Some(paper) = hnsw {
                return Ok((paper.pdf.clone().unwrap(), paper.sha));
            }
        }
        if Instant::now() >= deadline {
            anyhow::bail!(
                "no ready HNSW paper with a PDF in the public catalog within 30s \
                 (ready={ready}, papers={}); visible: {}",
                h.app.cx.papers.len(),
                visible(h)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait until the derived reading receipt actually reports the reader
/// surface, which the app rewrites every frame from the live tab state.
fn wait_reading(h: &mut Harness) -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(30);
    while !h.app.cx.reading {
        h.settle();
        if Instant::now() >= deadline {
            anyhow::bail!(
                "reader surface never became active after OpenPdf; visible: {}",
                visible(h)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Real reader -> real palette chord -> type -> Ctrl+Enter: the evidence
/// switch is refused by the reading guard, the palette keeps the query
/// and paints the reason, nothing else moves, idle frames resubmit
/// nothing, and Esc closes the palette leaving the reader as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn palette_evidence_refusal_keeps_query_and_context() -> anyhow::Result<()> {
    rd_core::Language::English.activate();
    let mut h = Harness::new(true, 1440, 900, false)?;
    h.settle();
    let (pdf, sha) = wait_hnsw_pdf(&mut h)?;

    // Open the HNSW PDF through the production intent a paper row emits.
    h.app.cx.emit(crate::desk::Intent::OpenPdf {
        path: pdf,
        sha,
        page: None,
        boxes: vec![],
    });
    wait_reading(&mut h)?;
    h.settle();
    ensure(
        &h,
        h.app.cx.reading,
        "derived reading receipt lost before palette",
    );
    ensure_no_navigation_queued(&h, "OpenPdf intent not drained");
    let surface_before = h.app.current();
    let (workspace_before, project_before, section_before) =
        (h.app.cx.workspace_id, h.app.cx.project_id, h.app.cx.section);

    // Open the palette through its user-operable chord (ctrl+command+shift).
    press_chord(
        &mut h,
        egui::Key::P,
        egui::Modifiers {
            ctrl: true,
            command: true,
            shift: true,
            ..egui::Modifiers::NONE
        },
    );
    h.settle();
    let hint = "Search commands, papers, projects and open tabs";
    h.wait(hint)?;
    h.click(hint)?;
    h.input("needle phrase");
    h.settle();
    ensure(
        &h,
        h.seen("Search evidence"),
        "evidence row missing for typed query",
    );

    // Ctrl+Enter (ctrl+command) submits evidence into the reading guard.
    press_chord(
        &mut h,
        egui::Key::Enter,
        egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        },
    );
    h.settle();

    ensure(
        &h,
        matches!(&h.app.popup, Some(crate::app::Popup::Commands(_))),
        "palette closed after a refused evidence switch",
    );
    ensure(
        &h,
        h.app.cx.status_line == "Close the reader to search evidence.",
        "status line does not carry the reading refusal reason",
    );
    ensure(
        &h,
        !h.app.cx.status_line.contains("needle"),
        "status line exposes the typed query",
    );
    ensure(
        &h,
        h.seen("Close the reader to search evidence."),
        "inline palette refusal reason missing",
    );
    ensure(
        &h,
        h.seen("needle phrase"),
        "typed query lost after refusal",
    );
    ensure(&h, h.app.cx.reading, "refusal left the real reader surface");
    ensure(
        &h,
        (h.app.cx.workspace_id, h.app.cx.project_id, h.app.cx.section)
            == (workspace_before, project_before, section_before),
        "refusal changed the palette scope or section",
    );
    ensure_no_navigation_queued(&h, "refusal queued a navigation intent");
    ensure(
        &h,
        h.app.current() == surface_before,
        "refusal changed the current surface/tab",
    );
    ensure(&h, !h.seen("Scope:"), "refusal opened the evidence surface");

    // Idle frames must not re-submit the consumed choice.
    h.settle();
    ensure(
        &h,
        matches!(&h.app.popup, Some(crate::app::Popup::Commands(_))),
        "palette closed on idle frames after refusal",
    );
    ensure_no_navigation_queued(&h, "idle frames queued an intent");
    ensure(
        &h,
        h.app.current() == surface_before,
        "idle frames changed the current surface/tab",
    );
    ensure(
        &h,
        h.app.cx.status_line == "Close the reader to search evidence.",
        "status changed on idle frames",
    );
    ensure(&h, h.seen("needle phrase"), "query changed on idle frames");

    // Esc closes through the usual palette route; the reader remains.
    press_chord(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    h.settle();
    ensure(
        &h,
        matches!(h.app.popup, None),
        "Esc did not close the palette",
    );
    ensure(&h, h.app.cx.reading, "closing the palette left the reader");
    ensure_no_navigation_queued(&h, "closing the palette queued an intent");
    ensure(
        &h,
        h.app.current() == surface_before,
        "closing the palette changed the current surface/tab",
    );
    Ok(())
}
