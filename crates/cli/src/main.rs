mod delete;
mod list;
mod output;
mod transfer;

use std::{io, path::PathBuf, process::ExitCode};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use pdce_core::{
    Id, PARALLEL,
    archive::{self, Archive},
    discord::{Client, Token},
    export, media,
    scope::Scope,
};

#[derive(Parser)]
#[command(name = "pdce", version, about)]
struct Cli {
    #[arg(
        long,
        env = "PDCE_TOKEN",
        hide_env_values = true,
        help = "Discord token"
    )]
    token: Option<String>,
    #[arg(long, help = "Treat the token as a bot token")]
    bot: bool,
    #[arg(long, env = "PDCE_DB", help = "Archive database location")]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "List the servers the account is in")]
    Guilds,
    #[command(about = "List the channels in a server")]
    Channels {
        #[arg(help = "Server ID")]
        guild: Id,
    },
    #[command(about = "List direct message channels")]
    Dms,
    #[command(
        about = "Import your messages from a Discord data package without contacting Discord"
    )]
    Import {
        #[arg(help = "Package zip or extracted directory")]
        path: PathBuf,
        #[arg(long, help = "Owner ID for packages without account details")]
        account: Option<Id>,
    },
    #[command(about = "Fetch new messages into the archive")]
    Sync(Sync),
    #[command(about = "Download missing attachments for archived messages without syncing")]
    Media(Media),
    #[command(about = "Export messages as JSON, HTML, plain text, or CSV")]
    Export(Export),
    #[command(subcommand, about = "Delete your own messages")]
    Delete(delete::Delete),
}

#[derive(Args)]
struct Select {
    #[command(flatten)]
    pick: Pick,
    #[arg(long = "no-threads", help = "Leave out threads and forum posts")]
    bare: bool,
}

#[derive(Args)]
#[group(required = true, multiple = true)]
struct Pick {
    #[arg(value_name = "CHANNEL", help = "Channel IDs")]
    channels: Vec<Id>,
    #[arg(
        long = "guild",
        value_name = "ID",
        help = "Every channel in this server; repeatable"
    )]
    guilds: Vec<Id>,
    #[arg(long, help = "Every direct message channel")]
    dms: bool,
    #[arg(long, help = "Every server and direct message channel")]
    all: bool,
}

impl From<Select> for Scope {
    fn from(select: Select) -> Self {
        Self {
            channels: select.pick.channels,
            guilds: select.pick.guilds,
            dms: select.pick.dms,
            all: select.pick.all,
            threads: !select.bare,
        }
    }
}

#[derive(Args)]
struct Sync {
    #[command(flatten)]
    select: Select,
    #[arg(long, help = "Fetch whole channels again, refreshing stored messages")]
    full: bool,
    #[arg(long, help = "Also download the attachments of the synced channels")]
    media: bool,
    #[arg(
        long,
        default_value_t = PARALLEL,
        value_name = "N",
        help = "Channels to fetch at once"
    )]
    parallel: usize,
}

#[derive(Args)]
struct Media {
    #[command(flatten)]
    select: Select,
    #[arg(
        long,
        default_value_t = PARALLEL,
        value_name = "N",
        help = "Messages to download from at once"
    )]
    parallel: usize,
    #[arg(long, value_name = "TIME", value_parser = moment, help = "Only download files from messages sent at or after this time")]
    after: Option<Timestamp>,
    #[arg(long, value_name = "TIME", value_parser = moment, help = "Only download files from messages sent before this time")]
    before: Option<Timestamp>,
}

#[derive(Args)]
struct Export {
    #[command(flatten)]
    select: Select,
    #[arg(
        short,
        long,
        value_name = "PATH",
        help = "Output file for one channel, or directory for several"
    )]
    output: Option<PathBuf>,
    #[arg(short, long, value_enum, default_value_t, help = "Output format")]
    format: Format,
    #[arg(long, help = "Show times in UTC instead of the local time zone")]
    utc: bool,
    #[arg(
        long,
        value_name = "TIME",
        value_parser = moment,
        help = "Only include messages sent at or after this time"
    )]
    after: Option<Timestamp>,
    #[arg(
        long,
        value_name = "TIME",
        value_parser = moment,
        help = "Only include messages sent before this time"
    )]
    before: Option<Timestamp>,
    #[command(flatten)]
    attachments: Attachments,
    #[command(flatten)]
    source: Source,
    #[arg(
        long,
        default_value_t = PARALLEL,
        value_name = "N",
        help = "Channels to fetch at once"
    )]
    parallel: usize,
}

#[derive(Args)]
#[group(multiple = false)]
struct Attachments {
    #[arg(
        long,
        requires_all = ["output", "Source"],
        help = "Copy saved attachments next to HTML, text or CSV output (requires --archive or --offline)"
    )]
    media: bool,
    #[arg(
        long,
        requires = "output",
        conflicts_with = "offline",
        help = "Sync to the archive, download missing attachments in range and include them in HTML, text or CSV"
    )]
    download_media: bool,
}

#[derive(Args)]
#[group(multiple = false)]
struct Source {
    #[arg(long, help = "Sync into the archive, then export from it")]
    archive: bool,
    #[arg(
        long,
        help = "Export what the archive already holds without contacting Discord"
    )]
    offline: bool,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum Format {
    #[default]
    Json,
    Text,
    Csv,
    Html,
}

impl From<Format> for export::Format {
    fn from(format: Format) -> Self {
        match format {
            Format::Json => Self::Json,
            Format::Text => Self::Text,
            Format::Csv => Self::Csv,
            Format::Html => Self::Html,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) if pipe(&err) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    let Cli {
        token,
        bot,
        db,
        command,
    } = cli;
    let client = || connect(token.as_deref(), bot);
    match command {
        Command::Guilds => list::guilds(&client()?).await,
        Command::Channels { guild } => list::channels(&client()?, guild).await,
        Command::Dms => list::dms(&client()?).await,
        Command::Import { path, account } => {
            let mut package = pdce_core::package::Package::open(&path)?;
            let meter = output::Meter::new();
            let report = store(db)?.import(&mut package, account, |done, total| {
                meter.show(format_args!("{done}/{total} channels imported"));
            })?;
            meter.clear();
            eprintln!(
                "imported {} messages from {} channels for account {} ({} already archived)",
                report.messages,
                report.channels.len(),
                report.author,
                report.existing
            );
            Ok(())
        }
        Command::Sync(args) => {
            let scope = Scope::from(args.select);
            let mut archive = store(db)?;
            let client = client()?;
            let synced =
                transfer::sync(&client, &mut archive, &scope, args.full, args.parallel).await?;
            if args.media {
                let options = media::Options {
                    parallel: args.parallel,
                    ..media::Options::default()
                };
                transfer::media(Some(&client), &archive, &synced.ready, options).await?;
            }
            synced.verdict
        }
        Command::Media(args) => {
            let archive = store(db)?;
            let channels = archive.select(&Scope::from(args.select))?;
            anyhow::ensure!(!channels.is_empty(), "nothing in the archive matches");
            for channel in &channels {
                anyhow::ensure!(
                    archive.load(*channel)?.is_some(),
                    "channel {channel} is not in the archive"
                );
            }
            let (after, before) = range(args.after, args.before)?;
            let options = media::Options {
                after,
                before,
                parallel: args.parallel,
                ..media::Options::default()
            };
            let client = token.as_ref().map(|_| client()).transpose()?;
            if let Some(client) = &client {
                archive.check(client.me().await?.id)?;
            }
            transfer::media(client.as_ref(), &archive, &channels, options).await
        }
        Command::Export(args) => export_messages(args, db, client).await,
        Command::Delete(delete::Delete::Plan(args)) => {
            delete::plan(client, &store(db)?, args).await
        }
        Command::Delete(delete::Delete::Show { plan, list }) => {
            delete::show(&store(db)?, plan, list)
        }
        Command::Delete(delete::Delete::Apply(args)) => {
            delete::apply(&client()?, &store(db)?, &args).await
        }
        Command::Delete(delete::Delete::Clear { plan }) => delete::clear(&store(db)?, plan),
    }
}

async fn export_messages(
    args: Export,
    db: Option<PathBuf>,
    client: impl Fn() -> Result<Client>,
) -> Result<()> {
    let download = args.attachments.download_media;
    let media = args.attachments.media || download;
    if media {
        anyhow::ensure!(
            !matches!(args.format, Format::Json),
            "attachment export requires --format html, text or csv"
        );
    }
    let (after, before) = range(args.after, args.before)?;
    let path = database(db.clone())?;
    if let Some(output) = &args.output {
        export::protect(&path, output)?;
    }
    let plan = transfer::Plan {
        db: path,
        scope: Scope::from(args.select),
        output: args.output,
        media,
        after,
        before,
        parallel: args.parallel,
        format: args.format.into(),
        zone: if args.utc {
            TimeZone::UTC
        } else {
            TimeZone::system()
        },
    };
    if args.source.offline {
        transfer::offline(&store(db)?, &plan)
    } else if args.source.archive || download {
        transfer::archived(&client()?, &mut store(db)?, &plan, download).await
    } else {
        transfer::direct(&client()?, &plan).await
    }
}

fn range(after: Option<Timestamp>, before: Option<Timestamp>) -> Result<(Id, Option<Id>)> {
    if let (Some(start), Some(end)) = (after, before) {
        anyhow::ensure!(start < end, "--after must be earlier than --before");
    }
    let after = after.map_or(Id::new(0), |time| {
        Id::new(bound(time).get().saturating_sub(1))
    });
    Ok((after, before.map(bound)))
}

fn connect(token: Option<&str>, bot: bool) -> Result<Client> {
    let token = token
        .context("a token is required: pass --token or set PDCE_TOKEN")?
        .trim()
        .to_owned();
    let token = if bot {
        Token::Bot(token)
    } else {
        Token::User(token)
    };
    Ok(Client::new(&token)?)
}

fn store(db: Option<PathBuf>) -> Result<Archive> {
    Ok(Archive::open(&database(db)?)?)
}

fn database(db: Option<PathBuf>) -> Result<PathBuf> {
    db.or_else(archive::path)
        .context("cannot find a place for the archive: pass --db or set PDCE_DB")
}

fn bound(time: Timestamp) -> Id {
    let millis = u64::try_from(time.as_millisecond()).unwrap_or(0);
    if millis >= Id::MAX.millis() {
        Id::MAX
    } else {
        Id::from_millis(millis)
    }
}

fn moment(text: &str) -> Result<Timestamp, jiff::Error> {
    text.parse().or_else(|_| {
        let time: DateTime = text.parse()?;
        Ok(time.to_zoned_datetime(TimeZone::system())?.timestamp())
    })
}

fn pipe(err: &anyhow::Error) -> bool {
    let io = match err.downcast_ref::<export::Error>() {
        Some(export::Error::Io(err)) => Some(err),
        _ => err.downcast_ref::<io::Error>(),
    };
    io.is_some_and(|err| err.kind() == io::ErrorKind::BrokenPipe)
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn selection() {
        assert!(Cli::try_parse_from(["pdce", "sync"]).is_err());
        assert!(Cli::try_parse_from(["pdce", "sync", "1", "2"]).is_ok());
        assert!(Cli::try_parse_from(["pdce", "sync", "--guild", "1", "--guild", "2"]).is_ok());
        assert!(Cli::try_parse_from(["pdce", "export", "--dms", "3", "--all"]).is_ok());
        assert!(Cli::try_parse_from(["pdce", "export", "--offline"]).is_err());
        assert!(Cli::try_parse_from(["pdce", "sync", "--no-threads"]).is_err());
        assert!(Cli::try_parse_from(["pdce", "sync", "--all", "--no-threads"]).is_ok());
        assert!(Cli::try_parse_from(["pdce", "delete", "plan"]).is_err());
        assert!(Cli::try_parse_from(["pdce", "delete", "plan", "--dms"]).is_ok());
        assert!(Cli::try_parse_from(["pdce", "delete", "apply", "--limit", "5"]).is_err());
        assert!(
            Cli::try_parse_from(["pdce", "delete", "apply", "--plan", "1", "--limit", "5"]).is_ok()
        );
    }

    #[test]
    fn formats() {
        let format = |args: &[&str]| {
            let cli = Cli::try_parse_from([&["pdce", "export", "1"], args].concat()).ok()?;
            let Command::Export(export) = cli.command else {
                return None;
            };
            Some(export::Format::from(export.format))
        };
        assert_eq!(format(&[]), Some(export::Format::Json));
        assert_eq!(format(&["--format", "text"]), Some(export::Format::Text));
        assert_eq!(format(&["-f", "csv", "--utc"]), Some(export::Format::Csv));
        assert_eq!(format(&["-f", "html"]), Some(export::Format::Html));
        assert_eq!(format(&["-f", "xml"]), None);
        assert_eq!(
            format(&["-f", "html", "--download-media", "-o", "out"]),
            Some(export::Format::Html)
        );
        assert_eq!(
            format(&["-f", "html", "--download-media", "--offline", "-o", "out"]),
            None
        );
        assert_eq!(format(&["-f", "html", "--download-media"]), None);
        assert!(Cli::try_parse_from(["pdce", "media", "--dms", "--before", "2024-01-01"]).is_ok());
        assert_eq!(format(&["--archive", "--offline"]), None);
        assert_eq!(format(&["-f", "html", "--media", "-o", "x.html"]), None);
        assert_eq!(format(&["-f", "html", "--offline", "--media"]), None);
        assert_eq!(
            format(&["-f", "html", "--offline", "--media", "-o", "x.html"]),
            Some(export::Format::Html)
        );
    }

    #[test]
    fn pipes() {
        let broken = || io::Error::from(io::ErrorKind::BrokenPipe);
        assert!(pipe(&anyhow::Error::from(broken())));
        assert!(pipe(&anyhow::Error::from(export::Error::from(broken()))));
        assert!(!pipe(&anyhow::Error::from(io::Error::other("full"))));
    }

    #[test]
    fn moments() {
        let exact = moment("2024-01-02T03:04:05Z").unwrap();
        assert_eq!(exact.as_second(), 1_704_164_645);
        let offset = moment("2024-01-02T03:04:05+01:00").unwrap();
        assert_eq!(exact.as_second() - offset.as_second(), 3600);
        assert!(moment("2024-01-02").is_ok());
        assert!(moment("2024-01-02T03:04").is_ok());
        assert!(moment("yesterday").is_err());
    }

    #[test]
    fn bounds() {
        let time = moment("2016-04-30T11:18:25.796Z").unwrap();
        assert_eq!(bound(time).millis(), 1_462_015_105_796);
        assert_eq!(bound(Timestamp::UNIX_EPOCH), Id::new(0));
        assert_eq!(range(None, None).unwrap(), (Id::new(0), None));
        assert!(range(Some(time), Some(time)).is_err());
        let (after, _) = range(Some(time), None).unwrap();
        let (_, before) = range(None, Some(time)).unwrap();
        assert_eq!(after.get() + 1, bound(time).get());
        assert_eq!(before, Some(bound(time)));
    }
}
