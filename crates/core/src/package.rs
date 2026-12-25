use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

use serde::{
    Deserialize, Deserializer,
    de::{DeserializeOwned, SeqAccess, Visitor},
};
use zip::ZipArchive;

use crate::{Id, scope::Scope};

const DEPTH: usize = 4;
const MAX_FILE: u64 = 256 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read {name}: {source}")]
    Io { name: String, source: io::Error },
    #[error("cannot read the package: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("cannot understand {name}: {source}")]
    Json {
        name: String,
        source: serde_json::Error,
    },
    #[error("cannot understand {name}: {source}")]
    Csv { name: String, source: csv::Error },
    #[error("cannot understand {name}: expected CSV columns ID, Timestamp, Contents, Attachments")]
    Header { name: String },
    #[error("{name} exceeds the 256 MiB per-file limit")]
    Large { name: String },
    #[error("ambiguous package, duplicate {0}")]
    Duplicate(String),
    #[error("missing channel metadata or messages in {0}")]
    Incomplete(String),
    #[error("cannot understand {name}: bad message ID")]
    Row { name: String },
    #[error("{name} is neither a zip file nor a folder")]
    Format { name: String },
    #[error("this is not a Discord data package: it has no messages")]
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub id: Id,
    pub guild: Option<Id>,
    pub label: String,
    pub kind: Option<u8>,
    pub server: Option<String>,
    pub parent: Option<Id>,
    file: String,
    csv: bool,
}

impl Listing {
    #[must_use]
    pub fn matches(&self, scope: &Scope) -> bool {
        if scope.channels.contains(&self.id) {
            return true;
        }
        let dm = self.guild.is_none() && matches!(self.kind, Some(1 | 3));
        if !scope.threads && !matches!(self.kind, Some(0..=3 | 5 | 13)) {
            return false;
        }
        scope.all || (scope.dms && dm) || self.guild.is_some_and(|id| scope.guilds.contains(&id))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: Id,
    pub content: String,
    pub timestamp: Option<String>,
    pub attachments: String,
}

enum Source {
    Folder(PathBuf),
    Zip(ZipArchive<File>),
}

pub struct Package {
    source: Source,
    user: Option<Id>,
    pub username: Option<String>,
    channels: Vec<Listing>,
}

#[derive(Deserialize)]
struct Account {
    id: Id,
    username: Option<String>,
}

#[derive(Deserialize)]
struct Channel {
    id: Id,
    #[serde(rename = "type")]
    kind: Option<serde_json::Value>,
    parent_id: Option<Id>,
    recipients: Option<Vec<serde_json::Value>>,
    guild_id: Option<Id>,
    name: Option<String>,
    guild: Option<Guild>,
}

#[derive(Deserialize)]
struct Guild {
    id: Option<Id>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(rename = "ID")]
    id: Id,
    #[serde(rename = "Contents")]
    content: Option<String>,
    #[serde(rename = "Timestamp")]
    timestamp: Option<String>,
    #[serde(rename = "Attachments")]
    attachments: Option<String>,
}

#[derive(Default)]
struct Folder {
    channel: Option<String>,
    json: Option<String>,
    csv: Option<String>,
}

impl Channel {
    fn kind(&self) -> Option<u8> {
        let Some(value) = &self.kind else {
            return self
                .recipients
                .as_ref()
                .map(|ids| if ids.len() > 2 { 3 } else { 1 });
        };
        if let Some(n) = value.as_u64() {
            return u8::try_from(n).ok();
        }
        let text = value
            .as_str()?
            .to_ascii_uppercase()
            .replace([' ', '-'], "_");
        match text.as_str() {
            "GUILD_TEXT" | "TEXT" => Some(0),
            "DM" | "DIRECT_MESSAGE" => Some(1),
            "GUILD_VOICE" => Some(2),
            "GROUP_DM" | "GROUP_DIRECT_MESSAGE" => Some(3),
            "GUILD_NEWS" | "GUILD_ANNOUNCEMENT" => Some(5),
            "GUILD_NEWS_THREAD" | "ANNOUNCEMENT_THREAD" => Some(10),
            "GUILD_PUBLIC_THREAD" | "PUBLIC_THREAD" | "THREAD" => Some(11),
            "GUILD_PRIVATE_THREAD" | "PRIVATE_THREAD" => Some(12),
            "GUILD_STAGE_VOICE" => Some(13),
            _ => text.parse().ok(),
        }
    }
}

fn assign(slot: &mut Option<String>, name: String) -> Result<(), Error> {
    if slot.is_some() {
        return Err(Error::Duplicate(name));
    }
    *slot = Some(name);
    Ok(())
}

impl Package {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let mut source = if path.is_dir() {
            Source::Folder(path.to_owned())
        } else {
            let file = File::open(path).map_err(|source| Error::Io {
                name: path.display().to_string(),
                source,
            })?;
            Source::Zip(ZipArchive::new(file).map_err(|_| Error::Format {
                name: path.display().to_string(),
            })?)
        };

        let mut index = None;
        let mut account = None;
        let mut folders: HashMap<String, Folder> = HashMap::new();
        for name in source.names()? {
            let parts: Vec<&str> = name.split('/').collect();
            match parts[..] {
                [.., parent, "user.json"] if parent.eq_ignore_ascii_case("account") => {
                    assign(&mut account, name)?;
                }
                [.., parent, "index.json"] if parent.eq_ignore_ascii_case("messages") => {
                    assign(&mut index, name)?;
                }
                [.., parent, folder, file] if parent.eq_ignore_ascii_case("messages") => {
                    let entry = folders.entry(folder.to_owned()).or_default();
                    match file {
                        "channel.json" => assign(&mut entry.channel, name)?,
                        "messages.json" => assign(&mut entry.json, name)?,
                        "messages.csv" => assign(&mut entry.csv, name)?,
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        let titles: HashMap<String, Option<String>> = match &index {
            Some(name) => source.json(name)?,
            None => HashMap::new(),
        };
        let account = account
            .map(|name| source.json::<Account>(&name))
            .transpose()?;
        let user = account.as_ref().map(|account| account.id);
        let username = account.and_then(|account| account.username);
        let mut channels = Vec::new();
        for (key, folder) in folders {
            let Some(channel) = folder.channel else {
                if folder.json.is_some() || folder.csv.is_some() {
                    return Err(Error::Incomplete(key));
                }
                continue;
            };
            let (file, csv) = match (folder.json, folder.csv) {
                (Some(file), _) => (file, false),
                (None, Some(file)) => (file, true),
                (None, None) => continue,
            };
            let channel: Channel = source.json(&channel)?;
            let guild = channel.guild.as_ref();
            let label = titles
                .get(&channel.id.to_string())
                .cloned()
                .flatten()
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| {
                    [
                        guild.and_then(|guild| guild.name.as_deref()),
                        channel.name.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" / ")
                });
            channels.push(Listing {
                id: channel.id,
                guild: guild.and_then(|guild| guild.id).or(channel.guild_id),
                server: guild.and_then(|guild| guild.name.clone()),
                parent: channel.parent_id,
                kind: channel
                    .kind()
                    .filter(|kind| matches!(kind, 0..=3 | 5 | 10..=13)),
                label,
                file,
                csv,
            });
        }
        if channels.is_empty() {
            return Err(Error::Empty);
        }
        channels.sort_by_key(|channel| channel.id);
        if channels.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(Error::Duplicate("channel ID".to_owned()));
        }
        Ok(Self {
            source,
            user,
            username,
            channels,
        })
    }

    #[must_use]
    pub fn user(&self) -> Option<Id> {
        self.user
    }

    #[must_use]
    pub fn channels(&self) -> &[Listing] {
        &self.channels
    }

    #[cfg(test)]
    pub(crate) fn messages(&mut self, listing: &Listing) -> Result<Vec<Entry>, Error> {
        let mut entries = Vec::new();
        self.visit(listing, |entry| {
            entries.push(entry);
            Ok::<_, Error>(())
        })?;
        Ok(entries)
    }

    pub(crate) fn visit<E: From<Error>>(
        &mut self,
        listing: &Listing,
        mut each: impl FnMut(Entry) -> Result<(), E>,
    ) -> Result<(), E> {
        let name = &listing.file;
        let failure = |source| Error::Io {
            name: name.clone(),
            source,
        };
        let input: Box<dyn Read + '_> = match &mut self.source {
            Source::Folder(root) => Box::new(File::open(root.join(name)).map_err(failure)?),
            Source::Zip(archive) => Box::new(archive.by_name(name).map_err(Error::from)?),
        };
        let mut input = BufReader::new(input.take(MAX_FILE + 1));
        if input
            .fill_buf()
            .map_err(failure)?
            .starts_with(b"\xef\xbb\xbf")
        {
            input.consume(3);
        }
        if listing.csv {
            let mut reader = csv::Reader::from_reader(&mut input);
            let csv = |source| Error::Csv {
                name: name.clone(),
                source,
            };
            let headers = reader.headers().map_err(csv)?;
            let columns = ["ID", "Timestamp", "Contents", "Attachments"];
            if headers.len() < columns.len()
                || !headers
                    .iter()
                    .zip(columns)
                    .all(|(actual, expected)| actual.trim().eq_ignore_ascii_case(expected))
            {
                return Err(Error::Header { name: name.clone() }.into());
            }
            for row in reader.records() {
                let row = row.map_err(csv)?;
                let id = row[0]
                    .trim()
                    .parse()
                    .map_err(|_| Error::Row { name: name.clone() })?;
                each(Entry {
                    id,
                    content: row[2].to_owned(),
                    timestamp: Some(row[1].to_owned()),
                    attachments: row[3].to_owned(),
                })?;
            }
        } else {
            let mut decoder = serde_json::Deserializer::from_reader(&mut input);
            let mut failure = None;
            let result = decoder
                .deserialize_seq(Transcript(|entry| {
                    failure = each(entry).err();
                    failure.is_none()
                }))
                .and_then(|()| decoder.end());
            if let Some(error) = failure {
                return Err(error);
            }
            result.map_err(|source| Error::Json {
                name: name.clone(),
                source,
            })?;
        }
        if input.get_ref().limit() == 0 {
            return Err(Error::Large { name: name.clone() }.into());
        }
        Ok(())
    }
}

struct Transcript<F>(F);

impl<'de, F: FnMut(Entry) -> bool> Visitor<'de> for Transcript<F> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a list of Discord messages")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut rows: A) -> Result<(), A::Error> {
        while let Some(message) = rows.next_element::<Message>()? {
            if !(self.0)(Entry {
                id: message.id,
                content: message.content.unwrap_or_default(),
                timestamp: message.timestamp,
                attachments: message.attachments.unwrap_or_default(),
            }) {
                return Err(serde::de::Error::custom("message processing stopped"));
            }
        }
        Ok(())
    }
}

impl Source {
    fn names(&self) -> Result<Vec<String>, Error> {
        match self {
            Self::Zip(archive) => archive
                .file_names()
                .map(|name| Ok(name?.into_owned()))
                .collect(),
            Self::Folder(root) => {
                let mut names = Vec::new();
                walk(root, "", DEPTH, &mut names)?;
                Ok(names)
            }
        }
    }

    fn read(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        let fault = |source| Error::Io {
            name: name.to_owned(),
            source,
        };
        let mut bytes = Vec::new();
        let mut read = |input: &mut dyn Read| {
            input
                .take(MAX_FILE + 1)
                .read_to_end(&mut bytes)
                .map_err(fault)
        };
        match self {
            Self::Folder(root) => read(&mut File::open(root.join(name)).map_err(fault)?)?,
            Self::Zip(archive) => read(&mut archive.by_name(name)?)?,
        };
        if bytes.len() as u64 > MAX_FILE {
            return Err(Error::Large {
                name: name.to_owned(),
            });
        }
        Ok(bytes)
    }

    fn json<T: DeserializeOwned>(&mut self, name: &str) -> Result<T, Error> {
        let bytes = self.read(name)?;
        let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        serde_json::from_slice(text).map_err(|source| Error::Json {
            name: name.to_owned(),
            source,
        })
    }
}

fn walk(folder: &Path, prefix: &str, depth: usize, names: &mut Vec<String>) -> Result<(), Error> {
    let fault = |source| Error::Io {
        name: folder.display().to_string(),
        source,
    };
    for entry in fs::read_dir(folder).map_err(fault)? {
        let entry = entry.map_err(fault)?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let kind = entry.file_type().map_err(fault)?;
        if kind.is_file() {
            names.push(name);
        } else if kind.is_dir() && depth > 1 {
            walk(&entry.path(), &format!("{name}/"), depth - 1, names)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    const FILES: [(&str, &str); 8] = [
        ("account/user.json", r#"{"id":"9","username":"me"}"#),
        (
            "messages/index.json",
            r#"{"100":"Direct Message with ada","200":null,"300":"old in Server"}"#,
        ),
        (
            "messages/c100/channel.json",
            r#"{"id":"100","type":"DM","recipients":["9","7"]}"#,
        ),
        (
            "messages/c100/messages.json",
            r#"[{"ID":11,"Timestamp":"2024-01-01 00:00:00","Contents":"hi","Attachments":""},{"ID":"12","Timestamp":"2024-01-01 00:00:01","Contents":null}]"#,
        ),
        (
            "messages/c200/channel.json",
            r#"{"id":"200","type":0,"name":"general","guild":{"id":"1","name":"Server"}}"#,
        ),
        (
            "messages/c200/messages.json",
            r#"[{"ID":21,"Timestamp":"x","Contents":"in a server"}]"#,
        ),
        (
            "messages/c300/channel.json",
            r#"{"id":300,"guild":{"id":"2","name":"Other"}}"#,
        ),
        (
            "messages/c300/messages.csv",
            "ID,Timestamp,Contents,Attachments\n31,2019-01-01 00:00:00.000000+00:00,\"a, \"\"quoted\"\"\nline\",\n32,2019-01-01,second,http://x\n",
        ),
    ];

    fn folder(rename: impl Fn(&str) -> String) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (name, text) in FILES {
            let path = root.path().join(rename(name));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        root
    }

    #[test]
    fn interrupted_import_rolls_back() {
        let root = folder(str::to_owned);
        let mut package = Package::open(root.path()).unwrap();
        let archive = crate::archive::Archive::memory();
        let result = archive.import_until(&mut package, None, |_, _, count| count < 2);
        assert!(matches!(result, Err(crate::archive::Error::Cancelled)));
        assert_eq!(archive.owner().unwrap(), None);
        assert!(archive.load(Id::new(100)).unwrap().is_none());
        let mut progress = Vec::new();
        archive
            .import(&mut package, None, |done, _| progress.push(done))
            .unwrap();
        assert_eq!(progress, [1, 2, 3]);
    }

    #[test]
    fn malformed_tail_rolls_back_batches() {
        use std::fmt::Write as _;
        let root = folder(str::to_owned);
        let transcript = root.path().join("messages/c100/messages.json");
        let mut rows = String::from("[");
        for id in 1..=513 {
            write!(rows, r#"{{"ID":{id}}},"#).unwrap();
        }
        fs::write(transcript, rows).unwrap();
        let mut package = Package::open(root.path()).unwrap();
        let archive = crate::archive::Archive::memory();
        let scope = Scope {
            all: true,
            ..Scope::default()
        };
        assert!(
            archive
                .plan(Id::new(9), &scope, Id::new(0), None, Some(&mut package))
                .is_err()
        );
        assert_eq!(archive.pending(Id::new(9), None).unwrap().len(), 0);
        assert!(archive.import(&mut package, None, |_, _| {}).is_err());
        assert_eq!(archive.owner().unwrap(), None);
        assert_eq!(archive.messages(Id::new(100)).unwrap(), 0);
    }

    fn check(mut package: Package) {
        assert_eq!(package.user(), Some(Id::new(9)));
        let channels = package.channels().to_vec();
        let summary: Vec<_> = channels
            .iter()
            .map(|channel| {
                (
                    channel.id.get(),
                    channel.guild.map(Id::get),
                    channel.label.as_str(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (100, None, "Direct Message with ada"),
                (200, Some(1), "Server / general"),
                (300, Some(2), "old in Server"),
            ]
        );
        let entries = |package: &mut Package, index: usize| {
            let entries = package.messages(&channels[index]).unwrap();
            entries
                .into_iter()
                .map(|entry| (entry.id.get(), entry.content))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            entries(&mut package, 0),
            [(11, "hi".to_owned()), (12, String::new())]
        );
        assert_eq!(entries(&mut package, 1), [(21, "in a server".to_owned())]);
        assert_eq!(
            entries(&mut package, 2),
            [
                (31, "a, \"quoted\"\nline".to_owned()),
                (32, "second".to_owned())
            ]
        );
    }

    #[test]
    fn folders() {
        let root = folder(str::to_owned);
        check(Package::open(root.path()).unwrap());

        let root = folder(|name| {
            name.replace("messages/", "Messages/")
                .replace("account/", "Account/")
        });
        check(Package::open(root.path()).unwrap());
    }

    #[test]
    fn zipped() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("package.zip");
        let mut writer = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, text) in FILES {
            writer
                .start_file(format!("package/{name}"), SimpleFileOptions::default())
                .unwrap();
            writer.write_all(text.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        check(Package::open(&path).unwrap());
    }

    #[test]
    fn partial() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("messages/c1")).unwrap();
        fs::write(
            root.path().join("messages/c1/channel.json"),
            r#"{"id":"1"}"#,
        )
        .unwrap();
        fs::write(root.path().join("messages/c1/messages.json"), "\u{feff}[]").unwrap();
        fs::create_dir_all(root.path().join("messages/c2")).unwrap();
        fs::write(
            root.path().join("messages/c2/channel.json"),
            r#"{"id":"2"}"#,
        )
        .unwrap();
        let mut package = Package::open(root.path()).unwrap();
        assert_eq!(package.user(), None);
        let channels = package.channels().to_vec();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].label, "");
        assert_eq!(package.messages(&channels[0]).unwrap(), []);

        let empty = tempfile::tempdir().unwrap();
        assert!(matches!(Package::open(empty.path()), Err(Error::Empty)));
        fs::write(empty.path().join("notes.txt"), "plain").unwrap();
        assert!(matches!(
            Package::open(&empty.path().join("notes.txt")),
            Err(Error::Format { .. })
        ));
    }

    #[test]
    fn matching() {
        let listing = |id, guild: Option<u64>| Listing {
            id: Id::new(id),
            guild: guild.map(Id::new),
            label: String::new(),
            kind: Some(u8::from(guild.is_none())),
            server: None,
            parent: None,
            file: String::new(),
            csv: false,
        };
        let scope = |channels: &[u64], guilds: &[u64], dms, all| Scope {
            channels: channels.iter().copied().map(Id::new).collect(),
            guilds: guilds.iter().copied().map(Id::new).collect(),
            dms,
            all,
            threads: true,
        };
        let dm = listing(1, None);
        let text = listing(2, Some(5));
        assert!(dm.matches(&scope(&[], &[], true, false)));
        assert!(!text.matches(&scope(&[], &[], true, false)));
        assert!(text.matches(&scope(&[], &[5], false, false)));
        assert!(!text.matches(&scope(&[], &[6], false, false)));
        assert!(!dm.matches(&scope(&[], &[5], false, false)));
        assert!(text.matches(&scope(&[2], &[], false, false)));
        assert!(dm.matches(&scope(&[], &[], false, true)));
        assert!(!dm.matches(&Scope::default()));
    }
}
