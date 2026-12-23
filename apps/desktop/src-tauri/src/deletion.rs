use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Result, ensure};
use pdce_core::{Id, archive::Review, purge};
use serde::Serialize;
use tauri::{
    State,
    async_runtime::{Mutex, block_on},
    ipc::Channel,
};

use super::{Account, Dates, store, worker};

const SIZE: u32 = 25;
const EXPIRED: &str = "This review has expired. Review your messages again.";

#[derive(Default)]
pub(super) struct Deletion(Mutex<Session>);

#[derive(Default)]
struct Session {
    serial: u32,
    review: Option<Review>,
    stop: Option<Arc<AtomicBool>>,
}

impl Session {
    fn take(&mut self, serial: u32) -> Result<Review, String> {
        if self.serial != serial {
            return Err(EXPIRED.to_owned());
        }
        self.review.take().ok_or_else(|| EXPIRED.to_owned())
    }
}

#[derive(Serialize)]
pub(super) struct Plan {
    serial: u32,
    author: Id,
    name: Option<String>,
    channels: usize,
    total: usize,
    size: u32,
    items: Vec<Item>,
}

#[derive(Serialize)]
pub(super) struct Item {
    channel: Id,
    id: Id,
    time: u64,
    content: String,
    files: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Report {
    deleted: usize,
    gone: usize,
    failed: usize,
    pending: usize,
    errors: Vec<String>,
}

fn items(review: &Review, offset: u32) -> Result<Vec<Item>> {
    Ok(review
        .page(offset, SIZE)?
        .into_iter()
        .map(|row| Item {
            channel: row.channel,
            id: row.message,
            time: row.message.millis(),
            content: row.content,
            files: row.files,
        })
        .collect())
}

#[tauri::command]
pub(super) async fn review(
    deletion: State<'_, Deletion>,
    account: Option<Account>,
    channels: Vec<Id>,
    dates: Dates,
    limit: Option<u32>,
    pending: bool,
) -> Result<Plan, String> {
    let mut session = deletion.0.lock().await;
    if session.stop.is_some() {
        return Err("Deletion is still in progress.".to_owned());
    }
    session.review = None;
    let (review, items, author, name) = worker(move || {
        let archive = store()?;
        let (author, name) =
            if let Some(client) = account.map(Account::connect).transpose()?.flatten() {
                let me = block_on(client.me())?;
                (me.id, Some(me.username))
            } else {
                let owner = archive.owner()?.ok_or_else(|| {
                    anyhow::anyhow!("Enter a token to identify the owner of this archive.")
                })?;
                (owner, None)
            };
        ensure!(!channels.is_empty(), "Select at least one channel.");
        ensure!(limit != Some(0), "Enter a positive message limit.");
        let (after, before) = dates.range()?;
        let review = archive.review(author, &channels, after, before, limit, pending)?;
        let page = items(&review, 0)?;
        Ok((review, page, author, name))
    })
    .await?;
    session.serial = session.serial.wrapping_add(1);
    let plan = Plan {
        serial: session.serial,
        author,
        name,
        channels: review.channels(),
        total: review.total(),
        size: SIZE,
        items,
    };
    if plan.total > 0 {
        session.review = Some(review);
    }
    Ok(plan)
}

#[tauri::command]
pub(super) async fn page(
    deletion: State<'_, Deletion>,
    serial: u32,
    offset: u32,
) -> Result<Vec<Item>, String> {
    let mut session = deletion.0.lock().await;
    let review = session.take(serial)?;
    let (review, page) = worker(move || {
        let page = items(&review, offset)?;
        Ok((review, page))
    })
    .await?;
    session.review = Some(review);
    Ok(page)
}

#[tauri::command]
pub(super) async fn cancel_review(
    deletion: State<'_, Deletion>,
    serial: u32,
) -> Result<(), String> {
    let mut session = deletion.0.lock().await;
    if serial == session.serial {
        session.review = None;
        if let Some(stop) = &session.stop {
            stop.store(true, Ordering::Relaxed);
        }
    }
    Ok(())
}

#[tauri::command]
pub(super) async fn delete_messages(
    deletion: State<'_, Deletion>,
    account: Account,
    serial: u32,
    answer: String,
    progress: Channel<usize>,
) -> Result<Report, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let review = {
        let mut session = deletion.0.lock().await;
        let review = session.take(serial)?;
        session.stop = Some(stop.clone());
        review
    };
    let result = worker(move || {
        let client = account
            .required()
            .map_err(anyhow::Error::msg)?
            .with_stop(stop.clone());
        let me = block_on(client.me())?;
        ensure!(!stop.load(Ordering::Relaxed), "Cancelled before deletion.");
        let _lock = review.lock()?;
        let total = review.total();
        let (archive, batches) = review.confirm(me.id, &answer)?;
        progress.send(0).map_err(anyhow::Error::msg)?;
        let (summary, stopped) = block_on(purge::apply_until(
            &client,
            &archive,
            &batches,
            purge::PARALLEL,
            || stop.load(Ordering::Relaxed),
            |summary| {
                if progress
                    .send(summary.deleted + summary.gone + summary.failed)
                    .is_err()
                {
                    stop.store(true, Ordering::Relaxed);
                }
            },
        ))?;
        Ok(Report {
            deleted: summary.deleted,
            gone: summary.gone,
            failed: summary.failed,
            pending: total - summary.deleted - summary.gone - summary.failed,
            errors: stopped
                .into_iter()
                .map(|stop| format!("Channel {} · {}", stop.channel, stop.error))
                .collect(),
        })
    })
    .await;
    deletion.0.lock().await.stop = None;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdce_core::{
        archive::{Archive, State},
        discord::Record,
    };
    use serde_json::{json, value::to_raw_value};

    #[test]
    fn single_use_review_and_resume_after_restart() {
        block_on(worker(|| {
            let dir = tempfile::tempdir()?;
            let root = dir.path();
            let path = root.join("archive.db");
            let owner = Id::new(7);
            let channel = Id::new(42);
            let mut archive = Archive::open(&path)?;
            archive.save_channel(&Record::parse(to_raw_value(&json!({"id":channel, "type":1}))?)?)?;
            let mut messages = Vec::new();
            for i in 0..=SIZE {
                let raw = to_raw_value(&json!({"id": 1_000_000_000_000_000_000_u64 + u64::from(i), "author":{"id":owner}, "content": format!("Note {i}")}))?;
                messages.push(Record::parse(raw)?);
            }
            archive.append(channel, &messages)?;
            let mut session = Session {
                serial: 42,
                review: Some(archive.review(owner, &[channel], Id::new(0), None, None, false)?),
                stop: None,
            };
            assert!(session.take(41).is_err());
            let review = session.take(42).map_err(anyhow::Error::msg)?;
            assert!(session.take(42).is_err());
            let first = items(&review, 0)?;
            assert_eq!(first.len(), 25);
            let last = serde_json::to_value(items(&review, SIZE)?)?;
            assert_eq!(last[0]["id"], "1000000000000000025");
            assert_eq!(last[0]["content"], "Note 25");
            let (archive, _) = review.confirm(owner, "26")?;
            archive.mark(channel, first[0].id, State::Deleted, None)?;
            drop(archive);
            let archive = Archive::open(&path)?;
            assert_eq!(archive.messages(channel)?, 26);
            let review = archive.review(owner, &[channel], Id::new(0), None, None, true)?;
            assert_eq!(review.total(), 25);
            assert_eq!(items(&review, 0)?[0].id, first[1].id);
            Ok(())
        })).unwrap();
    }
}
