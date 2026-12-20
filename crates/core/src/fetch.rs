use std::future::Future;

use futures_util::{StreamExt, future::try_join, stream};
use tokio::sync::mpsc;

use crate::{
    Id,
    discord::{BATCH, Client, Error, Message, Record},
};

pub trait Source {
    fn page(
        &self,
        channel: Id,
        after: Id,
    ) -> impl Future<Output = Result<Vec<Record<Message>>, Error>>;
}

impl Source for Client {
    fn page(
        &self,
        channel: Id,
        after: Id,
    ) -> impl Future<Output = Result<Vec<Record<Message>>, Error>> {
        self.messages(channel, after)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Job {
    pub channel: Id,
    pub after: Id,
    pub before: Option<Id>,
}

#[derive(Debug)]
pub enum Event {
    Page {
        channel: Id,
        page: Vec<Record<Message>>,
    },
    End {
        channel: Id,
        error: Option<Error>,
    },
}

pub async fn run<S: Source, E>(
    source: &S,
    jobs: &[Job],
    parallel: usize,
    mut sink: impl FnMut(Event) -> Result<(), E>,
) -> Result<(), E> {
    let parallel = parallel.max(1);
    let (tx, mut rx) = mpsc::channel(parallel);
    let fetch = async move {
        stream::iter(jobs)
            .for_each_concurrent(parallel, |job| {
                let tx = tx.clone();
                async move {
                    let error = pull(source, *job, &tx).await.err();
                    let end = Event::End {
                        channel: job.channel,
                        error,
                    };
                    let _ = tx.send(end).await;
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
    try_join(fetch, write).await.map(|_| ())
}

async fn pull<S: Source>(source: &S, job: Job, tx: &mpsc::Sender<Event>) -> Result<(), Error> {
    let mut after = job.after;
    loop {
        let mut page = source.page(job.channel, after).await?;
        let done = advance(&mut page, &mut after, job.before);
        if !page.is_empty() {
            let event = Event::Page {
                channel: job.channel,
                page,
            };
            if tx.send(event).await.is_err() {
                return Ok(());
            }
        }
        if done {
            return Ok(());
        }
    }
}

fn advance(page: &mut Vec<Record<Message>>, after: &mut Id, before: Option<Id>) -> bool {
    let mut done = page.len() < BATCH;
    if let Some(last) = page.last() {
        *after = last.data.id;
    }
    if let Some(before) = before {
        let keep = page.partition_point(|message| message.data.id < before);
        done |= keep < page.len();
        page.truncate(keep);
    }
    done
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        cell::Cell,
        collections::{HashMap, HashSet},
        convert::Infallible,
    };

    use serde_json::value::RawValue;

    use super::*;

    pub(crate) fn page(ids: impl IntoIterator<Item = u64>) -> Vec<Record<Message>> {
        ids.into_iter()
            .map(|id| {
                let raw = RawValue::from_string(format!(r#"{{"id":"{id}"}}"#)).unwrap();
                Record::parse(raw).unwrap()
            })
            .collect()
    }

    #[derive(Default)]
    pub(crate) struct Fake {
        pub channels: HashMap<u64, Vec<u64>>,
        pub denied: HashSet<u64>,
        pub active: Cell<usize>,
        pub peak: Cell<usize>,
        pub calls: Cell<usize>,
    }

    impl Fake {
        pub(crate) fn with(channels: impl IntoIterator<Item = (u64, Vec<u64>)>) -> Self {
            Self {
                channels: channels.into_iter().collect(),
                ..Self::default()
            }
        }
    }

    impl Source for Fake {
        async fn page(&self, channel: Id, after: Id) -> Result<Vec<Record<Message>>, Error> {
            self.calls.set(self.calls.get() + 1);
            self.active.set(self.active.get() + 1);
            self.peak.set(self.peak.get().max(self.active.get()));
            tokio::task::yield_now().await;
            self.active.set(self.active.get() - 1);
            if self.denied.contains(&channel.get()) {
                return Err(Error::Api {
                    status: 403,
                    code: 50001,
                    message: "Missing Access".into(),
                });
            }
            let ids = self
                .channels
                .get(&channel.get())
                .cloned()
                .unwrap_or_default();
            Ok(page(
                ids.into_iter().filter(|id| *id > after.get()).take(BATCH),
            ))
        }
    }

    fn job(channel: u64, after: u64, before: Option<u64>) -> Job {
        Job {
            channel: Id::new(channel),
            after: Id::new(after),
            before: before.map(Id::new),
        }
    }

    async fn collect(
        fake: &Fake,
        jobs: &[Job],
        parallel: usize,
    ) -> (HashMap<u64, Vec<u64>>, Vec<(u64, bool)>) {
        let mut seen: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut ends = Vec::new();
        run(fake, jobs, parallel, |event| {
            match event {
                Event::Page { channel, page } => seen
                    .entry(channel.get())
                    .or_default()
                    .extend(page.iter().map(|message| message.data.id.get())),
                Event::End { channel, error } => ends.push((channel.get(), error.is_some())),
            }
            Ok::<_, Infallible>(())
        })
        .await
        .unwrap();
        (seen, ends)
    }

    #[test]
    fn paging() {
        let mut full = page(1..=100);
        let mut after = Id::new(0);
        assert!(!advance(&mut full, &mut after, None));
        assert_eq!(after, Id::new(100));
        assert_eq!(full.len(), 100);

        let mut short = page(101..=130);
        assert!(advance(&mut short, &mut after, None));
        assert_eq!(after, Id::new(130));

        let mut empty = page([]);
        assert!(advance(&mut empty, &mut after, None));
        assert_eq!(after, Id::new(130));
    }

    #[test]
    fn bounded() {
        let mut inside = page(1..=100);
        let mut after = Id::new(0);
        assert!(!advance(&mut inside, &mut after, Some(Id::new(500))));
        assert_eq!(inside.len(), 100);

        let mut across = page(101..=200);
        assert!(advance(&mut across, &mut after, Some(Id::new(150))));
        assert_eq!(across.len(), 49);
        assert_eq!(across.last().unwrap().data.id, Id::new(149));
    }

    #[tokio::test]
    async fn whole() {
        let fake = Fake::with([
            (1, (1..=250).collect()),
            (2, vec![]),
            (3, (1..=100).collect()),
        ]);
        let jobs = [job(1, 0, None), job(2, 0, None), job(3, 0, None)];
        let (seen, mut ends) = collect(&fake, &jobs, 2).await;
        assert_eq!(seen[&1], (1..=250).collect::<Vec<_>>());
        assert_eq!(seen[&3], (1..=100).collect::<Vec<_>>());
        assert!(!seen.contains_key(&2));
        ends.sort_unstable();
        assert_eq!(ends, [(1, false), (2, false), (3, false)]);
        assert_eq!(fake.calls.get(), 3 + 1 + 2);
    }

    #[tokio::test]
    async fn ranged() {
        let fake = Fake::with([(1, (1..=250).collect())]);
        let (seen, ends) = collect(&fake, &[job(1, 40, Some(120))], 1).await;
        assert_eq!(seen[&1], (41..=119).collect::<Vec<_>>());
        assert_eq!(ends, [(1, false)]);
        assert_eq!(fake.calls.get(), 1);
    }

    #[tokio::test]
    async fn isolated() {
        let mut fake = Fake::with([(1, (1..=5).collect()), (2, (1..=5).collect())]);
        fake.denied.insert(2);
        let (seen, mut ends) = collect(&fake, &[job(1, 0, None), job(2, 0, None)], 4).await;
        assert_eq!(seen[&1], [1, 2, 3, 4, 5]);
        assert!(!seen.contains_key(&2));
        ends.sort_unstable();
        assert_eq!(ends, [(1, false), (2, true)]);
    }

    #[tokio::test]
    async fn concurrent() {
        let channels: Vec<_> = (1..=20).map(|id| (id, (1..=150).collect())).collect();
        let jobs: Vec<_> = (1..=20).map(|id| job(id, 0, None)).collect();
        let fake = Fake::with(channels);
        let (seen, ends) = collect(&fake, &jobs, 4).await;
        assert_eq!(seen.len(), 20);
        assert_eq!(ends.len(), 20);
        assert_eq!(fake.peak.get(), 4);

        let serial = Fake::with([(1, (1..=150).collect()), (2, (1..=150).collect())]);
        collect(&serial, &[job(1, 0, None), job(2, 0, None)], 1).await;
        assert_eq!(serial.peak.get(), 1);
    }

    #[tokio::test]
    async fn aborted() {
        let fake = Fake::with([(1, (1..=1000).collect())]);
        let mut pages = 0;
        let result = run(&fake, &[job(1, 0, None)], 1, |_| {
            pages += 1;
            if pages == 2 { Err("stop") } else { Ok(()) }
        })
        .await;
        assert_eq!(result, Err("stop"));
        assert!(fake.calls.get() < 10);
    }
}
