use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    fmt::Write as _,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use jiff::{Timestamp, tz::TimeZone};
use pdce_core::{
    Id,
    archive::Archive,
    discord::{self, Client},
    export::{self, Files, Format, Head, Names, Options, Writer},
    fetch::{self, Event, Job},
    media::{self, Store, Web},
    scope::{self, Scope, Target as Source},
    sync::{self, Report},
};

use crate::output::{Meter, Pending, Target, tally};

pub struct Plan {
    pub scope: Scope,
    pub output: Option<PathBuf>,
    pub db: PathBuf,
    pub media: bool,
    pub after: Id,
    pub before: Option<Id>,
    pub parallel: usize,
    pub format: Format,
    pub zone: TimeZone,
}

impl Plan {
    fn options(&self, names: Names) -> Options {
        Options {
            format: self.format,
            zone: self.zone.clone(),
            names,
        }
    }
}

pub struct Synced {
    pub ready: Vec<Id>,
    pub names: Names,
    pub verdict: Result<()>,
}

pub async fn sync(
    client: &Client,
    archive: &mut Archive,
    scope: &Scope,
    full: bool,
    parallel: usize,
) -> Result<Synced> {
    let author = client.me().await?.id;
    archive.check(author)?;
    let (sources, names) = resolve(client, scope).await?;
    archive.bind(author)?;
    let meter = Meter::new();
    let reports = sync::run(client, archive, &sources, full, parallel, |progress| {
        meter.show(format_args!(
            "{}/{} channels, {} messages",
            progress.done, progress.total, progress.messages
        ));
    })
    .await?;
    meter.clear();
    let verdict = summarize("synced", &reports, &titles(&sources));
    let complete: HashSet<_> = reports
        .iter()
        .filter(|report| report.error.is_none())
        .map(|report| report.channel)
        .collect();
    let ready = sources
        .iter()
        .map(Source::id)
        .filter(|id| complete.contains(id))
        .collect();
    Ok(Synced {
        ready,
        names,
        verdict,
    })
}

pub async fn media(
    client: Option<&Client>,
    archive: &Archive,
    channels: &[Id],
    options: media::Options,
) -> Result<()> {
    let home = archive
        .home()
        .context("this archive has nowhere to keep files")?;
    let store = Store::beside(home);
    let web = Web::new(client)?;
    let meter = Meter::new();
    let outcome = media::run(&web, archive, &store, channels, options, |summary| {
        let done = summary.checked();
        meter.show(format_args!(
            "{done} attachments checked, {} saved",
            summary.saved
        ));
    })
    .await?;
    meter.clear();
    let summary = outcome.summary;
    eprintln!(
        "saved {} ({})",
        tally(summary.saved, "attachment"),
        size(summary.bytes)
    );
    if summary.expired > 0 {
        let reason = if client.is_some() {
            "expired or no longer accessible"
        } else {
            "unavailable, set PDCE_TOKEN to refresh expired links"
        };
        eprintln!("{} {reason}", tally(summary.expired, "attachment"));
    }
    if let Some(error) = outcome.error {
        bail!(
            "{} failed, the first with: {error}",
            tally(summary.failed, "attachment")
        );
    }
    Ok(())
}

fn size(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GB", 1 << 30), ("MB", 1 << 20), ("KB", 1 << 10)];
    for (unit, scale) in UNITS {
        if bytes >= scale {
            return format!("{}.{} {unit}", bytes / scale, bytes % scale * 10 / scale);
        }
    }
    format!("{bytes} B")
}

pub async fn archived(
    client: &Client,
    archive: &mut Archive,
    plan: &Plan,
    download: bool,
) -> Result<()> {
    let synced = sync(client, archive, &plan.scope, false, plan.parallel).await?;
    let result = if download {
        let options = media::Options {
            after: plan.after,
            before: plan.before,
            parallel: plan.parallel,
            ..media::Options::default()
        };
        media(Some(client), archive, &synced.ready, options).await
    } else {
        Ok(())
    };
    let mut names = archive.names()?;
    names.merge(synced.names);
    render(archive, &synced.ready, plan, names)?;
    result?;
    synced.verdict
}

pub fn offline(archive: &Archive, plan: &Plan) -> Result<()> {
    render(
        archive,
        &archive.select(&plan.scope)?,
        plan,
        archive.names()?,
    )
}

pub async fn direct(client: &Client, plan: &Plan) -> Result<()> {
    let (sources, names) = resolve(client, &plan.scope).await?;
    let options = plan.options(names);
    let ids: Vec<Id> = sources.iter().map(Source::id).collect();
    let place = Place::new(plan, &ids)?;
    let exported = Timestamp::now();
    let lookup: HashMap<Id, &Source> = sources.iter().map(|source| (source.id(), source)).collect();
    let jobs: Vec<Job> = sources
        .iter()
        .map(|source| Job {
            channel: source.id(),
            after: plan.after,
            before: plan.before,
        })
        .collect();

    let begin = |channel: Id| -> Result<(Writer<'_, Box<dyn Write>>, Pending)> {
        let source = lookup[&channel];
        let guild = source.guild.as_deref();
        let parent = source.parent.as_deref();
        let head = Head {
            exported,
            guild: guild.map(|guild| guild.raw.get()),
            parent: parent.map(|parent| parent.raw.get()),
            channel: source.channel.raw.get(),
        };
        let parent = parent.map(|parent| parent.data.title());
        let name = export::name(
            guild.map(|guild| guild.data.name.as_str()),
            parent.as_deref(),
            &source.channel.data,
        );
        let (out, pending) = place.open(&name, &plan.db)?;
        Ok((Writer::new(out, &head, &options)?, pending))
    };

    let meter = Meter::new();
    let mut open: HashMap<Id, (Writer<'_, Box<dyn Write>>, Pending)> = HashMap::new();
    let mut reports: Vec<Report> = Vec::with_capacity(jobs.len());
    let mut seen = 0;
    fetch::run(client, &jobs, plan.parallel, |event| {
        match event {
            Event::Page { channel, page } => {
                let (writer, _) = match open.entry(channel) {
                    Entry::Occupied(entry) => entry.into_mut(),
                    Entry::Vacant(entry) => entry.insert(begin(channel)?),
                };
                for message in &page {
                    writer.write(message.raw.get())?;
                }
                seen += page.len();
            }
            Event::End { channel, error } => {
                if let Some(discord::Error::Unauthorized) = error {
                    bail!(discord::Error::Unauthorized);
                }
                let writer = open.remove(&channel);
                let mut messages = 0;
                if error.is_none() {
                    let (writer, pending) = match writer {
                        Some(writer) => writer,
                        None => begin(channel)?,
                    };
                    messages = writer.finish()?;
                    pending.commit()?;
                }
                reports.push(Report {
                    channel,
                    messages,
                    error,
                });
            }
        }
        meter.show(format_args!(
            "{}/{} channels, {seen} messages",
            reports.len(),
            jobs.len()
        ));
        Ok(())
    })
    .await?;
    meter.clear();
    summarize("exported", &reports, &titles(&sources))
}

fn render(archive: &Archive, channels: &[Id], plan: &Plan, names: Names) -> Result<()> {
    let options = plan.options(names);
    let place = Place::new(plan, channels)?;
    let mut media = if plan.media {
        let folder = match &place {
            Place::Folder(path, _) => path.as_path(),
            Place::File(path) => path
                .parent()
                .context("output file needs a parent directory")?,
            Place::Stdout => bail!("--media requires an output path"),
        };
        Some(Files::new(archive, folder)?)
    } else {
        None
    };
    let exported = Timestamp::now();
    let mut skipped = 0;
    let mut files = 0;
    let mut total = 0;
    for channel in channels {
        let Some(stored) = archive.load(*channel)? else {
            if place.single() {
                bail!("channel {channel} is not in the archive");
            }
            skipped += 1;
            eprintln!("skipped {channel}: not in the archive");
            continue;
        };
        let head = Head::stored(exported, &stored);
        let name = stored
            .name()
            .with_context(|| format!("the archive holds unreadable data for {channel}"))?;
        let (out, pending) = place.open(&name, &plan.db)?;
        total += Writer::new(out, &head, &options)?.write_archive(
            archive,
            *channel,
            plan.after,
            plan.before,
            media.as_mut(),
        )?;
        pending.commit()?;
        files += 1;
    }
    if let Some(media) = media
        && media.missing > 0
    {
        eprintln!(
            "{} unavailable locally, kept original links",
            tally(media.missing, "attachment")
        );
    }
    if files == 0 {
        bail!("nothing in the archive matches");
    }
    eprintln!(
        "exported {} from {}",
        tally(total, "message"),
        tally(files, "channel")
    );
    if skipped > 0 {
        bail!("{} missing from the archive", tally(skipped, "channel"));
    }
    Ok(())
}

enum Place {
    Stdout,
    File(PathBuf),
    Folder(PathBuf, &'static str),
}

impl Place {
    fn new(plan: &Plan, channels: &[Id]) -> Result<Self> {
        let single = plan.scope.single().filter(|id| channels == [*id]);
        let place = match (single, &plan.output) {
            (Some(_), None) => Self::Stdout,
            (Some(_), Some(path)) => Self::File(path.clone()),
            (None, path) => {
                let folder = path.clone().unwrap_or_else(|| PathBuf::from("."));
                fs::create_dir_all(&folder)
                    .with_context(|| format!("cannot create {}", folder.display()))?;
                Self::Folder(folder, plan.format.extension())
            }
        };
        Ok(place)
    }

    fn single(&self) -> bool {
        !matches!(self, Self::Folder(..))
    }

    fn open(&self, name: &str, db: &Path) -> Result<Target> {
        let path = match self {
            Self::Stdout => return Ok(Pending::stdout()),
            Self::File(path) => path.clone(),
            Self::Folder(folder, extension) => folder.join(format!("{name}.{extension}")),
        };
        export::protect(db, &path)?;
        Pending::file(&path)
    }
}

async fn resolve(client: &Client, scope: &Scope) -> Result<(Vec<Source>, Names)> {
    let resolved = scope::resolve(client, scope).await?;
    if resolved.hidden > 0 {
        eprintln!(
            "left out {} this account cannot read",
            tally(resolved.hidden, "channel")
        );
    }
    Ok((resolved.targets, resolved.names))
}

fn titles(sources: &[Source]) -> HashMap<Id, String> {
    sources
        .iter()
        .map(|source| (source.id(), source.channel.data.title()))
        .collect()
}

fn summarize(verb: &str, reports: &[Report], titles: &HashMap<Id, String>) -> Result<()> {
    let mut messages = 0;
    let mut done = 0;
    let mut skipped = 0;
    let mut failed = 0;
    for report in reports {
        let title = titles.get(&report.channel).map_or("", String::as_str);
        match &report.error {
            None => {
                messages += report.messages;
                done += 1;
            }
            Some(discord::Error::Api { status: 403, .. }) => {
                eprintln!("skipped {title} ({}): no access", report.channel);
                skipped += 1;
            }
            Some(error) => {
                eprintln!("failed {title} ({}): {error}", report.channel);
                failed += 1;
            }
        }
    }
    let mut line = format!(
        "{verb} {} from {}",
        tally(messages, "message"),
        tally(done, "channel")
    );
    if skipped > 0 {
        write!(line, ", {skipped} skipped")?;
    }
    if failed > 0 {
        write!(line, ", {failed} failed")?;
    }
    eprintln!("{line}");
    if failed > 0 {
        bail!("{} failed", tally(failed, "channel"));
    }
    if done == 0 {
        bail!("no channel could be read");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1024), "1.0 KB");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(5 << 20), "5.0 MB");
        assert_eq!(size((3 << 30) + (1 << 29)), "3.5 GB");
    }
}
