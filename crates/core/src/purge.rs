use std::{cell::Cell, future::Future};

use futures_util::{StreamExt, future::try_join, stream};
use tokio::sync::mpsc;

use crate::{
    Error, Id,
    archive::{Archive, State},
    discord::{self, Client},
};

pub const PARALLEL: usize = 4;

pub trait Remover {
    fn remove(&self, channel: Id, message: Id) -> impl Future<Output = Result<(), discord::Error>>;
}

impl Remover for Client {
    fn remove(&self, channel: Id, message: Id) -> impl Future<Output = Result<(), discord::Error>> {
        self.delete(channel, message)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub channel: Id,
    pub messages: Vec<Id>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Deleted,
    Gone,
    Failed(String),
}

#[derive(Debug)]
pub enum Event {
    Item {
        channel: Id,
        message: Id,
        outcome: Outcome,
    },
    Stop {
        channel: Id,
        error: discord::Error,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub deleted: usize,
    pub gone: usize,
    pub failed: usize,
}

#[derive(Debug)]
pub struct Stopped {
    pub channel: Id,
    pub error: discord::Error,
}

async fn run_until<R: Remover, E>(
    remover: &R,
    batches: &[Batch],
    parallel: usize,
    stop: &impl Fn() -> bool,
    mut sink: impl FnMut(Event) -> Result<(), E>,
) -> Result<(), E> {
    let parallel = parallel.max(1);
    let (tx, mut rx) = mpsc::channel(parallel);
    let halt = &Cell::new(false);
    let work = async move {
        stream::iter(batches)
            .for_each_concurrent(parallel, |batch| {
                let tx = tx.clone();
                async move {
                    for message in &batch.messages {
                        if halt.get() || stop() {
                            return;
                        }
                        let result = remover.remove(batch.channel, *message).await;
                        if let Err(discord::Error::Unauthorized) = result {
                            halt.set(true);
                        }
                        let (event, last) = match classify(result) {
                            Ok(outcome) => (
                                Event::Item {
                                    channel: batch.channel,
                                    message: *message,
                                    outcome,
                                },
                                false,
                            ),
                            Err(error) => (
                                Event::Stop {
                                    channel: batch.channel,
                                    error,
                                },
                                true,
                            ),
                        };
                        if tx.send(event).await.is_err() || last {
                            return;
                        }
                    }
                }
            })
            .await;
        drop(tx);
        Ok::<(), E>(())
    };
    let write = async move {
        while let Some(event) = rx.recv().await {
            sink(event)?;
        }
        Ok(())
    };
    try_join(work, write).await.map(|_| ())
}

fn classify(result: Result<(), discord::Error>) -> Result<Outcome, discord::Error> {
    match result {
        Ok(()) => Ok(Outcome::Deleted),
        Err(discord::Error::Api {
            code: discord::Error::UNKNOWN_MESSAGE,
            ..
        }) => Ok(Outcome::Gone),
        Err(discord::Error::Api {
            code: discord::Error::SYSTEM_MESSAGE,
            message,
            ..
        }) => Ok(Outcome::Failed(message)),
        Err(error @ discord::Error::Ownership) => Ok(Outcome::Failed(error.to_string())),
        Err(error) => Err(error),
    }
}

pub async fn apply<R: Remover>(
    remover: &R,
    archive: &Archive,
    batches: &[Batch],
    parallel: usize,
    progress: impl FnMut(Summary),
) -> Result<(Summary, Vec<Stopped>), Error> {
    apply_until(remover, archive, batches, parallel, || false, progress).await
}

pub async fn apply_until<R: Remover>(
    remover: &R,
    archive: &Archive,
    batches: &[Batch],
    parallel: usize,
    stop: impl Fn() -> bool,
    mut progress: impl FnMut(Summary),
) -> Result<(Summary, Vec<Stopped>), Error> {
    let mut summary = Summary::default();
    let mut stopped = Vec::new();
    run_until(remover, batches, parallel, &stop, |event| {
        match event {
            Event::Item {
                channel,
                message,
                outcome,
            } => {
                let (state, detail) = match &outcome {
                    Outcome::Deleted => (State::Deleted, None),
                    Outcome::Gone => (State::Gone, None),
                    Outcome::Failed(detail) => (State::Failed, Some(detail.as_str())),
                };
                archive.mark(channel, message, state, detail)?;
                match outcome {
                    Outcome::Deleted => summary.deleted += 1,
                    Outcome::Gone => summary.gone += 1,
                    Outcome::Failed(_) => summary.failed += 1,
                }
            }
            Event::Stop {
                error: discord::Error::Cancelled,
                ..
            } => return Ok(()),
            Event::Stop { channel, error } => {
                if let discord::Error::Unauthorized = error {
                    return Err(error.into());
                }
                stopped.push(Stopped { channel, error });
            }
        }
        progress(summary);
        Ok::<_, Error>(())
    })
    .await?;
    Ok((summary, stopped))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashMap};

    use serde_json::value::RawValue;

    use super::*;
    use crate::discord::Record;

    #[derive(Default)]
    struct Fake {
        faults: HashMap<u64, (u16, u32)>,
        calls: RefCell<Vec<(u64, u64)>>,
    }

    impl Remover for Fake {
        async fn remove(&self, channel: Id, message: Id) -> Result<(), discord::Error> {
            self.calls.borrow_mut().push((channel.get(), message.get()));
            tokio::task::yield_now().await;
            match self.faults.get(&message.get()) {
                Some((401, _)) => Err(discord::Error::Unauthorized),
                Some((status, code)) => Err(discord::Error::Api {
                    status: *status,
                    code: *code,
                    message: format!("fault {code}"),
                }),
                None => Ok(()),
            }
        }
    }

    fn batch(channel: u64, messages: &[u64]) -> Batch {
        Batch {
            channel: Id::new(channel),
            messages: messages.iter().copied().map(Id::new).collect(),
        }
    }

    fn seeded() -> Archive {
        let mut archive = Archive::memory();
        for channel in [1, 2] {
            let raw = RawValue::from_string(format!(r#"{{"id":"{channel}","type":1}}"#)).unwrap();
            archive.save_channel(&Record::parse(raw).unwrap()).unwrap();
            let page: Vec<_> = (1..=4)
                .map(|index| {
                    let id = channel * 10 + index;
                    let raw =
                        RawValue::from_string(format!(r#"{{"id":"{id}","author":{{"id":"9"}}}}"#))
                            .unwrap();
                    Record::parse(raw).unwrap()
                })
                .collect();
            archive.append(Id::new(channel), &page).unwrap();
            archive
                .queue(Id::new(9), Id::new(channel), Id::new(0), None)
                .unwrap();
        }
        archive
    }

    #[test]
    fn classes() {
        let api = |status, code| {
            Err(discord::Error::Api {
                status,
                code,
                message: "why".into(),
            })
        };
        assert_eq!(classify(Ok(())).unwrap(), Outcome::Deleted);
        assert_eq!(classify(api(404, 10008)).unwrap(), Outcome::Gone);
        assert_eq!(
            classify(api(403, 50021)).unwrap(),
            Outcome::Failed("why".into())
        );
        assert!(matches!(
            classify(Err(discord::Error::Ownership)),
            Ok(Outcome::Failed(_))
        ));
        assert!(classify(api(404, 10003)).is_err());
        assert!(classify(api(403, 50001)).is_err());
        assert!(classify(api(403, 50013)).is_err());
        assert!(classify(api(400, 50083)).is_err());
        assert!(classify(Err(discord::Error::Unauthorized)).is_err());
    }

    #[tokio::test]
    async fn outcomes() {
        let archive = seeded();
        let mut fake = Fake::default();
        fake.faults.insert(12, (404, 10008));
        fake.faults.insert(13, (403, 50021));
        fake.faults.insert(22, (403, 50001));
        let batches = archive.pending(Id::new(9), None).unwrap();
        assert_eq!(
            batches,
            [batch(1, &[11, 12, 13, 14]), batch(2, &[21, 22, 23, 24])]
        );
        let mut last = Summary::default();
        let (summary, stopped) = apply(&fake, &archive, &batches, 2, |summary| last = summary)
            .await
            .unwrap();
        assert_eq!(
            summary,
            Summary {
                deleted: 3,
                gone: 1,
                failed: 1
            }
        );
        assert_eq!(last, summary);
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped[0].channel, Id::new(2));
        let mut calls = fake.calls.borrow().clone();
        calls.sort_unstable();
        assert_eq!(
            calls,
            [(1, 11), (1, 12), (1, 13), (1, 14), (2, 21), (2, 22)]
        );
        assert_eq!(
            archive.pending(Id::new(9), None).unwrap(),
            [batch(2, &[22, 23, 24])]
        );

        fake.faults.clear();
        fake.calls.borrow_mut().clear();
        let batches = archive.pending(Id::new(9), None).unwrap();
        let (summary, stopped) = apply(&fake, &archive, &batches, 2, |_| {}).await.unwrap();
        assert_eq!(summary.deleted, 3);
        assert!(stopped.is_empty());
        assert_eq!(fake.calls.borrow().len(), 3);
        assert_eq!(archive.pending(Id::new(9), None).unwrap(), []);
    }

    #[tokio::test]
    async fn stop_and_resume_only_reviewed_messages() {
        let author = Id::new(9);
        let channel = Id::new(1);
        let review = seeded()
            .review(author, &[channel], Id::new(11), None, Some(3), false)
            .unwrap();
        let (archive, batches) = review.confirm(author, "3").unwrap();
        let fake = Fake::default();
        let (summary, _) = apply_until(
            &fake,
            &archive,
            &batches,
            4,
            || !fake.calls.borrow().is_empty(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(summary.deleted, 1);
        assert_eq!(*fake.calls.borrow(), [(1, 12)]);
        let review = archive
            .review(author, &[channel], Id::new(11), None, None, true)
            .unwrap();
        let (archive, batches) = review.confirm(author, "2").unwrap();
        assert_eq!(batches, [batch(1, &[13, 14])]);
        let (summary, _) = apply(&fake, &archive, &batches, 4, |_| {}).await.unwrap();
        assert_eq!(summary.deleted, 2);
        assert_eq!(*fake.calls.borrow(), [(1, 12), (1, 13), (1, 14)]);
        assert_eq!(
            archive.pending(author, None).unwrap(),
            [batch(1, &[11]), batch(2, &[21, 22, 23, 24])]
        );
    }

    #[tokio::test]
    async fn unauthorized() {
        let archive = seeded();
        let mut fake = Fake::default();
        fake.faults.insert(11, (401, 0));
        let batches = archive.pending(Id::new(9), None).unwrap();
        let result = apply(&fake, &archive, &batches, 1, |_| {}).await;
        assert!(matches!(
            result,
            Err(Error::Discord(discord::Error::Unauthorized))
        ));
        assert_eq!(fake.calls.borrow().len(), 1);
        assert_eq!(archive.pending(Id::new(9), None).unwrap().len(), 2);
    }
}
