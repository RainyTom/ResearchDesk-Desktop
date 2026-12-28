//! Snapshots share immutable card text with the UI. Disk operations run in FIFO order,
//! including loads after a quick A → B → A project switch.
use super::{Book, Map};
use crate::desk::Desk;
use rd_core::{tr, DeskError, Result};
use rd_store::{Store, Table};
use tokio::sync::{mpsc, oneshot};

pub(super) const KEY: &str = "research-canvas";

impl Book {
    pub(super) fn load(store: &Store, scope: &str) -> Result<Self> {
        let Some(book) = store.get::<Self>(Table::Session, scope, KEY)? else {
            return Ok(Self::new(scope));
        };
        if book.scope != scope
            || book.version != 1
            || !valid(&book.map)
            || book.previous.as_deref().is_some_and(|map| !valid(map))
        {
            return Err(DeskError::Invalid(
                tr!(
                    "Cannot open this canvas. The stored version is unchanged.",
                    "画布数据或版本不兼容，已保留原记录。"
                )
                .into(),
            ));
        }
        Ok(book)
    }

    pub(super) fn save(&self, store: &Store) -> Result<()> {
        store.put(Table::Session, &self.scope, KEY, self)
    }
}

fn valid(map: &Map) -> bool {
    map.cards.iter().all(|(&id, card)| {
        id > 0
            && id < u64::MAX
            && card
                .at
                .iter()
                .all(|x| x.is_finite() && x.abs() <= super::LIMIT)
    }) && map
        .links
        .iter()
        .all(|(a, b)| a < b && map.cards.contains_key(a) && map.cards.contains_key(b))
}

pub(super) type Receipt = oneshot::Receiver<Result<Option<Book>>>;

pub(super) enum Request {
    Load(String),
    Save(Book),
}

type Entry = (Request, oneshot::Sender<Result<Option<Book>>>);

pub(super) struct Journal(mpsc::Sender<Entry>);

impl Journal {
    pub(super) fn start(cx: &Desk, ctx: &egui::Context) -> Self {
        let (tx, mut rx) = mpsc::channel::<Entry>(16);
        let store = cx.store.clone();
        let ctx = ctx.clone();
        cx.runtime.spawn_blocking(move || {
            while let Some((request, receipt)) = rx.blocking_recv() {
                let result = match request {
                    Request::Load(key) => Book::load(&store, &key).map(Some),
                    Request::Save(book) => book.save(&store).map(|()| None),
                };
                if receipt.send(result).is_ok() {
                    ctx.request_repaint();
                }
            }
        });
        Self(tx)
    }

    pub(super) fn push(&self, request: Request) -> Option<Receipt> {
        let (tx, rx) = oneshot::channel();
        self.0.try_send((request, tx)).ok().map(|()| rx)
    }
}
