//! Serialize manual edits and reloads across project switches. Never touch the task journal.
use super::*;
use rd_store::{Store, Table};
use tokio::sync::{mpsc, oneshot};

pub(super) const KEY: &str = "research-kanban-v1";

#[derive(Serialize, Deserialize)]
struct SavedCards {
    owner: String,
    cards: Vec<Card>,
}

pub(super) fn apply(store: &Store, key: &str, change: ChangeCard) -> Result<Vec<Card>> {
    let mut board = store
        .get::<SavedCards>(Table::Session, key, KEY)?
        .unwrap_or_else(|| SavedCards {
            owner: key.to_owned(),
            cards: Vec::new(),
        });
    if board.owner != key {
        return Err(stale());
    }
    let cards = &mut board.cards;
    match change {
        ChangeCard::Load => return Ok(board.cards),
        ChangeCard::Create(mut card) => {
            if card.archived || cards.iter().any(|other| other.id == card.id) {
                return Err(stale());
            }
            card.normalize()?;
            cards.push(card);
        }
        ChangeCard::Edit(mut card) => {
            let current = cards
                .iter_mut()
                .find(|c| c.id == card.id && !c.archived)
                .ok_or_else(stale)?;
            if card.archived {
                return Err(stale());
            }
            card.normalize()?;
            *current = card;
        }
        ChangeCard::Move(id, lane) => {
            let card = cards
                .iter_mut()
                .find(|c| c.id == id && !c.archived)
                .ok_or_else(stale)?;
            card.lane = lane;
        }
        ChangeCard::Archive(id, archived) => {
            let card = cards.iter_mut().find(|c| c.id == id).ok_or_else(stale)?;
            card.archived = archived;
        }
    }
    store.put(Table::Session, key, KEY, &board)?;
    Ok(board.cards)
}

pub(super) type Receipt = oneshot::Receiver<Result<Vec<Card>>>;

struct Request {
    key: String,
    change: ChangeCard,
    reply: oneshot::Sender<Result<Vec<Card>>>,
}

pub(super) struct Writer(mpsc::Sender<Request>);

impl Writer {
    pub(super) fn start(cx: &Desk, ctx: &egui::Context) -> Self {
        let (tx, mut rx) = mpsc::channel::<Request>(8);
        let store = cx.store.clone();
        let repaint = ctx.clone();
        cx.runtime.spawn_blocking(move || {
            while let Some(request) = rx.blocking_recv() {
                let result = apply(&store, &request.key, request.change);
                let _ = request.reply.send(result);
                repaint.request_repaint();
            }
        });
        Self(tx)
    }

    pub(super) fn send(&self, key: String, change: ChangeCard) -> Result<Receipt> {
        let (reply, rx) = oneshot::channel();
        self.0
            .try_send(Request { key, change, reply })
            .map_err(|_| {
                DeskError::Unavailable(
                    tr!(
                        "The board queue is busy. Try again.",
                        "看板记录队列繁忙，请重试。"
                    )
                    .into(),
                )
            })?;
        Ok(rx)
    }
}
