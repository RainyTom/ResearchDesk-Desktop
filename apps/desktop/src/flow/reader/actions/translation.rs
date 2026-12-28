//! A slot is reserved before pinning a PDF or consuming any of its approved requests.
use super::*;
use rd_platform::{CallPermit, ManagedLaunch};
use std::{
    collections::HashMap,
    sync::{Mutex, Weak},
};
use tokio::{sync::Semaphore, task::JoinSet};

#[cfg(test)]
mod tests;

// Share capacity across overlapping jobs, never approvals, prompts, or results. Keep no
// live semaphore after a route's last worker finishes, including cancelled workers.
fn route_quota(route: &RouteSnapshot) -> Arc<Semaphore> {
    static ROUTES: Mutex<Vec<(RouteSnapshot, Weak<Semaphore>)>> = Mutex::new(Vec::new());
    let mut routes = ROUTES.lock().expect("translation quotas");
    routes.retain(|(_, slots)| slots.strong_count() != 0);
    if let Some(slots) = routes.iter().find(|(key, _)| key == route)
        .and_then(|(_, slots)| slots.upgrade())
    {
        return slots;
    }
    let slots = Arc::new(Semaphore::new(ManagedLaunch::MAX_SLOTS as usize));
    routes.push((route.clone(), Arc::downgrade(&slots)));
    slots
}

fn denied() -> DeskError {
    DeskError::Denied(tr!(
        "Translation approval changed or expired. Review the remaining passages again.",
        "翻译批准已变化或失效，请重新核对余下段落"
    ).into())
}

fn check_route(
    engine: &Engine,
    project: ProjectId,
    expected: &RouteSnapshot,
) -> Result<()> {
    if engine.resolve(Purpose::Translate, project, None)? != *expected {
        return Err(DeskError::Conflict(tr!(
            "The translation model changed. Completed passages were saved. Approve the remaining passages again.",
            "翻译模型已变更；已完成段已保留，请重新批准余下段落"
        ).into()));
    }
    Ok(())
}

#[derive(Default)]
struct Counts {
    successes: usize,
    flagged: usize,
}

// The writer owns its mutable cache across awaits. Its future must be Send because the
// desktop runs the queue on Tokio's multithreaded executor.
trait Writer {
    fn write(&mut self, record: Translation, last: bool) -> impl Future<Output = Result<()>> + Send;
}

struct PageWriter<'a> {
    job: &'a Job,
    engine: &'a Engine,
    revoked: CancellationToken,
    pages: Arc<PageSet>,
}

impl Writer for PageWriter<'_> {
    async fn write(&mut self, record: Translation, last: bool) -> Result<()> {
        check_route(self.engine, self.pages.file.project, &record.key.route)?;
        persist(self.job, &self.revoked, &mut self.pages, record, last).await
    }
}

struct Work {
    queue: ApprovedBatch,
    pause: Option<tokio::sync::watch::Receiver<bool>>,
    remaining: HashMap<u32, usize>,
    revoked: CancellationToken,
}

impl Work {
    fn new(permit: Permit, jobs: Vec<TranslationJob>, path: PathBuf, sha: Revision) -> Result<Self> {
        let mut remaining = HashMap::new();
        for job in &jobs {
            *remaining.entry(job.page).or_default() += 1;
        }
        let revoked = permit.cancellation_token();
        let queue = ApprovedBatch::new(permit, jobs, path, sha)?;
        Ok(Self { queue, remaining, revoked, pause: None })
    }

    // Only requests run in parallel. One consumer persists replies, advances counters and
    // publishes a page once all its approved passages have returned, even after promotion.
    async fn schedule<F>(
        self,
        quota: Arc<Semaphore>,
        parallelism: impl Fn() -> usize,
        cancel: &CancellationToken,
        promote: &Arc<Mutex<Option<BlockId>>>,
        mut send: impl FnMut(CallPermit) -> F,
        mut writer: impl Writer,
    ) -> Result<Counts>
    where
        F: Future<Output = Result<ModelReply>> + Send + 'static,
    {
        let Self { mut queue, mut remaining, revoked, mut pause } = self;
        let live = || {
            if cancel.is_cancelled() {
                Err(DeskError::Cancelled)
            } else if revoked.is_cancelled() {
                Err(denied())
            } else {
                Ok(())
            }
        };
        let pump = async {
            let mut running = JoinSet::new();
            let mut counts = Counts::default();
            let mut failure = None;
            loop {
                live()?;
                // Let already issued calls finish and save. Pausing never spends another ticket.
                let paused = pause.as_ref().is_some_and(|rx| *rx.borrow());
                if paused && running.is_empty() && failure.is_none() && queue.next_page().is_some() {
                    pause.as_mut().unwrap().wait_for(|paused| !paused).await.map_err(|_| DeskError::Cancelled)?;
                    continue;
                }
                let capacity = if paused { 0 } else { parallelism().saturating_sub(running.len()) };
                if capacity != 0 && failure.is_none() && queue.next_page().is_some() {
                    // Never wait for a slot while owning uncollected replies. Take the
                    // immediately free slots as a single verified dispatch group.
                    let mut slots = Vec::new();
                    if running.is_empty() {
                        slots.push(quota.clone().acquire_owned().await.map_err(|_| denied())?);
                        if pause.as_ref().is_some_and(|rx| *rx.borrow()) { continue; }
                    }
                    while slots.len() < capacity.min(queue.remaining())
                        && let Ok(slot) = quota.clone().try_acquire_owned()
                    {
                        slots.push(slot);
                    }
                    if !slots.is_empty() {
                        let count = slots.len();
                        let priority = promote.clone();
                        let (pending, group) = blocking(move || {
                            let priority = priority.lock().expect("translation priority").take();
                            let group = queue.take_group(priority, count)?;
                            Ok((queue, group))
                        }).await?;
                        queue = pending;
                        for ((item, ticket), slot) in group.into_iter().zip(slots) {
                            live()?;
                            let request = send(ticket);
                            running.spawn(async move {
                                let result = request.await.map(|reply| {
                                    let mut record = item.finish(&reply.text);
                                    record.reported_model = reply.reported_model;
                                    record
                                });
                                (slot, result)
                            });
                        }
                    }
                }
                let Some(first) = running.join_next().await else { break };
                let mut ready = Some(first);
                while let Some(next) = ready {
                    live()?;
                    let (_slot, result) = next.map_err(|_| DeskError::Unavailable(tr!(
                        "Translation interrupted. Resume the remaining passages.",
                        "翻译任务中断，请续译余下段落"
                    ).into()))?;
                    match result {
                        Ok(record) => {
                            let last = if record.complete() {
                                counts.successes += 1;
                                let left = remaining.get_mut(&record.page).expect("approved page");
                                *left -= 1;
                                *left == 0
                            } else {
                                // Store the diagnostic, but leave this page incomplete for resume.
                                counts.flagged += 1;
                                false
                            };
                            writer.write(record, last).await?;
                        }
                        Err(error @ (DeskError::Cancelled | DeskError::Denied(_) | DeskError::Conflict(_))) => {
                            return Err(error);
                        }
                        Err(error) => {
                            // Do not retry or refill after a provider error. Still collect
                            // successful, already-issued siblings under the original grant.
                            failure.get_or_insert(error);
                        }
                    }
                    ready = running.try_join_next();
                }
            }
            failure.map_or(Ok(counts), Err)
        };
        // Dropping JoinSet aborts every in-flight call; no detached sender owns a spare ticket.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DeskError::Cancelled),
            _ = revoked.cancelled() => Err(denied()),
            result = pump => result,
        }
    }
}

pub(super) async fn run_translation(
    job: &Job,
    permit: Permit,
    effect: Effect,
    engine: Option<Engine>,
    jobs: Vec<TranslationJob>,
    pages: PageSet,
) -> Result<Event> {
    job.live()?;
    let engine = engine.ok_or_else(|| DeskError::Missing(tr!(
        "Translation service not connected.", "翻译服务未连接"
    ).into()))?;
    let path = pages.file.path.clone();
    let sha = pages.file.doc.sha;
    let project = pages.file.project;
    if permit.scope() != &job.scope || !pages.file.authorizes(&job.scope, &path, sha) {
        return Err(denied());
    }
    let route = pages.route.as_ref().ok_or_else(denied)?;
    let quota = route_quota(route);
    let mut work = blocking(move || {
        if permit.effect() != &effect {
            return Err(denied());
        }
        Work::new(permit, jobs, path, sha)
    }).await?;
    work.pause = job.pause.as_ref().map(|tx| tx.subscribe());
    let writer = PageWriter {
        job, engine: &engine,
        revoked: work.revoked.clone(), pages: Arc::new(pages),
    };
    let Counts { successes, flagged } = work.schedule(
        quota, || engine.parallelism() as usize, &job.cancel, &job.promote,
        |ticket| {
            let engine = engine.clone();
            let cancel = job.cancel.clone();
            async move {
                check_route(&engine, project, ticket.route())?;
                engine.translate(ticket, cancel).await
            }
        },
        writer,
    ).await?;
    Ok(Event::Done(trf!(
        "Passages translated: {successes} · Need review: {flagged}",
        "已译 {successes} 段，需核对 {flagged} 段"
    )))
}

type LastCommit = Mutex<Option<(BlockId, TaskId)>>;

// Every committed record is enqueued in commit order, even if its async waiter was cancelled.
// The last ID suffices to detect a stale UI snapshot without keeping a second translation log.
pub(super) fn refresh(
    commits: &LastCommit,
    cache: &mut Arc<TranslationCache>,
    store: &Store,
    scope: &str,
) -> Result<()> {
    let last = *commits.lock().expect("translation commit");
    if let Some((block, id)) = last
        && !cache.versions(block).any(|row| row.id == id)
    {
        let mut loaded = TranslationCache::from(store.list::<Translation>(Table::Translation, scope)?);
        loaded.set_language(cache.language());
        if !loaded.versions(block).any(|row| row.id == id) {
            return Err(DeskError::Conflict(tr!(
                "A saved translation is missing. Reopen the document before resuming.",
                "已保存的译段缺失，请重新打开文档后续译"
            ).into()));
        }
        *cache = Arc::new(loaded);
    }
    Ok(())
}

async fn commit(
    job: &Job,
    revoked: CancellationToken,
    commits: Arc<LastCommit>,
    record: Translation,
    save: impl FnOnce(&Translation) -> Result<()> + Send + 'static,
) -> Result<Translation> {
    // Reserve before the commit lock: publication after the durable put must neither block
    // on a full UI queue nor depend on the lifetime of the cancellable scheduling future.
    let slot = job.sender.clone().reserve_owned().await.map_err(|_| DeskError::Cancelled)?;
    let job = job.clone();
    blocking(move || {
        let mut last = commits.lock().expect("translation commit");
        job.live()?;
        if revoked.is_cancelled() {
            return Err(denied());
        }
        save(&record)?;
        *last = Some((record.key.block, record.id));
        drop(slot.send(job.message(Ok(Event::Translated(record.clone())))));
        drop(last);
        job.ctx.request_repaint();
        Ok(record)
    }).await
}

fn complete_page_index(
    layout: &PageLayout,
    route: Option<&RouteSnapshot>,
    cache: &TranslationCache,
    terms: &Glossary,
) -> Option<(String, Option<String>)> {
    let route = route?;
    if layout.blocks.iter().any(|block| {
        block.translatable() && !cache.current(block, route, terms).is_some_and(Translation::complete)
    }) {
        return None;
    }
    Some(private_page_index(layout, Some(route), cache, terms))
}

async fn persist(
    job: &Job,
    revoked: &CancellationToken,
    pages: &mut Arc<PageSet>,
    record: Translation,
    last: bool,
) -> Result<()> {
    let snapshot = pages.clone();
    let record = commit(
        job, revoked.clone(), pages.file.translation_commits.clone(), record,
        move |row| snapshot.file.save_translation(row),
    ).await?;
    job.live()?;
    let page = record.page;
    let cache = &mut Arc::make_mut(pages).cache;
    Arc::make_mut(cache).insert(record);
    // The last approved paragraph can still be only a selection on a partially translated page.
    if last {
        let snapshot = pages.clone();
        let index = blocking(move || {
            let layout = snapshot.layout(page)?;
            Ok(complete_page_index(
                &layout, snapshot.route.as_ref(), &snapshot.cache, &snapshot.terms,
            ))
        }).await?;
        if let Some((original, translation)) = index {
            job.live()?;
            job.send(Ok(Event::Indexed(pages.file.doc.sha, page, original, translation))).await;
        }
    }
    Ok(())
}
