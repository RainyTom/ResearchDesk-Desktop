//! One review per batch. Only an explicit project range includes its brief, never agent actions.
pub(crate) mod protocol;
#[cfg(test)]
mod tests;

use crate::{
    desk::Desk,
    flow::{agents::Choice, models::Engine, research::{agent::{Route, same_cli}, steering::{Binding, Guide}}},
};
use rd_core::{
    DeskError, Disclosure, Effect, Message, ModelRequest, PaperId, ProjectId, Purpose, Result, Revision,
    ReasoningEffort, RouteSnapshot, WorkspaceId, tr, trf,
};
use rd_platform::{Permit, Roots, agents::Turn};
use rd_research::protect_secrets;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const LIBRARY: ProjectId = ProjectId(uuid::Uuid::nil());

use super::passages::Passage;
use crate::flow::meter;
use crate::flow::methods::TurnScope;
/// Explicit library dialogue and bibliographic selection; no implicit retrieval.
#[derive(Clone)]
pub(crate) struct Input {
    pub query: String,
    pub organize: bool,
    pub history: Vec<Message>,
    pub papers: Vec<Record>,
    pub evidence: Vec<Passage>,
}

/// The local identifier is used for correlation only, never as model input.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Record {
    pub id: PaperId,
    pub title: String,
    pub authors: String,
    pub year: String,
    pub venue: String,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
}

/// Additions for review, without any authorization to edit a paper.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub id: PaperId,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Clone)]
pub(crate) enum Reply {
    Answer(String),
    /// A clean answer plus a validated suggestion kept out of the text, so
    /// masking and storage never carry the control marker.
    Proposed {
        text: String,
        call: protocol::steward::Call,
    },
    Organized(Vec<Suggestion>),
}

#[derive(Clone)]
enum Destination {
    Api { engine: Engine, route: RouteSnapshot },
    Cli { choice: Choice, roots: Roots, store: rd_store::Store },
}

/// Frozen global default. An unavailable selected CLI must not fall through to the API.
#[derive(Clone)]
pub(crate) struct Target {
    workspace: WorkspaceId,
    label: String,
    effort: ReasoningEffort,
    destination: Destination,
    route: Route,
    project: Option<(ProjectId, String, rd_store::Store)>,
    include_brief: bool,
    project_route: bool,
    methods: crate::flow::methods::Bundle,
}

fn stale() -> DeskError {
    DeskError::Conflict(tr!(
        "The library, model or approved request changed. Review this request again.",
        "文献库、模型或已批准的请求已变化，请重新核对本次请求。"
    ).into())
}

fn request_digest(request: &ModelRequest) -> Result<Revision> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, request)?;
    Ok(Revision(hash.finalize().into()))
}

#[cfg(test)]
impl Input {
    pub(crate) fn request_bytes(self) -> Result<usize> {
        let (request, _) = self.batches()?.pop().ok_or_else(stale)?;
        Ok(serde_json::to_vec(&request)?.len())
    }
}

impl Target {
    pub(crate) fn resolve(cx: &Desk) -> Result<Self> {
        Self::for_chat(cx, &Route::Default, false)
    }

    /// Library overrides never change the saved choice or inherit the open project's model.
    pub(crate) fn for_chat(cx: &Desk, selected: &Route, bind: bool) -> Result<Self> {
        Self::resolve_in(cx, selected, bind, false)
    }

    /// An independent review uses the current chat route, but receives no project brief or tools.
    pub(crate) fn reviewer(cx: &Desk, selected: &Route, project: bool) -> Result<Self> {
        Self::resolve_in(cx, selected, project, project)
    }

    fn resolve_in(cx: &Desk, selected: &Route, bind: bool, project_route: bool) -> Result<Self> {
        if bind && !cx.has_project() { return Err(stale()); }
        let choice = if project_route { selected.native(cx)? } else { selected.library_native(cx)? };
        let (label, effort, destination) = match choice {
            Some(choice) => (choice.label(), cx.agents.effort(choice), Destination::Cli {
                choice: choice.clone(),
                roots: cx.roots.clone(),
                store: cx.store.clone(),
            }),
            None => {
                let engine = cx.engine.as_ref().ok_or_else(|| DeskError::Missing(tr!(
                    "Choose the default Assistant model in Models & API.",
                    "请在“模型与 API”中选择默认研究助手模型。"
                ).into()))?;
                let scope = if project_route { cx.project_id } else { LIBRARY };
                let route = engine.resolve(Purpose::Research, scope, selected.api().cloned())?;
                (engine.label(&route), engine.reviewed_effort(&route)?, Destination::Api { engine: engine.clone(), route })
            }
        };
        let label = effort.annotate(label);
        protect_secrets(&label)?;
        Ok(Self { workspace: cx.workspace_id, label, effort, destination, route: selected.clone(),
            project: bind.then(|| (cx.project_id, cx.key(), cx.store.clone())), include_brief: false, project_route,
            methods: Default::default() })
    }

    /// Explicit library project range only. Keep the global model shown by the library.
    pub(crate) fn project(cx: &Desk) -> Result<Self> {
        let mut target = Self::for_chat(cx, &Route::Default, true)?;
        target.include_brief = true;
        Ok(target)
    }

    pub(crate) fn with_methods(mut self, methods: &crate::flow::methods::Bundle) -> Self {
        self.methods = methods.clone();
        self
    }

    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    /// Recheck the active global choice, including switches between transports.
    pub(crate) fn check(&self, cx: &Desk) -> Result<()> {
        if self.workspace != cx.workspace_id || self.project.as_ref().is_some_and(|(id, _, _)| {
            !cx.has_project() || *id != cx.project_id
        }) {
            return Err(stale());
        }
        let pick = if self.project_route { self.route.native(cx)? } else { self.route.library_native(cx)? };
        match (&self.destination, pick) {
            (Destination::Cli { choice, .. }, Some(current))
                if same_cli(choice, current) && self.effort == cx.agents.effort(current) => Ok(()),
            (Destination::Api { route, engine }, None) if engine.shares_store(&cx.store) => {
                let current = cx.engine.as_ref().ok_or_else(stale)?;
                let scope = if self.project_route { cx.project_id } else { LIBRARY };
                if current.resolve(Purpose::Research, scope, self.route.api().cloned())? != *route
                    || current.reviewed_effort(route)? != self.effort
                {
                    return Err(stale());
                }
                Ok(())
            }
            _ => Err(stale()),
        }
    }

    /// Build every preview before allowing the first approval. CLI hashing runs on a blocking worker.
    pub(crate) fn prepare(mut self, input: Input) -> Result<Vec<Prepared>> {
        self.methods = if input.organize {
            // The organizer has its own strict schema, even with saved chat preferences.
            Default::default()
        } else {
            self.methods.check_scope(self.project.as_ref().map(|p| p.0))?;
            let scope = if input.papers.len() > 1 {
                TurnScope::Comparison
            } else if !input.papers.is_empty() || !input.evidence.is_empty() {
                TurnScope::Reading
            } else if self.include_brief {
                TurnScope::Project
            } else {
                TurnScope::General
            };
            self.methods.for_turn(&input.query, scope)?
        };
        let guide = self.project.as_ref().map(|(id, key, store)| Guide::library(store, key, *id)).transpose()?;
        let question = meter::weights(&input.query);
        let compare = !input.organize && (input.papers.len() > 1 || input.evidence.len() > 1);
        let target = Arc::new(self);
        let purpose = if input.organize {
            tr!("Organize library", "整理文献库")
        } else {
            tr!("Library chat", "文献库对话")
        };
        // A named @project item binds the current project, not its entire brief.
        input.scoped_batches(guide.as_ref().filter(|_| target.include_brief))?.into_iter().map(|(mut request, expected)| {
            if compare { meter::table_hint(&mut request); }
            target.methods.apply(&mut request)?;
            let composition = meter::profile(&request, &target.methods, question);
            let label = target.label.clone();
            let (effect, frozen) = match &target.destination {
                Destination::Cli { choice, roots, store } => {
                    let prompt = serde_json::to_string_pretty(&request)?;
                    let turn = Turn::prepare_with_effort(
                        roots, store.root(), &choice.installation, &choice.model, target.effort, prompt,
                    )?;
                    (Effect::Run(turn.launch().clone()), Frozen::Cli(turn))
                }
                Destination::Api { route, .. } => {
                    let digest = request_digest(&request)?;
                    let disclosure = Disclosure {
                        route: route.clone(),
                        description: trf!(
                            "{label} · {purpose} · one request, only the messages below",
                            "{label} · {purpose} · 单次请求，仅发送下列消息"
                        ),
                        requests: vec![request],
                    };
                    (Effect::Send(disclosure), Frozen::Api(digest))
                }
            };
            Ok(Prepared {
                effect, label, target: target.clone(), frozen, expected, composition,
                binding: guide.as_ref().map(|g| g.binding),
            })
        }).collect()
    }
}

// The preview effect is public. Bind the original request independently so a changed preview
// cannot reinterpret another set of records under this batch's local paper IDs.
enum Frozen {
    Api(Revision),
    Cli(Turn),
}

/// Mask a decoded reply. A proposal whose text was rewritten or whose values
/// echo private instructions is downgraded to a plain answer; the validated
/// call itself never passes through the text mask.
fn apply_mask(reply: Reply, methods: &crate::flow::methods::Bundle) -> Reply {
    match reply {
        Reply::Answer(mut text) => {
            methods.mask_output(&mut text);
            Reply::Answer(text)
        }
        Reply::Proposed { mut text, call } => {
            let masked = methods.mask_output(&mut text);
            let echoed = call
                .values()
                .iter()
                .any(|value| methods.contains_echo(value));
            if masked || echoed {
                Reply::Answer(text)
            } else {
                Reply::Proposed { text, call }
            }
        }
        other => other,
    }
}

/// One reviewable, single-use exchange. Only the controller can stage and decide the effect.
pub(crate) struct Prepared {
    pub composition: rd_core::ContextParts,
    pub effect: Effect,
    pub label: String,
    target: Arc<Target>,
    frozen: Frozen,
    expected: protocol::Expected,
    binding: Option<Binding>,
}

impl Prepared {
    pub(crate) fn methods(&self) -> &crate::flow::methods::Bundle { &self.target.methods }

    /// CLI overrides are already in the launch manifest; API tickets freeze the native value here.
    pub(crate) fn stage(&self, gate: &rd_platform::Gate, scope: rd_core::Scope) -> rd_core::ProposalId {
        match self.frozen {
            Frozen::Api(_) => gate.stage_with_effort(scope, self.effect.clone(), self.target.effort),
            Frozen::Cli(_) => gate.stage(scope, self.effect.clone()),
        }
    }

    pub(crate) fn prompt(&self) -> Option<&str> {
        match &self.frozen {
            Frozen::Cli(turn) => Some(turn.prompt()),
            Frozen::Api(_) => None,
        }
    }

    pub(crate) fn check(&self, cx: &Desk) -> Result<()> {
        self.target.check(cx)
    }

    /// Re-resolve the visible chat selection as well as the originally frozen route.
    pub(crate) fn still_selected(&self, cx: &Desk, selected: &Route) -> Result<()> {
        self.check(cx)?;
        let next = Target::reviewer(cx, selected, self.target.project_route)?;
        let matches = match (&self.target.destination, &next.destination) {
            (Destination::Cli {choice, ..}, Destination::Cli {choice: new, ..}) => same_cli(choice,new),
            (Destination::Api {route, ..}, Destination::Api {route: new, ..}) => route == new,
            _ => false,
        };
        if !matches || self.target.effort != next.effort { return Err(stale()); }
        Ok(())
    }

    fn check_permit(&self, permit: &Permit) -> Result<()> {
        let scope = permit.scope();
        if scope.workspace_id != self.target.workspace || !scope.revisions.is_empty()
            || permit.effect() != &self.effect
        {
            return Err(stale());
        }
        let route_scope = if self.target.project_route { scope.project_id } else { LIBRARY };
        match (&self.target.project, self.binding) {
            (Some((id, _, store)), Some(binding)) if scope.project_id == *id => {
                binding.check_scope(scope)?;
                binding.check(store)?;
            }
            (None, None) if scope.project_id == LIBRARY => {}
            _ => return Err(stale()),
        }
        match (&self.target.destination, &self.frozen, permit.effect()) {
            (Destination::Cli { .. }, Frozen::Cli(turn), Effect::Run(run)) if run == turn.launch() => Ok(()),
            (Destination::Api { engine, route }, Frozen::Api(digest), Effect::Send(send)) => {
                let [request] = send.requests.as_slice() else { return Err(stale()) };
                if send.route != *route || request_digest(request)? != *digest
                    || permit.effort().unwrap_or_default() != self.target.effort
                    || engine.reviewed_effort(route)? != self.target.effort
                    || engine.resolve(Purpose::Research, route_scope, self.target.route.api().cloned())? != *route
                {
                    return Err(stale());
                }
                Ok(())
            }
            _ => Err(stale()),
        }
    }

    #[cfg(test)]
    pub(crate) async fn send(self, permit: Permit, cancel: CancellationToken) -> Result<Reply> {
        self.send_with_details(permit, cancel).await.map(|(reply, _)| reply)
    }

    /// Consume precisely the approved disclosure or stdin turn. Never retry or advance a batch.
    pub(crate) async fn send_with_details(
        self, permit: Permit, cancel: CancellationToken,
    ) -> Result<(Reply, rd_core::OutputDetails)> {
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        let (batch, permit, _method_pins) = tokio::task::spawn_blocking(move || {
            self.check_permit(&permit)?;
            let pins = if matches!(self.frozen, Frozen::Cli(_)) { self.target.methods.pin()? } else { Vec::new() };
            Ok::<_, DeskError>((self, permit, pins))
        }).await.map_err(|_| stale())??;
        if cancel.is_cancelled() { return Err(DeskError::Cancelled); }
        let (text, details) = match (&batch.target.destination, batch.frozen) {
            (Destination::Cli { .. }, Frozen::Cli(turn)) => {
                let target = batch.target.clone();
                turn.run_checked_with_details(permit, cancel.clone(), move || {
                    let Destination::Cli { store, choice, .. } = &target.destination else { return Err(stale()); };
                    if let Some(binding) = batch.binding { binding.check(store)?; }
                    choice.check_stored(store, target.effort, matches!(target.route, Route::Default))
                }).await?
            }
            (Destination::Api { engine, .. }, Frozen::Api(_)) => {
                let project = match (&batch.target.project, batch.binding) {
                    (Some((_, _, store)), Some(binding)) => Some((binding, store.clone())),
                    (None, None) => None,
                    _ => return Err(stale()),
                };
                let mut tickets = batch.target.methods.calls(project, permit)?;
                let ticket = tickets.pop().ok_or_else(stale)?;
                let reply = engine.complete(ticket, cancel.clone()).await?;
                (reply.text, reply.details)
            }
            _ => return Err(stale()),
        };
        if cancel.is_cancelled() {
            return Err(DeskError::Cancelled);
        }
        let reply = apply_mask(batch.expected.decode(text)?, &batch.target.methods);
        let details = meter::finish(details, false, batch.composition, &batch.target.methods);
        Ok((reply, details))
    }
}
