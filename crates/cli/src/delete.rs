use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use jiff::Timestamp;
use pdce_core::{
    archive::Archive,
    discord::{Client, User},
    package::Package,
    purge,
    scope::Scope,
};

use crate::{
    Select, moment,
    output::{Meter, stdout, tally},
    range,
};

const WIDTH: usize = 100;

#[derive(Subcommand)]
pub enum Delete {
    #[command(about = "Queue your archived messages for deletion")]
    Plan(Plan),
    #[command(about = "Show what is queued")]
    Show {
        #[arg(long, help = "List each queued message")]
        list: bool,
    },
    #[command(about = "Delete the queued messages from Discord")]
    Apply(Apply),
    #[command(about = "Empty the queue without deleting anything")]
    Clear,
}

#[derive(Args)]
pub struct Plan {
    #[command(flatten)]
    select: Select,
    #[arg(
        long,
        value_name = "TIME",
        value_parser = moment,
        help = "Only queue messages sent at or after this time"
    )]
    after: Option<Timestamp>,
    #[arg(
        long,
        value_name = "TIME",
        value_parser = moment,
        help = "Only queue messages sent before this time"
    )]
    before: Option<Timestamp>,
    #[arg(
        long,
        value_name = "PATH",
        help = "Find your messages in a Discord data package (zip or folder) instead of the archive"
    )]
    package: Option<PathBuf>,
}

#[derive(Args)]
pub struct Apply {
    #[arg(long, value_name = "N", help = "Delete at most this many messages")]
    limit: Option<usize>,
    #[arg(
        long,
        default_value_t = purge::PARALLEL,
        value_name = "N",
        help = "Channels to work on at once"
    )]
    parallel: usize,
    #[arg(long, help = "Delete without asking for confirmation")]
    yes: bool,
}

pub async fn plan(
    client: impl Fn() -> Result<Client>,
    archive: &mut Archive,
    args: Plan,
) -> Result<()> {
    let (after, before) = range(args.after, args.before);
    let scope = Scope::from(args.select);
    let mut messages = 0;
    let mut channels = 0;
    let owner = if let Some(path) = &args.package {
        let mut package = Package::open(path)?;
        let author = match package.user() {
            Some(author) => author,
            None => client()?.me().await?.id,
        };
        for listing in package.channels().to_vec() {
            if !listing.matches(&scope) {
                continue;
            }
            let entries = package.messages(&listing)?;
            let wanted: Vec<_> = entries
                .iter()
                .filter(|entry| entry.id > after && before.is_none_or(|before| entry.id < before))
                .map(|entry| (entry.id, entry.content.as_str()))
                .collect();
            if wanted.is_empty() {
                continue;
            }
            let count = archive.enqueue(author, listing.id, &listing.label, wanted)?;
            messages += count;
            channels += usize::from(count > 0);
        }
        format!("account {author}")
    } else {
        let me = client()?.me().await?;
        for channel in archive.select(&scope)? {
            let count = archive.queue(me.id, channel, after, before)?;
            messages += count;
            channels += usize::from(count > 0);
        }
        me.title().to_owned()
    };
    if messages == 0 {
        eprintln!("nothing new to queue for {owner}");
        return Ok(());
    }
    eprintln!(
        "queued {} from {} for {owner}",
        tally(messages, "message"),
        tally(channels, "channel")
    );
    eprintln!("review with `pdce delete show --list`, then run `pdce delete apply`");
    Ok(())
}

pub fn show(archive: &Archive, list: bool) -> Result<()> {
    let mut out = stdout();
    if list {
        archive.queued(|channel, message, content| {
            let time = i64::try_from(message.millis())
                .ok()
                .and_then(|millis| Timestamp::from_millisecond(millis).ok())
                .map(|time| format!("{time:.3}"))
                .unwrap_or_default();
            let text = brief(content.unwrap_or_default());
            writeln!(out, "{channel}\t{message}\t{time}\t{text}").map_err(anyhow::Error::from)
        })?;
        out.flush()?;
        return Ok(());
    }
    let mut pending = 0;
    let mut done = 0;
    let mut failed = 0;
    for row in archive.tally()? {
        let label = archive.label(row.channel)?;
        writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{label}",
            row.channel, row.pending, row.deleted, row.gone, row.failed
        )?;
        pending += row.pending;
        done += row.deleted + row.gone;
        failed += row.failed;
    }
    out.flush()?;
    eprintln!("{pending} pending, {done} deleted, {failed} failed");
    Ok(())
}

pub async fn apply(client: &Client, archive: &Archive, args: &Apply) -> Result<()> {
    let me = client.me().await?;
    let others = archive.strangers(me.id)?;
    if others > 0 {
        eprintln!(
            "ignoring {} queued for another account",
            tally(others, "message")
        );
    }
    let batches = archive.pending(me.id, args.limit)?;
    let total: usize = batches.iter().map(|batch| batch.messages.len()).sum();
    if total == 0 {
        eprintln!("nothing to delete");
        return Ok(());
    }
    if !args.yes {
        confirm(total, batches.len(), &me)?;
    }

    let meter = Meter::new();
    let (summary, stopped) = purge::apply(client, archive, &batches, args.parallel, |summary| {
        meter.show(format_args!(
            "{}/{total} deleted",
            summary.deleted + summary.gone
        ));
    })
    .await?;
    meter.clear();

    for stop in &stopped {
        eprintln!(
            "stopped {} ({}): {}",
            archive.label(stop.channel)?,
            stop.channel,
            stop.error
        );
    }
    eprintln!(
        "deleted {}, {} already gone, {} failed",
        tally(summary.deleted, "message"),
        summary.gone,
        summary.failed
    );
    if !stopped.is_empty() {
        bail!(
            "{} stopped early; their messages stay queued",
            tally(stopped.len(), "channel")
        );
    }
    Ok(())
}

pub fn clear(archive: &Archive) -> Result<()> {
    let count = archive.discard()?;
    eprintln!("removed {} from the queue", tally(count, "message"));
    Ok(())
}

fn confirm(total: usize, channels: usize, me: &User) -> Result<()> {
    if !io::stdin().is_terminal() {
        bail!("refusing to delete without confirmation: pass --yes");
    }
    eprint!(
        "This permanently deletes {} from {} as {}. Type {total} to confirm: ",
        tally(total, "message"),
        tally(channels, "channel"),
        me.title()
    );
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .context("cannot read the confirmation")?;
    if answer.trim() != total.to_string() {
        bail!("cancelled; nothing was deleted");
    }
    Ok(())
}

fn brief(content: &str) -> String {
    let mut text: String = content
        .chars()
        .map(|char| if char.is_control() { ' ' } else { char })
        .take(WIDTH)
        .collect();
    if content.chars().count() > WIDTH {
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn briefs() {
        assert_eq!(brief("a\tb\nc"), "a b c");
        assert_eq!(brief(""), "");
        let long = "é".repeat(150);
        let short = brief(&long);
        assert_eq!(short.chars().count(), WIDTH + 1);
        assert!(short.ends_with('…'));
    }
}
