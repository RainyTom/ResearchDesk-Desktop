//! Managed-profile proof scenes: assistant-proposed project creation,
//! Settings > Projects data-folder geometry, the picker-less PDF/DOI import
//! chooser with local DOI validation, and native steward note review.
//!
//! Every scene runs the real `Workbench` in a fresh isolated managed
//! profile owned by the harness. Intents are emitted exactly as production
//! code emits them (`cx.emit(Intent::…)`), never by reaching into panel
//! state, and every write lands only inside that fresh profile.

use super::*;

/// Pin presentation language for these English scenes (fresh profiles
/// already default to English; this keeps the scenes independent of any
/// other scene that ran before them in the same process).
fn english() {
    rd_core::Language::English.activate();
}

/// Bounded, redacted diagnostics: the first visible labels, with any
/// absolute-path token replaced, never raw profile or vault paths.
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
        if out.chars().count() > 4000 {
            break;
        }
    }
    out.chars().take(4000).collect()
}

/// True when any Markdown file under `root` has `stem` in its file name.
/// The fresh profile is tiny, so a bounded recursive scan is enough; it
/// never follows the note path the steward happened to choose.
fn profile_contains_note(root: &std::path::Path, stem: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            profile_contains_note(&path, stem)
        } else {
            path.extension().is_some_and(|ext| ext == "md")
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().contains(stem))
        }
    })
}

/// Hard assertion for painted UI and on-disk state: a missing control,
/// clipped region or unexpected file must fail the scene, never be
/// swallowed as an ignored `Result`.
fn ensure(h: &Harness, condition: bool, what: &str) {
    assert!(condition, "managed proof: {what}; visible: {}", visible(h));
}

/// Assistant proposal -> real new-project form (light, wide + narrow) ->
/// user clicks Create project -> managed project exists in the sandbox.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn managed_project_proposal_wide_narrow_and_create_approval() -> anyhow::Result<()> {
    english();
    const NAME: &str = "Managed Proof Atlas";
    const QUESTION: &str = "Which proof scenes validate managed creation?";
    let mut h = Harness::new(false, 1440, 900, false)?;
    h.settle();

    // Capture the fresh-profile home first so a later prop failure still
    // leaves a meaningful frame.
    h.save("managed-project-home-wide-light")?;

    // The actual product intent: the same ProposeProject the steward
    // emitter queues for an assistant suggestion (ui/conversation/steward).
    let scope = h.app.cx.scope();
    h.app.cx.emit(crate::desk::Intent::ProposeProject {
        scope,
        name: NAME.to_owned(),
        question: QUESTION.to_owned(),
    });
    h.wait("Proposed by assistant")?;

    // A proposal only prefills the form: nothing is created before the
    // user clicks Create project.
    ensure(
        &h,
        !h.app.cx.projects.iter().any(|p| p.name == NAME),
        "proposed project appeared before approval",
    );
    let pending_home = h.app.cx.managed_projects_folder().join(NAME);
    ensure(
        &h,
        !pending_home.exists(),
        "managed project folder existed before approval",
    );
    ensure(&h, h.seen("New project"), "proposal form title missing");
    ensure(
        &h,
        h.seen(&format!("%DATA%/projects/{NAME}")),
        "managed preview for the proposed name missing",
    );
    ensure(
        &h,
        h.seen("Create project"),
        "Create project button missing on proposal",
    );
    h.settle();
    h.save("managed-project-proposal-wide-light")?;

    // Narrow capture of the same live proposal form.
    h.resize(720, 480);
    h.settle();
    ensure(
        &h,
        h.seen("Proposed by assistant"),
        "proposal banner clipped away at narrow width",
    );
    ensure(
        &h,
        h.seen("New project"),
        "proposal title clipped at narrow width",
    );
    h.settle();
    h.save("managed-project-proposal-narrow-light")?;

    // Approve through the real button at narrow width: the button must be
    // fully painted (whole label inside clip+viewport) and clickable at
    // 720x480, not just the heading. Then widen to verify the sandbox
    // profile gained the project and folder.
    ensure(
        &h,
        h.seen_fully("Create project"),
        "Create project button not fully visible at narrow width",
    );
    h.click_exact("Create project")?;
    h.resize(1440, 900);
    h.settle();
    h.wait(NAME)?;
    ensure(&h, h.app.cx.has_project(), "created project is not active");
    ensure(
        &h,
        h.app.cx.projects.iter().any(|p| p.name == NAME),
        "created project missing from the project list",
    );
    ensure(
        &h,
        pending_home.is_dir(),
        "managed project folder missing after approval",
    );
    ensure(
        &h,
        !h.seen("Proposed by assistant"),
        "proposal banner still painted after creation",
    );
    h.save("managed-project-created-wide-light")?;
    Ok(())
}

/// Settings > Projects: the data-folder area paints its real controls at
/// wide and narrow widths, and "Check folder" locally confirms the current
/// folder without any picker or network (the checked echo lines, and the
/// confirm button becoming the painted next step, are the painted proof).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn managed_data_folder_area_wide_and_narrow() -> anyhow::Result<()> {
    english();
    let mut h = Harness::new(false, 1440, 900, false)?;
    h.settle();
    h.app
        .open_settings(Some(crate::ui::settings::Page::ProjectFolders));
    h.wait("Data folder")?;

    ensure(&h, h.seen("Projects"), "settings page title missing");
    ensure(&h, h.seen("Current folder"), "current folder row missing");
    ensure(&h, h.seen("%DATA%/base"), "library alias row missing");
    ensure(
        &h,
        h.seen("%DATA%/projects"),
        "managed projects alias row missing",
    );
    ensure(&h, h.seen("Data folder path"), "data folder field missing");
    ensure(&h, h.seen("Check folder"), "check-folder button missing");
    ensure(
        &h,
        h.seen("Use this data folder"),
        "use-data-folder button missing",
    );
    h.save("managed-data-folder-wide-light")?;

    // Local, picker-less validation of the unchanged folder text.
    h.click("Check folder")?;
    h.wait("Library:")?;
    ensure(
        &h,
        h.seen("Managed project folders:"),
        "checked echo for managed project folders missing",
    );
    ensure(
        &h,
        h.seen("Use this data folder"),
        "confirm button not painted after a successful local check",
    );
    h.settle();
    h.save("managed-data-folder-checked-wide-light")?;

    // Narrow width: the same area must stay on screen (the overlay is
    // clamped to the viewport and its body scrolls internally).
    h.resize(720, 480);
    h.settle();
    ensure(
        &h,
        h.seen("Data folder"),
        "data folder section clipped at narrow width",
    );
    ensure(
        &h,
        h.seen("Current folder"),
        "current folder row clipped at narrow width",
    );
    h.settle();
    h.save("managed-data-folder-narrow-light")?;
    Ok(())
}

/// Library import chooser: PDF and DOI lead, opening the chooser starts
/// no picker and sends nothing; the DOI form normalizes locally, rejects
/// an invalid DOI in place (confirm stays inert), and previews exactly
/// the normalized DOI that a confirm would send. Confirm is never clicked
/// with a valid DOI here, so nothing leaves the machine.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn managed_import_pdf_doi_chooser_local_validation() -> anyhow::Result<()> {
    english();
    let mut h = Harness::new(false, 1440, 900, false)?;
    h.settle();
    h.app.cx.emit(crate::desk::Intent::Navigate(
        crate::ui::shell::Section::Library,
    ));
    h.settle();
    h.app.cx.emit(crate::desk::Intent::Import);
    h.wait("Import PDF")?;

    ensure(
        &h,
        h.seen("Import DOI"),
        "DOI path missing from the chooser",
    );
    ensure(
        &h,
        h.seen("Choose a PDF on this computer"),
        "local-PDF disclosure missing from the chooser",
    );
    ensure(
        &h,
        !h.seen("Import by DOI"),
        "DOI form already open before any user choice",
    );
    h.settle();
    h.save("managed-import-chooser-wide-light")?;

    // Switch to the dedicated DOI form through its real button. The PDF
    // button is deliberately never clicked: it would open a native picker.
    h.click("Import DOI")?;
    h.wait("Import by DOI")?;
    ensure(
        &h,
        h.seen("Paste one DOI. Nothing is sent until you confirm."),
        "empty-DOI local hint missing",
    );
    ensure(
        &h,
        !h.seen("Loading candidates"),
        "opening the DOI form started a lookup",
    );

    // Invalid DOI (URL parameters): rejected locally, confirm stays inert.
    h.click("10.1234/example, doi:10.1234/example")?;
    h.input("10.1234/example?key=secret");
    h.settle();
    ensure(
        &h,
        h.seen("URL parameters are not accepted"),
        "invalid DOI was not rejected locally",
    );
    h.settle();
    h.save("managed-import-doi-invalid-wide-light")?;
    h.click("Confirm and send query")?;
    h.settle();
    ensure(
        &h,
        h.seen("Import by DOI"),
        "invalid DOI confirm left the form (a send may have started)",
    );
    ensure(
        &h,
        !h.seen("Loading candidates"),
        "invalid DOI confirm started a lookup",
    );

    // Valid DOI text: only the normalized disclosure preview appears;
    // typing alone sends nothing, so confirm is not clicked. h.input is
    // a single real select-all direct replacement (ctrl+command), so
    // click the existing entry to focus it, then input the valid DOI.
    h.click("10.1234/example?key=secret")?;
    h.input("https://doi.org/10.1234/Example");
    h.settle();
    ensure(
        &h,
        !h.seen("URL parameters are not accepted"),
        "valid DOI still rejected after replacement",
    );
    ensure(
        &h,
        h.seen("api.crossref.org: 10.1234/example"),
        "normalized DOI disclosure missing for a valid DOI",
    );
    ensure(
        &h,
        !h.seen("Loading candidates"),
        "typing a valid DOI sent a lookup without confirmation",
    );
    h.settle();
    h.save("managed-import-doi-valid-wide-light")?;

    h.resize(720, 480);
    h.settle();
    ensure(
        &h,
        h.seen("Import by DOI"),
        "DOI form clipped away at narrow width",
    );
    ensure(
        &h,
        h.seen("api.crossref.org: 10.1234/example"),
        "normalized DOI disclosure clipped at narrow width",
    );
    h.settle();
    h.save("managed-import-doi-narrow-light")?;
    Ok(())
}

/// Native steward note review, driven by the production Knowledge intent:
/// a synthetic create-note request must reach the real review modal
/// (target, scope, exact note text), and clicking Reject must finish with
/// the painted "nothing was changed" outcome and no file in the profile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn managed_note_review_reject_writes_nothing() -> anyhow::Result<()> {
    english();
    const TITLE: &str = "Managed Proof Note";
    const BODY: &str = "Synthetic body written only for the managed proof.";
    let mut h = Harness::new(false, 1440, 900, false)?;
    h.settle();
    if h.app.cx.vault.is_none() {
        // The same call production startup makes for a fresh profile
        // (main opens the managed base); a no-op once a vault is bound.
        h.app
            .cx
            .open_fresh_managed_base()
            .map_err(|e| anyhow::anyhow!("managed proof: open fresh managed base: {e}"))?;
        h.app.cx.emit(crate::desk::Intent::Changed);
        h.settle();
    }
    ensure(
        &h,
        h.app.cx.vault.is_some(),
        "managed profile has no vault for the steward scene",
    );
    // Steward launch precondition (steward::scope_matches): the request
    // scope must be the current desk scope, and a non-nil project id must
    // name a real project. Select one through the production intent when
    // the fresh profile starts without a launchable scope.
    let launchable = |h: &Harness| h.app.cx.project_id.0.is_nil() || h.app.cx.has_project();
    if !launchable(&h)
        && let Some(first) = h.app.cx.projects.first().map(|p| p.id)
    {
        h.app.cx.emit(crate::desk::Intent::SwitchProject(first));
        h.settle();
    }
    ensure(
        &h,
        launchable(&h),
        "desk scope is not launchable for the steward (project id set but no such project)",
    );
    // Wait for the real loaded library state before emitting, so the
    // review resolves against an available catalog.
    h.app.cx.emit(crate::desk::Intent::Navigate(
        crate::ui::shell::Section::Library,
    ));
    for _ in 0..200 {
        h.settle();
        if h.app.panels.library.catalog_ready() {
            break;
        }
    }
    ensure(
        &h,
        h.app.panels.library.catalog_ready(),
        "library catalog never became ready",
    );
    ensure(
        &h,
        h.seen("Categories"),
        "library catalog facets not painted (catalog not loaded)",
    );

    h.app.cx.emit(crate::desk::Intent::Knowledge(Box::new(
        crate::steward::Request {
            scope: h.app.cx.scope(),
            action: crate::steward::Action::Create {
                title: TITLE.to_owned(),
                body: BODY.to_owned(),
            },
        },
    )));
    // Bounded poll for the background resolution, then capture the frame
    // diagnostically BEFORE asserting on it: if the steward finished with
    // an error instead of a review, the image shows why.
    for _ in 0..200 {
        h.settle();
        if h.seen("Create note") {
            break;
        }
    }
    h.settle();
    h.save("managed-note-review-diagnostic-wide-light")?;
    ensure(
        &h,
        h.seen("Create note"),
        "steward review modal did not appear",
    );
    ensure(&h, h.seen("Target"), "review target row missing");
    ensure(&h, h.seen("Scope"), "review scope row missing");
    ensure(
        &h,
        h.seen(BODY),
        "review does not paint the exact proposed note body",
    );
    ensure(
        &h,
        h.seen("Reject"),
        "reject button missing from the review",
    );
    h.settle();
    h.save("managed-note-review-wide-light")?;

    h.click("Reject")?;
    h.wait("Rejected. Nothing was changed.")?;
    h.settle();
    let written = h
        .app
        .cx
        .vault
        .as_deref()
        .is_some_and(|vault| profile_contains_note(vault, TITLE));
    ensure(&h, !written, "rejected note was written into the profile");
    h.save("managed-note-rejected-wide-light")?;
    Ok(())
}

/// Project name seeded into the disposable DAG fixture by
/// `ui/research/documents/tests.rs::qa_profile_failed_fork_beside_current_work`.
const DAG_PROJECT: &str = "Graph search quality assurance";
const FAILED_NODE: &str = "Failed fork: bootstrap widening";

/// Resolve the one disposable fixture profile this scene may open.
///
/// `RD_DAG_FIXTURE` must point at `<canonical temp>/rd-note-pair-*/app-data`
/// exactly: the canonical parent directory name starts with
/// `rd-note-pair-`, its parent is the canonical system temp directory, and
/// the child is named `app-data`. Anything else is refused outright; this
/// scene never guesses at, scans for, or falls back to another profile.
fn dag_fixture_app_data() -> anyhow::Result<std::path::PathBuf> {
    let raw = std::env::var("RD_DAG_FIXTURE").map_err(|_| {
        anyhow::anyhow!("managed proof: RD_DAG_FIXTURE is not set; refusing to open any profile")
    })?;
    let canon = std::fs::canonicalize(&raw)
        .map_err(|e| anyhow::anyhow!("managed proof: RD_DAG_FIXTURE does not resolve: {e}"))?;
    let child = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    anyhow::ensure!(
        child == "app-data",
        "managed proof: RD_DAG_FIXTURE must point at the app-data child directory"
    );
    let parent = canon
        .parent()
        .ok_or_else(|| anyhow::anyhow!("managed proof: fixture path has no parent"))?;
    let parent_name = parent
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    anyhow::ensure!(
        parent_name.starts_with("rd-note-pair-"),
        "managed proof: fixture parent must be a disposable rd-note-pair-* directory"
    );
    let temp = std::fs::canonicalize(std::env::temp_dir())
        .map_err(|e| anyhow::anyhow!("managed proof: temp dir does not resolve: {e}"))?;
    anyhow::ensure!(
        parent.parent() == Some(temp.as_path()),
        "managed proof: fixture parent is not directly under the system temp directory"
    );
    anyhow::ensure!(
        canon.is_dir(),
        "managed proof: fixture app-data is not a directory"
    );
    Ok(canon)
}

/// History -> Documents -> failed fork, in the one disposable seeded DAG
/// profile (`RD_DAG_FIXTURE`, opt-in; parent runs this scene).
///
/// The sandbox Workbench is replaced by a real `Workbench::new` over the
/// fixture Desk (same harness context), then driven only through emitted
/// production intents and painted-button clicks. The failed revision must
/// offer "Use as caution" and no adopt/branch/continue/merge affordance;
/// clicking it stages a local chat draft only — nothing is sent, adopted,
/// branched or rerun, and the current project stays the fixture project.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: requires RD_DAG_FIXTURE disposable rd-note-pair-*/app-data profile"]
async fn managed_history_failed_caution() -> anyhow::Result<()> {
    english();
    let app_data = dag_fixture_app_data()?;

    let mut h = Harness::new(false, 1600, 1000, false)?;
    h.settle();

    // Replace the sandbox app with a real Workbench over the fixture
    // profile, reusing the harness context (kittest creation context).
    let desk = crate::desk::Desk::new(
        rd_store::Store::open(&app_data)
            .map_err(|e| anyhow::anyhow!("managed proof: open fixture store: {e}"))?,
        tokio::runtime::Handle::current(),
    )
    .map_err(|e| anyhow::anyhow!("managed proof: open fixture Desk: {e}"))?;
    let project = desk
        .projects
        .iter()
        .find(|p| p.name == DAG_PROJECT)
        .map(|p| p.id)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "managed proof: fixture project {DAG_PROJECT:?} not found; refusing to continue"
            )
        })?;
    let cc = eframe::CreationContext::_new_kittest(h.ctx.clone());
    h.app = crate::app::Workbench::new(&cc, desk, Ok(Default::default()));
    h.settle();

    if h.app.cx.project_id != project {
        h.app.cx.emit(crate::desk::Intent::SwitchProject(project));
        h.settle();
    }
    ensure(
        &h,
        h.app.cx.has_project() && h.app.cx.project_id == project,
        "fixture project is not the active project",
    );
    h.app.cx.emit(crate::desk::Intent::Navigate(
        crate::ui::shell::Section::Projects,
    ));
    h.settle();

    // History entry: the chat header's History action on the default Chat
    // page, or the sidebar Workspace rail -> History tab as fallback.
    if h.seen("History") {
        h.click("History")?;
    } else {
        h.click("Workspace")?;
        h.wait("History")?;
        h.click("History")?;
    }
    // Documents is the default side of the history workspace; wait until
    // the seeded failed node is actually painted, then select it.
    h.wait(FAILED_NODE)?;
    h.click(FAILED_NODE)?;
    h.wait("Use as caution")?;
    // Capture before asserting so a failed check still leaves the frame.
    h.settle();
    h.save("managed-history-failed-caution-wide-light")?;
    ensure(
        &h,
        h.seen(FAILED_NODE),
        "failed node title not painted in detail",
    );
    ensure(
        &h,
        h.seen("recorded as failed"),
        "failed-revision caution explanation not painted",
    );
    ensure(
        &h,
        h.seen_exact("Use as caution"),
        "Use as caution button not painted for the failed node",
    );
    // Exact button labels only (host seen_exact matches the whole label
    // even with the button glyph): a status chip such as "Adopted" must
    // not count as the "Adopt" button, which substring search cannot do.
    for forbidden in [
        "Continue from here",
        "Branch",
        "Adopt",
        "Restore as working",
        "Merge\u{2026}",
    ] {
        ensure(
            &h,
            !h.seen_exact(forbidden),
            &format!("failed node still offers button {forbidden:?}"),
        );
    }

    // Stage the caution: a local chat draft only. No send control is
    // touched, and the fixture project must remain current afterwards.
    h.click("Use as caution")?;
    h.wait("Use a failed revision as a caution")?;
    ensure(
        &h,
        h.app.cx.has_project() && h.app.cx.project_id == project,
        "staging the caution changed the current project",
    );
    ensure(
        &h,
        h.seen(DAG_PROJECT),
        "current project name not painted after staging the caution",
    );
    h.save("managed-history-caution-staged-wide-light")?;
    Ok(())
}

/// Settings > Library / Privacy & data / About paint their real rows at
/// wide size. No toggles are flipped and nothing is sent or cleared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn managed_settings_library_privacy_about_wide() -> anyhow::Result<()> {
    english();
    let mut h = Harness::new(false, 1440, 900, false)?;
    h.settle();
    h.app
        .open_settings(Some(crate::ui::settings::Page::Library));
    h.wait("Auto-import folders")?;
    ensure(
        &h,
        h.seen("Look up citation metadata online"),
        "library online-citation row missing",
    );
    ensure(
        &h,
        h.seen("Keep original PDF file names"),
        "library original-name row missing",
    );
    ensure(
        &h,
        h.seen_exact("Add folder"),
        "auto-import add-folder button missing",
    );
    h.save("settings-library-wide-light")?;

    h.app
        .open_settings(Some(crate::ui::settings::Page::Privacy));
    h.wait("Cache usage")?;
    ensure(
        &h,
        h.seen("Share anonymous usage & diagnostics"),
        "privacy diagnostics row missing",
    );
    ensure(
        &h,
        h.seen_exact("Clear cache"),
        "privacy clear-cache button missing",
    );
    h.save("settings-privacy-wide-light")?;

    h.app.open_settings(Some(crate::ui::settings::Page::About));
    h.wait("Third-party licenses")?;
    ensure(
        &h,
        h.seen("Keyboard shortcuts"),
        "about shortcuts row missing",
    );
    ensure(&h, h.seen_exact("View"), "about view buttons missing");
    ensure(
        &h,
        h.seen_fully("Check for updates"),
        "manual update button clipped",
    );
    ensure(
        &h,
        h.seen_fully("Check daily for updates"),
        "opt-in checkbox clipped",
    );
    ensure(
        &h,
        h.seen("Not checked yet"),
        "fresh profile claimed an online result",
    );
    ensure(
        &h,
        !h.app.updates.daily() && !h.app.updates.checking(),
        "opening About started an update check",
    );
    h.save("settings-about-wide-light")?;
    Ok(())
}

/// Post-publication only: the real About button must reach the public stable
/// release and offer its official tag page, without opting into future checks.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live GitHub request after publication only; requires RD_LIVE_UPDATE_CHECK=1"]
async fn manual_latest_release_from_public_researchdesk_desktop() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::env::var("RD_LIVE_UPDATE_CHECK").as_deref() == Ok("1"),
        "live update check not authorized; set RD_LIVE_UPDATE_CHECK=1 after publication"
    );
    english();
    let mut h = Harness::new(false, 1440, 900, false)?;
    h.app.open_settings(Some(crate::ui::settings::Page::About));
    h.wait("Not checked yet")?;
    h.click_exact("Check for updates")?;
    h.wait("Latest stable release:")?;
    let Some(crate::app::updates::Outcome::Release(version)) = h.app.updates.last_check() else {
        anyhow::bail!("GitHub did not return a valid public stable release");
    };
    assert_eq!(
        version.release_url(),
        format!("https://github.com/RainyTom/ResearchDesk-Desktop/releases/tag/{version}")
    );
    ensure(
        &h,
        h.seen_exact("View release on GitHub"),
        "stable release link missing",
    );
    ensure(
        &h,
        !h.app.updates.daily(),
        "manual check enabled daily checks",
    );
    Ok(())
}

/// Real chooser and approval for a disposable report. Never approve an OS handoff.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "gui proof: offscreen harness (RD_UI_PROOF)"]
async fn managed_open_with_chooser_and_revoke_review() -> anyhow::Result<()> {
    english();
    let mut h = Harness::new(false, 1440, 900, false)?;
    let file = rd_core::FileRef {
        root: h.app.cx.vault_id,
        path: rd_core::RelPath::new("论文精读/Field notes.md")?,
    };
    let path = h.app.cx.vault.as_ref().unwrap().join(&file.path);
    std::fs::create_dir_all(path.parent().unwrap())?;
    let text = b"# Field notes\n\nA disposable local observation.\n";
    std::fs::write(&path, text)?;
    h.app.cx.handoff_note(file, rd_core::Revision::of(text));
    h.wait("Choose an application")?;
    ensure(
        &h,
        h.seen("Field notes.md"),
        "chooser lost the selected report",
    );
    ensure(
        &h,
        h.seen("Windows default"),
        "safe document association missing",
    );
    ensure(
        &h,
        h.seen_fully("Browse for an app"),
        "native app choice missing",
    );
    ensure(
        &h,
        h.seen_fully("Remember for this type"),
        "type preference missing",
    );
    h.save("managed-open-with-chooser-wide-light")?;

    h.click_exact("Remember for this type")?;
    h.wait("Forget")?;
    ensure(
        &h,
        h.app.pending.is_none() && h.app.handoff_result.is_none(),
        "remembering an app started a handoff",
    );
    h.click_exact("Forget")?;
    h.wait("Remember for this type")?;
    ensure(
        &h,
        h.app.pending.is_none() && h.app.handoff_result.is_none(),
        "forgetting an app started a handoff",
    );
    h.click_exact("Windows default")?;
    h.click_exact("Review opening")?;
    h.wait("Allow once")?;
    ensure(
        &h,
        h.seen("Field notes.md"),
        "approval lost the real target",
    );
    let old = h.app.pending.as_ref().expect("staged open").id;
    h.click_exact("Change app")?;
    h.wait("Choose an application")?;
    ensure(
        &h,
        h.app
            .cx
            .gate
            .decide(old, rd_core::Decision::Approve)
            .is_err(),
        "previous approval survived changing the application",
    );
    h.click_exact("Cancel")?;
    ensure(
        &h,
        !h.seen("Choose an application"),
        "cancel kept the chooser",
    );
    ensure(
        &h,
        h.app.pending.is_none(),
        "cancel left a pending approval",
    );
    assert_eq!(std::fs::read(path)?, text);
    Ok(())
}
