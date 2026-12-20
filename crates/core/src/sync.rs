use std::collections::{HashMap, HashSet};

use crate::{
    Error, Id,
    archive::Archive,
    discord,
    fetch::{self, Event, Job, Source},
    scope::Target,
};

#[derive(Debug)]
pub struct Report {
    pub channel: Id,
    pub messages: usize,
    pub error: Option<discord::Error>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub messages: usize,
}

pub async fn run<S: Source>(
    source: &S,
    archive: &mut Archive,
    targets: &[Target],
    full: bool,
    parallel: usize,
    mut progress: impl FnMut(Progress),
) -> Result<Vec<Report>, Error> {
    let mut saved = HashSet::new();
    let mut jobs = Vec::with_capacity(targets.len());
    for target in targets {
        if let Some(guild) = &target.guild
            && saved.insert(guild.data.id)
        {
            archive.save_guild(guild)?;
        }
        if let Some(parent) = &target.parent
            && saved.insert(parent.data.id)
        {
            archive.save_channel(parent)?;
        }
        archive.save_channel(&target.channel)?;
        let channel = target.id();
        if full {
            archive.rewind(channel)?;
        }
        jobs.push(Job {
            channel,
            after: archive.cursor(channel)?,
            before: None,
        });
    }

    let total = jobs.len();
    let mut counts: HashMap<Id, usize> = HashMap::new();
    let mut reports = Vec::with_capacity(total);
    let mut messages = 0;
    fetch::run(source, &jobs, parallel, |event| {
        match event {
            Event::Page { channel, page } => {
                archive.append(channel, &page)?;
                *counts.entry(channel).or_default() += page.len();
                messages += page.len();
            }
            Event::End { channel, error } => {
                if let Some(discord::Error::Unauthorized) = error {
                    return Err(discord::Error::Unauthorized.into());
                }
                reports.push(Report {
                    channel,
                    messages: counts.remove(&channel).unwrap_or(0),
                    error,
                });
            }
        }
        progress(Progress {
            done: reports.len(),
            total,
            messages,
        });
        Ok::<_, Error>(())
    })
    .await?;
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use serde_json::value::RawValue;

    use super::*;
    use crate::{discord::Record, fetch::tests::Fake};

    fn target(id: u64) -> Target {
        let raw = RawValue::from_string(format!(r#"{{"id":"{id}","type":1}}"#)).unwrap();
        Target {
            guild: None,
            parent: None,
            channel: Record::parse(raw).unwrap(),
        }
    }

    fn stored(archive: &Archive, channel: u64) -> usize {
        let mut count = 0;
        archive
            .read(Id::new(channel), Id::new(0), None, |_| {
                count += 1;
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
        count
    }

    fn sorted(mut reports: Vec<Report>) -> Vec<(u64, usize, bool)> {
        reports.sort_by_key(|report| report.channel);
        reports
            .iter()
            .map(|report| {
                (
                    report.channel.get(),
                    report.messages,
                    report.error.is_some(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn incremental() {
        let mut archive = Archive::memory();
        let targets = [target(1), target(2)];
        let mut fake = Fake::with([(1, (1..=250).collect()), (2, (1..=30).collect())]);
        let mut last = None;
        let reports = run(&fake, &mut archive, &targets, false, 4, |progress| {
            last = Some(progress);
        })
        .await
        .unwrap();
        assert_eq!(sorted(reports), [(1, 250, false), (2, 30, false)]);
        assert_eq!(
            last,
            Some(Progress {
                done: 2,
                total: 2,
                messages: 280
            })
        );
        assert_eq!(archive.cursor(Id::new(1)).unwrap(), Id::new(250));

        fake.channels.get_mut(&1).unwrap().extend(251..=260);
        fake.calls.set(0);
        let reports = run(&fake, &mut archive, &targets, false, 4, |_| {})
            .await
            .unwrap();
        assert_eq!(sorted(reports), [(1, 10, false), (2, 0, false)]);
        assert_eq!(fake.calls.get(), 2);
        assert_eq!(stored(&archive, 1), 260);

        fake.calls.set(0);
        let reports = run(&fake, &mut archive, &targets, true, 4, |_| {})
            .await
            .unwrap();
        assert_eq!(sorted(reports), [(1, 260, false), (2, 30, false)]);
        assert_eq!(stored(&archive, 1), 260);
    }

    #[tokio::test]
    async fn denied() {
        let mut archive = Archive::memory();
        let targets = [target(1), target(2)];
        let mut fake = Fake::with([(1, (1..=5).collect()), (2, (1..=5).collect())]);
        fake.denied.insert(2);
        let reports = run(&fake, &mut archive, &targets, false, 2, |_| {})
            .await
            .unwrap();
        assert_eq!(sorted(reports), [(1, 5, false), (2, 0, true)]);
        assert_eq!(stored(&archive, 1), 5);
        assert_eq!(stored(&archive, 2), 0);
    }
}
