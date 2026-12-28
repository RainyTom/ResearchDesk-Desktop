use super::*;
use rd_core::{Decision, Disclosure, Effect, Message, ModelRequest, ProviderId, Scope};
use rd_platform::Gate;
use std::{fs, time::Duration};
use tokio::sync::{mpsc, oneshot};

impl<F: FnMut(Translation, bool) -> Result<()>> Writer for F {
    fn write(&mut self, record: Translation, last: bool) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(self(record, last))
    }
}

struct Fixture {
    _dir: TempDir,
    path: PathBuf,
    sha: Revision,
    pages: [Arc<PageLayout>; 2],
    route: RouteSnapshot,
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::Builder::new().prefix("rd-translate-").tempdir()?;
        let path = dir.path().join("source.pdf");
        fs::write(&path, b"original")?;
        let sha = Revision::of(b"original");
        let page = |n, a: &str, b: &str| -> Result<_> {
            let mut layout = PageLayout::new(sha, n, &[], vec![]);
            layout.designate(Rect10000([50, 300, 600, 400]), b)?;
            layout.designate(Rect10000([50, 100, 600, 200]), a)?;
            Ok(Arc::new(layout))
        };
        Ok(Self {
            _dir: dir,
            path,
            sha,
            pages: [page(1, "Charlie", "Delta")?, page(2, "Alpha", "Bravo")?],
            route: RouteSnapshot {
                provider_id: ProviderId::new(),
                kind: ProviderKind::OpenAiChat,
                base_url: "https://example.invalid".into(),
                revision: 1,
                model_id: "translation".into(),
                weights: None,
                workspace: None,
            },
        })
    }

    fn jobs(&self, cache: &TranslationCache) -> Vec<TranslationJob> {
        plan_translation(
            Selection {
                pages: &self.pages,
                current: 2,
                selected: None,
                extent: Extent::Document,
                cache,
            },
            &self.route,
            &Glossary::default(),
        )
    }

    fn approve(&self, gate: &Gate, jobs: &[TranslationJob]) -> Result<Permit> {
        let requests = jobs.iter().map(|j| ModelRequest {
            system: None,
            messages: vec![Message { role: "user".into(), content: j.request.text.clone() }],
        }).collect();
        let proposal = gate.stage(Scope::default(), Effect::Send(Disclosure {
            route: self.route.clone(), requests, description: "Synthetic passages".into(),
        }));
        Ok(gate.decide(proposal, Decision::Approve)?.unwrap())
    }

    fn work(&self, gate: &Gate) -> Result<Work> {
        let jobs = self.jobs(&TranslationCache::default());
        Work::new(self.approve(gate, &jobs)?, jobs, self.path.clone(), self.sha)
    }
}

fn reply(text: String) -> ModelReply {
    ModelReply { text, details: Default::default(), usage: None, reported_model: Some("translation".into()) }
}

#[test]
fn a_group_pins_only_until_redemption_and_replacement_revokes_the_rest() -> Result<()> {
    let data = Fixture::new()?;
    let mut work = data.work(&Gate::default())?;
    let id = data.pages[0].blocks[1].id;
    let [(a, first), (b, second)]: [(_, _); 2] =
        work.queue.take_group(Some(id), 2)?.try_into().ok().unwrap();
    assert_eq!((a.original.as_str(), b.original.as_str()), ("Delta", "Alpha"));
    assert_eq!(first.try_into_parts()?.1.messages[0].content, "Delta");
    assert!(fs::write(&data.path, b"changed").is_err());
    assert_eq!(second.try_into_parts()?.1.messages[0].content, "Alpha");
    fs::write(&data.path, b"replaced")?;
    assert!(matches!(work.queue.take_group(None, 2), Err(DeskError::Conflict(_))));
    fs::write(&data.path, b"original")?;
    assert!(work.queue.take_next(None).is_err());
    Ok(())
}

#[test]
fn duplicate_jobs_and_revoked_group_tickets_cannot_dispatch() -> Result<()> {
    let data = Fixture::new()?;
    let gate = Gate::default();
    let mut jobs = data.jobs(&TranslationCache::default());
    jobs[1] = jobs[0].clone();
    let permit = data.approve(&gate, &jobs)?;
    assert!(matches!(Work::new(permit, jobs, data.path.clone(), data.sha), Err(DeskError::Denied(_))));

    let jobs = data.jobs(&TranslationCache::default());
    let permit = data.approve(&gate, &jobs)?;
    let task = permit.scope().task_id;
    let mut work = Work::new(permit, jobs, data.path.clone(), data.sha)?;
    let group = work.queue.take_group(None, 2)?;
    gate.cancel(task);
    assert!(group.into_iter().all(|(_, ticket)| ticket.try_into_parts().is_err()));
    fs::write(&data.path, b"unlocked")?;

    let mut jobs = data.jobs(&TranslationCache::default());
    let permit = data.approve(&gate, &jobs)?;
    jobs[0].key.route.revision += 1;
    assert!(matches!(Work::new(permit, jobs, data.path.clone(), data.sha), Err(DeskError::Denied(_))));
    Ok(())
}

// An in-process provider with a logical clock: no network, model, sleeps or timing thresholds.
// Both widths use the real ticket queue, dispatch loop, live promotion and page accounting.
async fn measure(data: &Fixture, width: usize) -> Result<(u32, Vec<(String, bool)>)> {
    let work = data.work(&Gate::default())?;
    let (started, mut starts) = mpsc::unbounded_channel();
    let (saved, mut commits) = mpsc::unbounded_channel();
    let priority = Arc::new(Mutex::new(None));
    let cancel = CancellationToken::new();
    let mut results = Vec::new();
    let run = work.schedule(
        Arc::new(Semaphore::new(width)), || width, &cancel, &priority,
        |ticket| {
            let (_, request) = ticket.try_into_parts().unwrap();
            let text = request.messages.into_iter().next().unwrap().content;
            let cost = match text.as_str() {
                "Alpha" => 7, "Bravo" => 1, "Charlie" => 3, "Delta" => 2, _ => unreachable!(),
            };
            let (release, wait) = oneshot::channel();
            started.send((cost, release)).unwrap();
            async move {
                wait.await.unwrap();
                Ok(reply(text))
            }
        },
        |record: Translation, last: bool| {
            assert_eq!(record.original, record.text);
            assert_eq!(record.reported_model.as_deref(), Some("translation"));
            if record.original == "Bravo" {
                *priority.lock().unwrap() = Some(data.pages[0].blocks[1].id);
            }
            results.push((record.original, last));
            saved.send(()).unwrap();
            Ok(())
        },
    );
    let drive = async {
        let mut now = 0;
        let mut due = Vec::new();
        for remaining in (1..=4).rev() {
            while due.len() < width.min(remaining) {
                let (cost, release) = starts.recv().await.unwrap();
                due.push((now + cost, release));
            }
            assert!(starts.try_recv().is_err(), "route exceeded its quota");
            let i = due.iter().enumerate().min_by_key(|(_, (t, _))| *t).unwrap().0;
            let (time, release) = due.swap_remove(i);
            now = time;
            release.send(()).unwrap();
            commits.recv().await.unwrap();
        }
        now
    };
    let (result, ticks) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, drive)
    }).await.expect("the next slot must not wait for a slow sibling");
    let counts = result?;
    assert_eq!((counts.successes, counts.flagged), (4, 0));
    Ok((ticks, results))
}

#[tokio::test]
async fn same_passages_serial_and_parallel_prioritize_and_index_once_after_the_last_result() -> Result<()> {
    let data = Fixture::new()?;
    let (serial, first) = measure(&data, 1).await?;
    let (parallel, second) = measure(&data, 2).await?;
    eprintln!("Synthetic translation work (logical ticks): serial={serial}, parallel={parallel}");
    assert_eq!((serial, parallel), (13, 7));
    assert_eq!(first, [
        ("Alpha".to_owned(), false), ("Bravo".to_owned(), true),
        ("Delta".to_owned(), false), ("Charlie".to_owned(), true),
    ]);
    assert_eq!(second, [
        ("Bravo".to_owned(), false), ("Delta".to_owned(), false),
        ("Charlie".to_owned(), true), ("Alpha".to_owned(), true),
    ]);
    Ok(())
}

// Same approved requests at both widths. Wall time is diagnostic, not a pass threshold.
#[tokio::test]
async fn local_and_api_widths_overlap_calls_without_reusing_a_ticket() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let data = Fixture::new()?;
    for width in 1..=ManagedLaunch::MAX_SLOTS as usize {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut saved = Vec::new();
        let work = data.work(&Gate::default())?;
        let start = std::time::Instant::now();
        work.schedule(
            Arc::new(Semaphore::new(ManagedLaunch::MAX_SLOTS as usize)),
            || width,
            &CancellationToken::new(),
            &Arc::new(Mutex::new(None)),
            |ticket| {
                let (active, peak) = (active.clone(), peak.clone());
                async move {
                    let (_, request) = ticket.try_into_parts()?;
                    let n = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(n, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(reply(request.messages.into_iter().next().unwrap().content))
                }
            },
            |record: Translation, _: bool| {
                saved.push(record.text);
                Ok(())
            },
        ).await?;
        let elapsed = start.elapsed();
        saved.sort();
        assert_eq!(saved, ["Alpha", "Bravo", "Charlie", "Delta"]);
        let high = peak.load(Ordering::SeqCst);
        assert_eq!(high, width);
        eprintln!("synthetic scheduler: calls=4 latency=25ms width={width} peak={high} elapsed={elapsed:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_call_stops_refills_but_a_dispatched_sibling_is_still_saved() -> Result<()> {
    let data = Fixture::new()?;
    let failed = Arc::new(tokio::sync::Notify::new());
    let mut sent = Vec::new();
    let mut records = Vec::new();
    let result = data.work(&Gate::default())?.schedule(
        Arc::new(Semaphore::new(2)), || 2, &CancellationToken::new(), &Default::default(),
        |ticket| {
            let text = ticket.try_into_parts().unwrap().1.messages.remove(0).content;
            sent.push(text.clone());
            let failed = failed.clone();
            async move {
                if text == "Alpha" {
                    failed.notify_one();
                    return Err(DeskError::Unavailable("provider busy".into()));
                }
                failed.notified().await;
                Ok(reply(text))
            }
        },
        |record: Translation, last: bool| {
            assert!(!last);
            records.push(record.original);
            Ok(())
        },
    ).await;
    assert!(matches!(result, Err(DeskError::Unavailable(_))));
    assert_eq!(sent, ["Alpha", "Bravo"]);
    assert_eq!(records, ["Bravo"]);
    Ok(())
}

#[tokio::test]
async fn unverified_replies_remain_resumable_and_do_not_complete_the_page_index() -> Result<()> {
    let data = Fixture::new()?;
    let mut cache = TranslationCache::default();
    let mut indexed = Vec::new();
    let counts = data.work(&Gate::default())?.schedule(
        Arc::new(Semaphore::new(4)), || 4, &CancellationToken::new(), &Default::default(),
        |ticket| async move {
            let text = ticket.try_into_parts()?.1.messages.remove(0).content;
            Ok(reply(if text == "Bravo" { "invented 99".into() } else { text }))
        },
        |record: Translation, last: bool| {
            if last {
                indexed.push(record.page);
            }
            cache.insert(record);
            Ok(())
        },
    ).await?;
    assert_eq!((counts.successes, counts.flagged), (3, 1));
    assert_eq!(indexed, [1]);
    let pending = data.jobs(&cache);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].original, "Bravo");
    Ok(())
}

#[test]
fn concurrent_batches_share_the_same_route_quota_only() -> Result<()> {
    let data = Fixture::new()?;
    let quota = route_quota(&data.route);
    let _all = quota.try_acquire_many(quota.available_permits() as u32).unwrap();
    assert!(route_quota(&data.route).try_acquire().is_err());
    let mut other = data.route.clone();
    other.provider_id = ProviderId::new();
    assert!(route_quota(&other).try_acquire().is_ok());
    Ok(())
}

#[tokio::test]
async fn revocation_between_submissions_drops_the_other_reserved_tickets_and_late_reply() -> Result<()> {
    let data = Fixture::new()?;
    let gate = Gate::default();
    let jobs = data.jobs(&TranslationCache::default());
    let permit = data.approve(&gate, &jobs)?;
    let task = permit.scope().task_id;
    let work = Work::new(permit, jobs, data.path.clone(), data.sha)?;
    let mut sent = Vec::new();
    let result = work.schedule(
        Arc::new(Semaphore::new(2)), || 2, &CancellationToken::new(), &Default::default(),
        |ticket| {
            let text = ticket.try_into_parts().unwrap().1.messages.remove(0).content;
            sent.push(text.clone());
            gate.cancel(task);
            async move { Ok(reply(text)) }
        },
        |_: Translation, _: bool| -> Result<()> { panic!("revoked result was committed") },
    ).await;
    assert!(matches!(result, Err(DeskError::Denied(_))));
    assert_eq!(sent, ["Alpha"]);
    Ok(())
}

#[tokio::test]
async fn pause_after_the_first_reply_stops_refills_and_resumes_the_same_grant() -> Result<()> {
    let data = Fixture::new()?;
    let gate = Gate::default();
    let mut work = data.work(&gate)?;
    let (tx, rx) = tokio::sync::watch::channel(false);
    work.pause = Some(rx);
    let (saved, mut events) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let promote = Default::default();
    let job = work.schedule(
        Arc::new(Semaphore::new(1)), || 1, &cancel, &promote,
        |ticket| async move { Ok(reply(ticket.try_into_parts()?.1.messages.remove(0).content)) },
        |row: Translation, _| {
            if row.original == "Alpha" { tx.send_replace(true); }
            saved.send(row.original).unwrap();
            Ok(())
        },
    );
    tokio::pin!(job);
    tokio::select! {
        result = &mut job => panic!("stopped early: {:?}", result.err()),
        first = events.recv() => assert_eq!(first.as_deref(), Some("Alpha")),
    }
    assert!(*tx.borrow());
    assert!(std::future::poll_fn(|c| std::task::Poll::Ready(job.as_mut().poll(c).is_pending())).await);
    assert!(events.try_recv().is_err());
    tx.send_replace(false);
    let counts = tokio::time::timeout(Duration::from_secs(4), job).await.unwrap()?;
    assert_eq!(counts.successes, 4);
    Ok(())
}
#[tokio::test]
async fn cancelling_an_inflight_group_keeps_only_the_saved_passage_for_resume() -> Result<()> {
    let data = Fixture::new()?;
    let cancel = CancellationToken::new();
    let mut sent = Vec::new();
    let mut cache = TranslationCache::default();
    let result = data.work(&Gate::default())?.schedule(
        Arc::new(Semaphore::new(2)), || 2, &cancel, &Default::default(),
        |ticket| {
            let text = ticket.try_into_parts().unwrap().1.messages.remove(0).content;
            sent.push(text.clone());
            async move {
                if text == "Alpha" { std::future::pending::<()>().await; }
                Ok(reply(text))
            }
        },
        |record: Translation, last: bool| {
            assert!(!last);
            cache.insert(record);
            cancel.cancel();
            Ok(())
        },
    ).await;
    assert!(matches!(result, Err(DeskError::Cancelled)));
    assert_eq!(sent, ["Alpha", "Bravo"]);
    let missing = data.jobs(&cache);
    assert_eq!(missing.iter().map(|j| j.original.as_str()).collect::<Vec<_>>(), ["Alpha", "Charlie", "Delta"]);
    Ok(())
}

#[tokio::test]
async fn cancellation_during_commit_cannot_hide_a_paid_passage_from_immediate_resume() -> Result<()> {
    let data = Fixture::new()?;
    let store = Store::open(&data._dir.path().join("cache"))?;
    let commits = Arc::new(Mutex::new(None));
    let (sender, mut events) = mpsc::channel(1);
    let job = Job {
        scope: Scope::default(),
        generation: 1,
        cancel: CancellationToken::new(),
        promote: Default::default(),
        pause: None,
        ctx: egui::Context::default(),
        sender,
        runtime: tokio::runtime::Handle::current(),
    };
    let record = data.jobs(&TranslationCache::default())[0].finish("已提交");
    let id = record.id;
    let (saved, after_save) = oneshot::channel();
    let (release, paused) = std::sync::mpsc::channel();
    let writer = store.clone();
    // Drop the async waiter exactly as schedule's cancellation branch does, with the
    // blocking writer past the durable put but not yet allowed to notify the screen.
    tokio::select! {
        result = commit(&job, CancellationToken::new(), commits.clone(), record, move |row| {
            writer.put(Table::Translation, "book", &row.id.to_string(), row)?;
            saved.send(()).unwrap();
            paused.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(())
        }) => panic!("commit returned before cancellation: {result:?}"),
        signal = after_save => {
            signal.unwrap();
            job.cancel.cancel();
        }
    }
    assert!(commits.try_lock().is_err());
    let (preparing, started) = oneshot::channel();
    let retry = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut cache = Arc::new(TranslationCache::default());
        preparing.send(()).unwrap();
        refresh(&commits, &mut cache, &store, "book")?;
        Ok(cache)
    });
    started.await.unwrap();
    release.send(()).unwrap();
    let cache = retry.await.unwrap()?;
    assert_eq!(cache.history()[0].id, id);
    let pending = data.jobs(&cache);
    assert_eq!(pending.iter().map(|j| j.original.as_str()).collect::<Vec<_>>(),
        ["Bravo", "Charlie", "Delta"]);
    let message = events.try_recv().expect("committed translation must reach the screen");
    assert_eq!(message.scope, job.scope);
    assert!(matches!(message.result, Ok(Event::Translated(row)) if row.id == id));
    Ok(())
}

#[tokio::test]
async fn two_separate_selection_approvals_index_only_the_complete_matching_page() -> Result<()> {
    let data = Fixture::new()?;
    let layout = &data.pages[1];
    let mut cache = TranslationCache::default();
    let terms = Glossary::default();
    let mut indexed = Vec::new();
    for block in &layout.blocks {
        let jobs = plan_translation(
            Selection {
                pages: &data.pages,
                current: 2,
                selected: Some(block.id),
                extent: Extent::Selection,
                cache: &cache,
            },
            &data.route,
            &terms,
        );
        let permit = data.approve(&Gate::default(), &jobs)?;
        let work = Work::new(permit, jobs, data.path.clone(), data.sha)?;
        work.schedule(
            Arc::new(Semaphore::new(2)), || 2, &CancellationToken::new(), &Default::default(),
            |ticket| async move {
                let text = ticket.try_into_parts()?.1.messages.remove(0).content;
                Ok(reply(format!("译：{text}")))
            },
            |record: Translation, candidate: bool| {
                cache.insert(record);
                if candidate && let Some((_, Some(text))) =
                    complete_page_index(layout, Some(&data.route), &cache, &terms)
                {
                    indexed.push(text);
                }
                Ok(())
            },
        ).await?;
        if block.id == layout.blocks[0].id {
            assert!(indexed.is_empty());
        }
    }
    assert_eq!(indexed.len(), 1);
    assert!(indexed[0].contains("译：Alpha") && indexed[0].contains("译：Bravo"));
    let mut changed = data.route.clone();
    changed.revision += 1;
    assert!(complete_page_index(layout, Some(&changed), &cache, &terms).is_none());
    let terms = Glossary::from([("Bravo".into(), "布拉沃".into())]);
    assert!(complete_page_index(layout, Some(&data.route), &cache, &terms).is_none());
    Ok(())
}
