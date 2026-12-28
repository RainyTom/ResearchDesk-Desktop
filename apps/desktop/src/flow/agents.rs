//! Local inventory is not permission to use a CLI. Bind opt-ins to the entry and profile.
use crate::desk::Desk;
use egui::Context;
use rd_core::{DeskError, ReasoningEffort, Result, RootId, Scope, tr};
use rd_platform::{OpenApp, agents::{Harness, Installation, Program, Protocol}, ides::IdeApp};
use rd_store::{Store, Table};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};
use tokio::runtime::Handle;

#[cfg(test)]
mod onboarding;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub installation: Installation,
    /// Empty means the CLI's own default. It is never replaced by another provider.
    pub model: String,
}

impl Choice {
    /// Keep one route without retaining the entire model catalog or environment summary.
    pub(crate) fn new(item: &Installation, model: &str) -> Self {
        Self {
            installation: Installation {
                kind: item.kind,
                program: item.program.clone(),
                default_model: item.default_model.clone(),
                models: Vec::new(),
                config: item.config.clone(),
                profile: item.profile.clone(),
                environment: Vec::new(),
            },
            model: model.into(),
        }
    }

    /// Read only the existing desktop consent record, never the CLI's settings or credentials.
    pub(crate) fn stored_effort(&self, store: &Store, global: bool) -> Result<ReasoningEffort> {
        let prefs = Preferences::load(store)?;
        let opt = prefs.enabled(&self.installation).ok_or_else(missing)?;
        if !opt.models.contains(&self.model)
            || (global && !prefs.chosen.as_ref().is_some_and(|s| s.matches(&self.installation) && s.model == self.model))
        {
            return Err(missing());
        }
        Ok(opt.efforts.get(&self.model).copied().unwrap_or_default())
    }

    pub(crate) fn check_stored(&self, store: &Store, expected: ReasoningEffort, global: bool) -> Result<()> {
        if self.stored_effort(store, global)? != expected {
            return Err(changed_effort());
        }
        Ok(())
    }

    pub fn entry(&self) -> &std::path::Path {
        let p = &self.installation.program;
        p.script.as_deref().unwrap_or(&p.exe)
    }

    pub fn label(&self) -> String {
        let item = &self.installation;
        let model = if self.model.is_empty() {
            tr!("Chosen by CLI", "由命令行工具选择")
        } else {
            &self.model
        };
        format!("{} · {model}", item.kind.name())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Selection {
    kind: Harness,
    program: Program,
    #[serde(default)]
    profile: Option<BTreeMap<String, String>>,
    model: String,
}

impl Selection {
    fn matches(&self, i: &Installation) -> bool {
        self.kind == i.kind && self.program == i.program
            && self.profile.as_ref().is_none_or(|profile| profile == &i.profile)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct OptIn {
    program: Program,
    // Older explicit selections did not store profile overrides. Bind on first sight.
    profile: Option<BTreeMap<String, String>>,
    enabled: bool,
    models: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    efforts: BTreeMap<String, ReasoningEffort>,
}

impl OptIn {
    fn matches(&self, item: &Installation) -> bool {
        self.program == item.program && self.profile.as_ref().is_none_or(|p| p == &item.profile)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Preferences {
    chosen: Option<Selection>,
    #[serde(default)]
    agents: BTreeMap<Harness, OptIn>,
}

const KEY: &str = "local-harnesses-v1";
pub(crate) const MUSE: &str = "opencode-go/muse-ember-1.1";
const REFRESH: Duration = Duration::from_secs(300);

impl Preferences {
    fn load(store: &Store) -> Result<Self> {
        let mut prefs = store.get::<Self>(Table::Session, "desktop", KEY)?.unwrap_or_default();
        // v1's list of browsed paths was never an opt-in. Migrate only its explicit route.
        if prefs.agents.is_empty() && let Some(chosen) = &prefs.chosen {
            prefs.agents.insert(chosen.kind, OptIn {
                program: chosen.program.clone(),
                profile: None,
                enabled: true,
                models: BTreeSet::from([chosen.model.clone()]),
                efforts: BTreeMap::new(),
            });
        }
        if let Some(chosen) = &mut prefs.chosen && chosen.profile.is_none()
            && let Some(opt) = prefs.agents.get(&chosen.kind) && opt.program == chosen.program
        {
            chosen.profile.clone_from(&opt.profile);
        }
        Ok(prefs)
    }

    fn save(&self, store: &Store) -> Result<()> {
        store.put(Table::Session, "desktop", KEY, self)
    }

    fn enabled(&self, item: &Installation) -> Option<&OptIn> {
        self.agents.get(&item.kind).filter(|opt| opt.enabled && opt.matches(item))
    }
}

/// Interactive shells do not require a model, but still require the exact opted-in CLI.
pub(crate) fn check_interactive(store: &Store, item: &Installation) -> Result<()> {
    Preferences::load(store)?.enabled(item).map(|_| ()).ok_or_else(missing)
}

type Origins = BTreeMap<Harness, Vec<&'static str>>;

#[derive(Debug)]
struct Scan {
    installed: Vec<Installation>,
    origins: Origins,
    tools: Vec<IdeApp>,
    invalid: Vec<OpenApp>,
}

fn merge_ides(current: &mut Vec<IdeApp>, found: Vec<IdeApp>, invalid: &[OpenApp]) {
    // Do not overwrite a manual pick, including one made while this scan was running.
    current.retain(|ide| !invalid.contains(&ide.app));
    for ide in found {
        if !current.iter().any(|old| old.app.adapter() == ide.app.adapter()) {
            current.push(ide);
        }
    }
}

#[derive(Default)]
pub struct Catalog {
    prefs: Preferences,
    installed: Vec<Installation>,
    origins: Origins,
    choices: Vec<Choice>,
    active: Option<usize>,
    started: bool,
    queued: bool,
    scanned: Option<Instant>,
    preference_error: Option<String>,
    error: Option<String>,
    inventory: BTreeMap<Harness, (Program, BTreeMap<String, String>)>,
    rx: Option<Receiver<Scan>>,
}

fn changed_effort() -> DeskError {
    DeskError::Conflict(tr!(
        "The reasoning setting changed. Review this request again.",
        "推理强度已变更，请重新核对本次请求。"
    ).into())
}

fn missing() -> DeskError {
    DeskError::Missing(tr!(
        "The selected agent or model is unavailable. Enable a model in Models & API.",
        "所选工具或模型不可用。请在“模型与 API”中启用模型。"
    ).into())
}

impl Catalog {
    pub fn installations(&self) -> &[Installation] { &self.installed }
    pub fn choices(&self) -> &[Choice] { &self.choices }
    pub fn selected(&self) -> Option<&Choice> { self.active.map(|i| &self.choices[i]) }
    pub fn busy(&self) -> bool { self.queued || self.rx.is_some() }
    pub fn error(&self) -> Option<&str> { self.preference_error.as_deref().or(self.error.as_deref()) }

    /// The exact program and its current profile must still be present and opted in.
    pub fn enabled(&self, item: &Installation) -> bool {
        self.preference_error.is_none() && self.prefs.enabled(item).is_some()
            && self.installed.iter().any(|i| {
                i.kind == item.kind && i.program == item.program && i.profile == item.profile
            })
    }

    pub(crate) fn model_enabled(&self, item: &Installation, id: &str) -> bool {
        self.prefs.enabled(item).is_some_and(|opt| opt.models.contains(id))
    }

    pub(crate) fn efforts(&self, choice: &Choice) -> &'static [ReasoningEffort] {
        Protocol::efforts(choice.installation.kind, &choice.model)
    }

    pub(crate) fn effort(&self, choice: &Choice) -> ReasoningEffort {
        self.prefs.enabled(&choice.installation)
            .and_then(|opt| opt.efforts.get(&choice.model)).copied().unwrap_or_default()
    }

    pub(crate) fn set_effort(&mut self, choice: &Choice, effort: ReasoningEffort, store: &Store) -> Result<()> {
        if !self.choices.contains(choice) || !self.efforts(choice).contains(&effort) {
            return Err(missing());
        }
        if self.effort(choice) == effort { return Ok(()); }
        let mut next = self.prefs.clone();
        let opt = next.agents.get_mut(&choice.installation.kind).ok_or_else(missing)?;
        if effort == ReasoningEffort::Default {
            opt.efforts.remove(&choice.model);
        } else {
            opt.efforts.insert(choice.model.clone(), effort);
        }
        self.commit(next, store)
    }

    fn current(&self, item: &Installation) -> Result<&Installation> {
        if self.preference_error.is_some() { return Err(missing()); }
        self.installed.iter().find(|i| {
            i.kind == item.kind && i.program == item.program && i.profile == item.profile
        }).ok_or_else(missing)
    }

    /// One explicitly requested read. This does not enable a CLI or restore a previous selection.
    pub(crate) fn allow_inventory(&mut self, item: &Installation, _store: &Store) -> Result<()> {
        self.current(item)?;
        if !Protocol::supports(item.kind) { return Err(missing()); }
        self.inventory.insert(item.kind, (item.program.clone(), item.profile.clone()));
        self.queued = true;
        Ok(())
    }

    pub(crate) fn model_source(&self, kind: Harness, row: usize) -> Option<&'static str> {
        self.origins.get(&kind)?.get(row).copied()
    }

    /// Revoking an account or model blocks sends, never authorizes a switch to API.
    pub fn requested(&self) -> bool {
        self.preference_error.is_some() || self.prefs.chosen.is_some()
    }

    /// A missing manually selected CLI is not permission to use the default API.
    pub fn resolve(&self) -> Result<Option<&Choice>> {
        if self.requested() && self.selected().is_none() { return Err(missing()); }
        Ok(self.selected())
    }

    fn reindex(&mut self) {
        self.choices.clear();
        self.active = None;
        if self.preference_error.is_some() { return; }
        for item in &self.installed {
            let Some(opt) = self.prefs.enabled(item) else { continue };
            if !Protocol::supports(item.kind) { continue; }
            for model in &opt.models {
                if (!model.is_empty() && !item.models.contains(model))
                    || Protocol::spec(item.kind, model).is_err()
                    || rd_research::protect_secrets(model).is_err()
                {
                    continue;
                }
                if self.prefs.chosen.as_ref().is_some_and(|s| s.matches(item) && &s.model == model) {
                    self.active = Some(self.choices.len());
                }
                self.choices.push(Choice::new(item, model));
            }
        }
    }

    fn commit(&mut self, next: Preferences, store: &Store) -> Result<()> {
        next.save(store)?;
        self.prefs = next;
        self.preference_error = None;
        self.error = None;
        self.reindex();
        Ok(())
    }

    pub fn choose(&mut self, choice: Option<Choice>, store: &Store) -> Result<()> {
        let mut next = self.prefs.clone();
        next.chosen = match choice {
            Some(c) if self.choices.contains(&c) => Some(Selection {
                kind: c.installation.kind, program: c.installation.program,
                profile: Some(c.installation.profile), model: c.model,
            }),
            Some(_) => return Err(missing()),
            None => None,
        };
        self.commit(next, store)
    }

    /// Opting in permits catalog updates, not activation of a model or default.
    pub(crate) fn set_agent(&mut self, kind: Harness, on: bool, store: &Store) -> Result<()> {
        if self.preference_error.is_some() { return Err(missing()); }
        let item = self.installed.iter().find(|i| i.kind == kind).ok_or_else(missing)?;
        let mut next = self.prefs.clone();
        if on && next.agents.get(&kind).is_none_or(|opt| !opt.matches(item)) {
            next.agents.insert(kind, OptIn {
                program: item.program.clone(),
                profile: Some(item.profile.clone()),
                enabled: true,
                models: BTreeSet::new(),
                efforts: BTreeMap::new(),
            });
        } else {
            next.agents.get_mut(&kind).ok_or_else(missing)?.enabled = on;
        }
        self.commit(next, store)?;
        if on {
            self.queued = true;
        } else {
            self.inventory.remove(&kind);
            // A subsequent opt-in must not revive a stale cached list before the new scan.
            if let Some(item) = self.installed.iter_mut().find(|i| i.kind == kind) {
                item.models.clear();
                item.default_model = None;
                item.config = None;
                item.environment.clear();
            }
            self.origins.remove(&kind);
        }
        Ok(())
    }

    pub(crate) fn set_model(&mut self, kind: Harness, id: &str, on: bool, store: &Store) -> Result<()> {
        let item = self.installed.iter().find(|i| i.kind == kind).ok_or_else(missing)?;
        if !self.enabled(item) || !Protocol::supports(kind) { return Err(missing()); }
        let mut next = self.prefs.clone();
        let opt = next.agents.get_mut(&kind).ok_or_else(missing)?;
        if on {
            // Delegation is an explicit action, never a fake discovered model.
            if !(id.is_empty() && item.models.is_empty()) && !item.models.iter().any(|s| s == id) {
                return Err(missing());
            }
            Protocol::spec(kind, id)?;
            rd_research::protect_secrets(id)?;
            opt.models.insert(id.to_owned());
        } else {
            opt.models.remove(id);
        }
        self.commit(next, store)
    }

    /// Queue one scan. `tick` takes the actual IDE snapshot when the worker starts.
    pub fn refresh(&mut self, ctx: &Context, _runtime: &Handle) {
        self.queued = true;
        ctx.request_repaint();
    }

    fn launch(&mut self, ctx: &Context, runtime: &Handle, ides: &[IdeApp]) {
        let (tx, rx) = mpsc::sync_channel(1);
        self.rx = Some(rx);
        let check_tools = std::mem::take(&mut self.queued);
        let previous = check_tools.then(|| ides.iter().map(|ide| ide.app.clone()).collect::<Vec<_>>());
        let mut preferred: BTreeMap<_, _> = self.prefs.agents.iter()
            .map(|(&kind, opt)| (kind, opt.program.clone())).collect();
        let mut enabled: BTreeMap<_, _> = self.prefs.agents.iter()
            .filter(|(_, opt)| opt.enabled)
            .map(|(&kind, opt)| (kind, opt.profile.clone())).collect();
        for (kind, (program, profile)) in std::mem::take(&mut self.inventory) {
            preferred.insert(kind, program);
            enabled.insert(kind, Some(profile));
        }
        let wake = ctx.clone();
        runtime.spawn_blocking(move || {
            let mut installed = Installation::candidates(&preferred);
            let mut origins = BTreeMap::new();
            for item in &mut installed {
                if preferred.get(&item.kind) == Some(&item.program)
                    && let Some(profile) = enabled.get(&item.kind)
                    && profile.as_ref().is_none_or(|p| p == &item.profile)
                {
                    let kind = item.kind;
                    let mut sources = item.refresh_models();
                    if Protocol::supports(kind) {
                        let mut read = 0;
                        let mut kept = 0;
                        item.models.retain(|id| {
                            let usable = Protocol::spec(kind, id).is_ok()
                                && rd_research::protect_secrets(id).is_ok();
                            if usable {
                                sources[kept] = sources[read];
                                kept += 1;
                            }
                            read += 1;
                            usable
                        });
                        sources.truncate(kept);
                        if let Some(default) = item.default_model.as_ref()
                            && let Some(index) = item.models.iter().position(|s| s == default)
                        {
                            item.models[..=index].rotate_right(1);
                            sources[..=index].rotate_right(1);
                        }
                    }
                    origins.insert(kind, sources);
                }
            }
            let (tools, invalid) = if let Some(previous) = previous {
                let invalid = previous.into_iter().filter(|app| app.validate().is_err()).collect();
                (rd_platform::ides::discover(), invalid)
            } else {
                (Vec::new(), Vec::new())
            };
            let _ = tx.send(Scan { installed, origins, tools, invalid });
            wake.request_repaint();
        });
    }

    /// Inventory runs off the UI thread. Only one result can be outstanding.
    pub fn tick(&mut self, ctx: &Context, runtime: &Handle, store: &Store, ides: &mut Vec<IdeApp>) {
        if !self.started {
            self.started = true;
            match Preferences::load(store) {
                Ok(saved) => self.prefs = saved,
                Err(e) => self.preference_error = Some(e.to_string()),
            }
            self.refresh(ctx, runtime);
        }
        if let Some(rx) = &self.rx {
            let scan = match rx.try_recv() {
                Ok(scan) => scan,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.error = Some(tr!("Discovery interrupted", "检测中断").into());
                    self.scanned = Some(Instant::now());
                    ctx.request_repaint_after(REFRESH);
                    return;
                }
            };
            self.rx = None;
            self.scanned = Some(Instant::now());
            self.error = None;
            merge_ides(ides, scan.tools, &scan.invalid);
            self.installed = scan.installed;
            self.origins = scan.origins;
            if self.preference_error.is_none() {
                for item in &self.installed {
                    if let Some(opt) = self.prefs.agents.get_mut(&item.kind)
                        && opt.profile.is_none() && opt.program == item.program
                    {
                        opt.profile = Some(item.profile.clone());
                        if let Some(chosen) = &mut self.prefs.chosen
                            && chosen.profile.is_none() && chosen.matches(item)
                        {
                            chosen.profile = Some(item.profile.clone());
                        }
                        if let Err(error) = self.prefs.save(store) {
                            self.preference_error = Some(error.to_string());
                        }
                        break;
                    }
                }
            }
            self.reindex();
            ctx.request_repaint_after(REFRESH);
        }
        if self.queued || self.scanned.is_some_and(|t| t.elapsed() >= REFRESH) {
            self.launch(ctx, runtime, ides);
        }
    }
}

/// Background handoff preparation never carries a prompt or a project file.
pub(crate) enum Prepared {
    Console(rd_platform::HarnessSession),
    Ide(RootId, IdeApp),
}

pub(crate) struct NativeRequest {
    pub scope: Scope,
    pub reply: Receiver<Result<Prepared>>,
}

fn blocking<T: Send + 'static>(cx: &Desk, ctx: &Context, work: impl FnOnce() -> Result<T> + Send + 'static) -> Receiver<Result<T>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let repaint = ctx.clone();
    cx.runtime.spawn_blocking(move || {
        let _ = tx.send(work());
        repaint.request_repaint();
    });
    rx
}

impl NativeRequest {
    pub fn console(cx: &Desk, ctx: &Context, choice: Choice) -> Self {
        let data = cx.store.root().to_path_buf();
        let roots = cx.roots.clone();
        let allowed = choice.model.is_empty() && cx.agents.enabled(&choice.installation);
        let reply = blocking(cx, ctx, move || {
            if !allowed { return Err(missing()); }
            rd_platform::HarnessSession::interactive(&roots, &data, &choice.installation).map(Prepared::Console)
        });
        Self { scope: cx.scope(), reply }
    }

    pub fn ide(cx: &Desk, ctx: &Context, root: RootId) -> Self {
        let reply = blocking(cx, ctx, move || {
            let path = rfd::FileDialog::new().set_title(tr!("Choose an IDE", "选择开发环境"))
                .add_filter("IDE", &["exe"]).pick_file().ok_or(DeskError::Cancelled)?;
            Ok(Prepared::Ide(root, rd_platform::ides::inspect(&path)?))
        });
        Self { scope: cx.scope(), reply }
    }
}

pub(crate) fn open_console(session: rd_platform::HarnessSession, cx: &Desk, ctx: &Context, permit: rd_platform::Permit) -> Receiver<Result<String>> {
    let roots = cx.roots.clone();
    let launch = session.launch();
    let allowed = cx.agents.installations().iter().any(|item| {
        cx.agents.enabled(item) && item.program.exe == launch.exe && item.profile == launch.env
            && item.program.script.as_ref().is_none_or(|script| {
                launch.args.first().is_some_and(|entry| std::path::Path::new(entry) == script)
            })
    });
    blocking(cx, ctx, move || {
        if !allowed { return Err(missing()); }
        let console = session.open(&roots, permit)?;
        // The terminal belongs to the user, not to the Tokio shutdown barrier.
        if std::thread::Builder::new().spawn(move || { let _ = console.wait(); }).is_err() {
            return Ok(tr!("Console opened. Its temporary directory could not be scheduled for cleanup.", "终端已打开，无法安排清理临时目录。").into());
        }
        Ok(String::new())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn example(kind: Harness, name: &str) -> Installation {
        Installation {
            kind,
            program: Program { exe: PathBuf::from(name), script: None },
            models: vec!["first".into(), "second".into()],
            default_model: Some("first".into()),
            config: None,
            profile: Default::default(),
            environment: Vec::new(),
        }
    }

    #[test]
    fn embedded_cli_review_cannot_survive_revocation_or_an_entry_change() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-opt-in-").tempdir()?;
        let store = Store::open(dir.path())?;
        let item = example(Harness::Claude, "cli/claude.exe");
        let mut catalog = Catalog { installed: vec![item.clone()], ..Default::default() };
        assert!(check_interactive(&store, &item).is_err());
        catalog.set_agent(item.kind, true, &store)?;
        check_interactive(&store, &item)?;
        let other = example(item.kind, "elsewhere/claude.exe");
        assert!(check_interactive(&store, &other).is_err());
        let mut different = item.clone();
        different.profile.insert("CLAUDE_CONFIG_DIR".into(), "different".into());
        assert!(check_interactive(&store, &different).is_err());
        catalog.set_agent(item.kind, false, &store)?;
        assert!(check_interactive(&store, &item).is_err());
        Ok(())
    }

    #[test]
    fn reasoning_effort_and_opt_in_are_bound_to_profile_and_model() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-effort-cli-").tempdir()?;
        let store = Store::open(dir.path())?;
        let mut item = example(Harness::Omp, "omp.exe");
        item.models.push(MUSE.into());
        let mut catalog = Catalog {
            installed: vec![item.clone()], prefs: Preferences::load(&store)?, ..Default::default()
        };
        let muse = Choice::new(&item, MUSE);
        catalog.allow_inventory(&item, &store)?;
        assert!(catalog.choices().is_empty() && !catalog.enabled(&item));
        let mut other = muse.clone();
        other.installation.profile.insert("OMP_PROFILE".into(), "other".into());
        catalog.set_agent(item.kind, true, &store)?;
        catalog.set_model(item.kind, "first", true, &store)?;
        let first = Choice::new(&item, "first");
        catalog.choose(Some(first.clone()), &store)?;
        catalog.set_model(item.kind, MUSE, true, &store)?;
        assert!(catalog.choose(Some(other.clone()), &store).is_err());
        let selected = muse.clone();
        assert_eq!(catalog.resolve()?, Some(&first));
        assert!(catalog.set_effort(&first, ReasoningEffort::High, &store).is_err());
        catalog.set_effort(&selected, ReasoningEffort::Max, &store)?;
        catalog.prefs = Preferences::load(&store)?;
        assert_eq!(catalog.effort(&selected), ReasoningEffort::Max);
        assert_eq!(catalog.effort(&other), ReasoningEffort::Default);
        assert_eq!(catalog.effort(&first), ReasoningEffort::Default);
        assert!(muse.check_stored(&store, ReasoningEffort::Max, true).is_err());
        muse.check_stored(&store, ReasoningEffort::Max, false)?;
        catalog.set_effort(&selected, ReasoningEffort::Medium, &store)?;
        assert!(muse.check_stored(&store, ReasoningEffort::Max, false).is_err());
        catalog.set_model(Harness::Omp, MUSE, false, &store)?;
        assert!(muse.check_stored(&store, ReasoningEffort::Medium, false).is_err());
        Ok(())
    }

    #[test]
    fn only_opted_in_models_from_the_same_source_can_be_used() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-agent-switches-").tempdir()?;
        let store = Store::open(dir.path())?;
        let kind = Harness::Codex;
        let item = example(kind, "original/codex.exe");
        let mut catalog = Catalog { installed: vec![item.clone()], ..Default::default() };
        catalog.reindex();
        assert!(!catalog.requested());
        assert!(catalog.choices().is_empty());
        assert!(catalog.set_model(kind, "first", true, &store).is_err());
        catalog.set_agent(kind, true, &store)?;
        assert!(catalog.choices().is_empty());
        assert!(catalog.set_model(kind, "unlisted", true, &store).is_err());
        assert!(catalog.set_model(kind, "", true, &store).is_err());
        catalog.set_model(kind, "first", true, &store)?;
        assert!(catalog.resolve()?.is_none());
        catalog.choose(Some(Choice::new(&item, "first")), &store)?;
        let first = catalog.resolve()?.unwrap().clone();
        assert_eq!(first.model, "first");
        catalog.set_model(kind, "second", true, &store)?;
        assert_eq!(catalog.choices().len(), 2);
        assert_eq!(catalog.resolve()?, Some(&first));
        catalog.set_model(kind, "first", false, &store)?;
        assert!(catalog.resolve().is_err());
        assert!(catalog.choose(Some(first), &store).is_err());
        catalog.choose(Some(Choice::new(&item, "second")), &store)?;
        assert_eq!(catalog.choices(), std::slice::from_ref(catalog.resolve()?.unwrap()));
        assert_eq!(catalog.selected().unwrap().model, "second");
        catalog.prefs = Preferences::load(&store)?;
        catalog.installed[0].models.retain(|model| model != "second");
        catalog.reindex();
        assert!(catalog.requested() && catalog.choices().is_empty());
        assert!(catalog.resolve().is_err());
        catalog.installed = vec![example(kind, "another/codex.exe")];
        catalog.reindex();
        assert!(!catalog.enabled(&catalog.installed[0]));
        assert!(catalog.resolve().is_err());
        catalog.installed = vec![item.clone()];
        catalog.installed[0].profile.insert("CODEX_HOME".into(), "another".into());
        catalog.reindex();
        assert!(catalog.resolve().is_err());
        catalog.set_agent(kind, true, &store)?;
        catalog.set_model(kind, "second", true, &store)?;
        assert!(catalog.resolve().is_err());
        catalog.installed = vec![item];
        catalog.set_agent(kind, true, &store)?;
        catalog.set_model(kind, "second", true, &store)?;
        catalog.reindex();
        assert_eq!(catalog.resolve()?.unwrap().model, "second");
        catalog.set_agent(kind, false, &store)?;
        assert!(catalog.requested() && catalog.resolve().is_err());
        assert!(catalog.choices().is_empty());
        catalog.choose(None, &store)?;
        assert!(catalog.resolve()?.is_none());
        Ok(())
    }

    #[test]
    fn legacy_explicit_model_migrates_without_enabling_other_models_or_installs() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-agent-legacy-").tempdir()?;
        let store = Store::open(dir.path())?;
        let item = example(Harness::Claude, "custom/claude.exe");
        store.put(Table::Session, "desktop", KEY, &serde_json::json!({
            "chosen":{"kind":"Claude","program":item.program,"model":"second"},
            "manual":[["Codex","other/codex.exe"]]
        }))?;
        let mut catalog = Catalog {
            installed: vec![item, example(Harness::Codex, "other/codex.exe")],
            prefs: Preferences::load(&store)?,
            ..Default::default()
        };
        catalog.reindex();
        assert_eq!(catalog.choices().len(), 1);
        assert_eq!(catalog.resolve()?.unwrap().label(), "Claude Code · second");
        assert!(!catalog.enabled(&catalog.installed[1]));
        Ok(())
    }

    #[test]
    fn refreshing_a_real_local_catalog_revokes_missing_ids_without_switching_routes() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-test-catalog-").tempdir()?;
        let store = Store::open(dir.path())?;
        let kind = Harness::Codex;
        let mut item = example(kind, "codex.exe");
        item.profile.insert("CODEX_HOME".into(), dir.path().display().to_string());
        let cache = dir.path().join("models_cache.json");
        std::fs::write(&cache, r#"{"models":[{"slug":"initial"},{"slug":"other","visibility":"hide"}]}"#)?;
        assert_eq!(item.refresh_models(), ["models_cache.json"]);
        assert_eq!(item.models, ["initial"]);
        let mut catalog = Catalog { installed: vec![item], ..Default::default() };
        catalog.set_agent(kind, true, &store)?;
        catalog.set_model(kind, "initial", true, &store)?;
        catalog.choose(Some(Choice::new(&catalog.installed[0], "initial")), &store)?;
        std::fs::write(cache, r#"{"models":[{"slug":"replacement"}]}"#)?;
        assert_eq!(catalog.installed[0].refresh_models(), ["models_cache.json"]);
        catalog.reindex();
        assert!(catalog.requested() && catalog.resolve().is_err());
        assert!(catalog.choices().is_empty());
        catalog.set_model(kind, "replacement", true, &store)?;
        assert!(catalog.resolve().is_err());
        catalog.choose(Some(Choice::new(&catalog.installed[0], "replacement")), &store)?;
        assert_eq!(catalog.resolve()?.unwrap().model, "replacement");
        Ok(())
    }

    #[test]
    fn console_only_opt_in_never_grants_an_inference_route() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-agent-console-").tempdir()?;
        let store = Store::open(dir.path())?;
        for kind in [Harness::Dsh, Harness::Antigravity] {
            let item = example(kind, kind.command());
            let mut catalog = Catalog { installed: vec![item.clone()], ..Default::default() };
            catalog.set_agent(kind, true, &store)?;
            assert!(catalog.enabled(&item));
            assert!(catalog.set_model(kind, "first", true, &store).is_err());
            assert!(catalog.resolve()?.is_none() && catalog.choices().is_empty());
            catalog.set_agent(kind, false, &store)?;
            assert!(!catalog.enabled(&item));
        }
        Ok(())
    }

    #[test]
    fn rescan_does_not_replace_a_custom_ide_or_a_newer_pick() {
        use rd_platform::{OpenAdapter, OpenApp};
        let app = |name: &str| IdeApp {
            name: "VS Code",
            app: OpenApp::Program { exe: PathBuf::from(name), adapter: OpenAdapter::VsCode },
        };
        let mut current = vec![app("custom/Code.exe")];
        merge_ides(&mut current, vec![app("auto/Code.exe")], &[]);
        assert_eq!(current[0].app, app("custom/Code.exe").app);
        let removed = current[0].app.clone();
        current[0] = app("new/Code.exe");
        merge_ides(&mut current, vec![app("auto/Code.exe")], std::slice::from_ref(&removed));
        assert_eq!(current[0].app, app("new/Code.exe").app);
        let removed = current[0].app.clone();
        merge_ides(&mut current, vec![app("auto/Code.exe")], &[removed]);
        assert_eq!(current[0].app, app("auto/Code.exe").app);
    }

    #[test]
    fn an_unreadable_or_missing_cli_never_picks_an_api_implicitly() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-agent-settings-").tempdir()?;
        let store = Store::open(dir.path())?;
        store.put(Table::Session, "desktop", KEY, &"unreadable")?;
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let exe = dir.path().join("claude.exe");
        let item = Installation {
            kind: Harness::Claude, program: Program { exe: exe.clone(), script: None },
            models: Vec::new(), config: None, default_model: None, profile: Default::default(),
            environment: Vec::new(),
        };
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Scan { installed: vec![item], origins: Origins::new(), tools: Vec::new(), invalid: Vec::new() }).unwrap();
        let mut catalog = Catalog {
            started: true, preference_error: Some("unreadable".into()), rx: Some(rx), ..Default::default()
        };
        catalog.tick(&Context::default(), runtime.handle(), &store, &mut Vec::new());
        assert!(catalog.resolve().is_err());
        assert_eq!(catalog.error(), Some("unreadable"));
        assert_eq!(store.get::<String>(Table::Session, "desktop", KEY)?.as_deref(), Some("unreadable"));
        catalog.choose(None, &store)?;
        assert!(catalog.resolve()?.is_none());
        catalog.prefs.chosen = Some(Selection {
            kind: Harness::Claude, program: Program { exe: dir.path().join("gone/claude.exe"), script: None },
            profile: None, model: "sonnet".into(),
        });
        catalog.reindex();
        assert!(catalog.resolve().is_err());
        Ok(())
    }
}
