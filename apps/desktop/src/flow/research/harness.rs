//! Open a blank console. A local clipboard export and a user-picked JSON result are separate acts.
use super::{
    scope, stale,
    steering::{Binding, Guide, Phase},
    Sources,
};
use crate::desk::Desk;
use rd_core::*;
use rd_platform::{open_local_file, HarnessConsole, HarnessSession, Permit};
use rd_research::{
    model_request, parse_reply, protect_secrets, Action, Answer, Context, Goal, Origin,
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

/// A durable correlation key, not a credential, a provider assertion or an execution grant.
#[derive(Clone, Serialize, Deserialize)]
pub struct Provenance {
    id: Uuid,
    binding: Revision,
    pub(crate) executable: Revision,
    pub(crate) result: Option<Revision>,
}

impl Provenance {
    /// Must be echoed by the explicitly selected result, including after a restart.
    pub fn id(&self) -> Uuid {
        self.id
    }
}

/// Project and evidence snapshot captured by the desk, never supplied by the external program.
pub struct Request {
    io: Sources,
    scope: Scope,
    context: Arc<Context>,
    goal: Goal,
}

/// Holds checked files against writes and deletion through UI delivery and task persistence.
pub struct Delivery<T> {
    pub value: T,
    pub(crate) pins: Vec<File>,
    pub(crate) scope: Scope,
    pub(crate) context: Arc<Context>,
}

impl Request {
    /// Accept explicit sources only. No automatic search hits or directory expansion.
    pub fn capture(cx: &Desk, id: TaskId, goal: Goal, context: Arc<Context>) -> Result<Self> {
        if !cx.has_project() {
            return Err(DeskError::Denied(
                tr!(
                    "Choose a project before handing off to Assistant.",
                    "请选择研究课题，再交接研究助手"
                )
                .into(),
            ));
        }
        if context.project_id != cx.project_id {
            return Err(stale());
        }
        if context.items.is_empty()
            || context
                .items
                .iter()
                .any(|s| !matches!(s.origin, Origin::Selection | Origin::Editable))
        {
            return Err(DeskError::Denied(
                tr!("Select evidence or file lines, clear the search and turn off full-text extraction.", "请明确选择证据或文件行，清空检索词并关闭全文提证").into(),
            ));
        }
        let scope = scope(cx, id, context.items.iter().map(|s| &s.evidence))?;
        Ok(Self {
            io: Sources::from_desk(cx),
            scope,
            context,
            goal,
        })
    }

    fn binding(&self, guide: &Guide) -> Result<Revision> {
        Ok(Revision::of(&serde_json::to_vec(&(
            &self.scope,
            self.goal,
            &self.context,
            guide.binding.revision,
        ))?))
    }

    fn check(&self, h: &Provenance) -> Result<Guide> {
        let guide = Guide::project(&self.io)?;
        if h.binding != self.binding(&guide)? || h.result.is_some() {
            return Err(stale());
        }
        Ok(guide)
    }

    fn pin(&self) -> Result<Vec<File>> {
        // Hold text and run files *before* verifying hashes and ranges. Sources::verify already
        // returns pinned PDF handles. Include logs underlying excerpts from Markdown.
        let mut pins = Vec::new();
        for (file, _) in &self.scope.revisions {
            pins.push(open_local_file(&self.io.roots.resolve(file)?)?);
        }
        let mut seen = std::collections::HashSet::new();
        for item in &self.context.items {
            for source in
                std::iter::once(&item.evidence.source).chain(item.derived_runs.iter().flatten())
            {
                let Source::Run { id, stream, .. } = source else {
                    continue;
                };
                if !seen.insert((id, stream)) {
                    continue;
                }
                let run = self
                    .io
                    .store
                    .get::<rd_lab::Run>(rd_store::Table::Run, &self.io.key, &id.to_string())?
                    .ok_or_else(stale)?;
                let dir = run.directory(&self.io.store.root().join("runs"));
                let path = match stream {
                    Stream::Stdout => dir.join("stdout.log"),
                    Stream::Stderr => dir.join("stderr.log"),
                    Stream::Artifact(name) => dir.join("artifacts").join(name),
                };
                pins.push(open_local_file(&path)?);
            }
        }
        pins.extend(
            self.io
                .verify(self.context.items.iter().map(|s| &s.evidence))?,
        );
        self.io.verify_derived(&self.context)?;
        Ok(pins)
    }

    fn deliver<T>(self, value: T, binding: Binding) -> Result<Delivery<T>> {
        let pins = self.pin()?;
        binding.verify(&self.io, &self.scope)?;
        Ok(Delivery {
            value,
            pins,
            scope: self.scope,
            context: self.context,
        })
    }

    /// Check the local executable and current evidence. Never create a prompt or stage an attachment.
    pub fn prepare(self, exe: PathBuf) -> Result<Plan> {
        let session = HarnessSession::prepare(&self.io.roots, self.io.store.root(), exe)?;
        self.pin()?;
        let guide = Guide::project(&self.io)?;
        let provenance = Provenance {
            id: Uuid::new_v4(),
            binding: self.binding(&guide)?,
            executable: session.revision(),
            result: None,
        };
        Ok(Plan {
            request: self,
            session,
            provenance,
            binding: guide.binding,
        })
    }

    /// Build an exact local preview with opaque citation tokens. Never touch the clipboard here.
    pub fn preview(self, handoff: &Provenance, allow_run: bool) -> Result<Preview> {
        let guide = self.check(handoff)?;
        let mut request = model_request(&self.context, self.goal, allow_run)?;
        guide.research(&mut request, &self.context, Phase::Research(self.goal))?;
        let [message]: [Message; 1] = request.messages.try_into().map_err(|_| stale())?;
        let system = request.system.ok_or_else(stale)?;
        let text = format!(
            "{system}\n将上述 JSON 放在 answer 字段，至少引用一项材料。实验建议只给自变量，program 为 null、argv 为空。最终仅返回以下结构，不附代码围栏：\n{{\"handoff\":\"{}\",\"answer\":{{\"text\":\"回答 [S1]\",\"sources\":[\"S1\"],\"action\":null}}}}\n本轮材料：\n{}",
            handoff.id, message.content
        );
        Ok(Preview {
            request: self,
            text,
            binding: guide.binding,
        })
    }

    /// Read only the selected UTF-8 JSON file. Its contents can propose, never authorize, an effect.
    pub fn import(self, handoff: &Provenance, path: &Path) -> Result<Delivery<Imported>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Envelope {
            handoff: Uuid,
            answer: Answer,
        }
        const LIMIT: u64 = 512 * 1024;
        let guide = self.check(handoff)?;
        let invalid = || {
            DeskError::Protocol(
                tr!("Choose one JSON object for this round with handoff and an answer citing valid sources. Nothing was linked or run.", "请选择本轮单个 JSON 对象，包含 handoff 和带有效来源的 answer；未关联或执行").into(),
            )
        };
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        open_local_file(path)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(DeskError::Invalid(
                tr!(
                    "The reply file exceeds 512 KiB. Keep only this round’s JSON.",
                    "回传文件超过 512 KiB，请仅保留本轮 JSON"
                )
                .into(),
            ));
        }
        let raw = std::str::from_utf8(&bytes)
            .map_err(|_| invalid())?
            .trim_start_matches('\u{feff}');
        protect_secrets(raw)?;
        if !raw.trim_start().starts_with('{') {
            return Err(invalid());
        }
        let envelope: Envelope = serde_json::from_str(raw).map_err(|_| invalid())?;
        if envelope.handoff != handoff.id {
            return Err(stale());
        }
        let answer = parse_reply(&self.context, &serde_json::to_string(&envelope.answer)?)
            .map_err(|_| invalid())?;
        if answer.sources.is_empty()
            || matches!(&answer.action,
            Some(Action::Experiment { program, argv, .. }) if program.is_some() || !argv.is_empty())
        {
            return Err(invalid());
        }
        self.deliver(
            Imported {
                answer,
                sha: Revision::of(&bytes),
            },
            guide.binding,
        )
    }
}

/// Frozen launch only. It never includes the input, result key, profile, or a project path.
pub struct Plan {
    request: Request,
    binding: Binding,
    session: HarnessSession,
    provenance: Provenance,
}

impl Plan {
    /// Local scope for the one-use gate, not part of the command line.
    pub fn scope(&self) -> &Scope {
        &self.request.scope
    }
    /// Exact executable and flags for review.
    pub fn launch(&self) -> &Launch {
        self.session.launch()
    }
    /// Local task binding. No service, credential or output is inferred from a launch.
    pub fn provenance(&self) -> &Provenance {
        &self.provenance
    }
    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.request.context
    }

    /// Consume the matching run approval. The return value only means Windows created a console.
    pub fn open(self, permit: Permit) -> Result<(HarnessConsole, Provenance)> {
        if permit.scope() != self.scope() {
            return Err(stale());
        }
        let _pins = self.request.pin()?;
        self.binding.verify(&self.request.io, self.scope())?;
        let console = self.session.open(&self.request.io.roots, permit)?;
        Ok((console, self.provenance))
    }
}

/// Ephemeral one-use clipboard preview, never a model or execution permit.
pub struct Preview {
    request: Request,
    binding: Binding,
    text: String,
}

impl Preview {
    /// Exact text to be copied if the user separately approves.
    pub fn text(&self) -> &str {
        &self.text
    }
    pub(crate) fn task(&self) -> TaskId {
        self.request.scope.task_id
    }
    /// Recheck disk versions before delivering text to the active desktop clipboard.
    pub fn copy(self, decision: Decision) -> Result<Delivery<String>> {
        if decision != Decision::Approve {
            return Err(DeskError::Denied(
                tr!(
                    "Copying this round’s materials was not approved.",
                    "未批准复制本轮材料"
                )
                .into(),
            ));
        }
        self.request.deliver(self.text, self.binding)
    }
}

/// A checked but unverified suggestion with its original result-file digest.
pub struct Imported {
    pub answer: Answer,
    pub sha: Revision,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::research::{Project, environment::tests::fixture};
    use rd_research::{Material, build_context};
    use rd_store::Table;

    #[tokio::test]
    async fn clipboard_and_return_link_expire_when_project_guidance_changes() -> Result<()> {
        let dir = tempfile::Builder::new().prefix("rd-project-context-").tempdir()?;
        let (mut cx, _, _) = fixture(&dir)?;
        let mut prefs = Project { question: "Why latency?".into(), ..Default::default() };
        cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
        let bytes = xtask::fixtures::paper_pdf();
        let sha = Revision::of(&bytes);
        let path = dir.path().join("source.pdf");
        std::fs::write(&path, bytes)?;
        cx.papers.push(crate::desk::PaperInfo {
            id: PaperId::new(), title: "Only a title".into(), key: "Paper".into(),
            bibtex: String::new(), report: None, pdf: Some(path), sha: Some(sha),
            projects: vec![cx.project_id],
        });
        let source = Material::selection(cx.project_id, Evidence {
            id: EvidenceId::new(), excerpt: "32 vectors".into(), verified: false,
            source: Source::Pdf { sha, page: 1, boxes: vec![Rect10000([0, 0, 10000, 10000])] },
        });
        let context = Arc::new(build_context(cx.project_id, &[source], "Check the evidence")?);
        let task = TaskId::new();
        let capture = || Request::capture(&cx, task, Goal::Ask, context.clone());
        let request = capture()?;
        let receipt = Provenance {
            id: Uuid::new_v4(), binding: request.binding(&Guide::project(&request.io)?)?,
            executable: Revision::of(b"offline fixture"), result: None,
        };
        let preview = request.preview(&receipt, false)?;
        assert!(preview.text().contains("Why latency?"));
        assert!(!preview.text().contains("source.pdf"));
        let reviewed = preview.text().to_owned();
        assert_eq!(preview.copy(Decision::Approve)?.value, reviewed);
        let stale_preview = capture()?.preview(&receipt, false)?;
        prefs.question = "Why throughput?".into();
        cx.store.put(Table::Session, &cx.key(), "research", &prefs)?;
        assert!(stale_preview.copy(Decision::Approve).is_err());
        assert!(capture()?.preview(&receipt, false).is_err());
        let reply = dir.path().join("reply.json");
        std::fs::write(&reply, serde_json::json!({
            "handoff": receipt.id(), "answer": {"text":"Evidence [S1]","sources":["S1"],"action":null}
        }).to_string())?;
        assert!(capture()?.import(&receipt, &reply).is_err());
        Ok(())
    }
}
