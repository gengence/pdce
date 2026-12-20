use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use serde::{Deserialize, de::DeserializeOwned};
use zip::ZipArchive;

use crate::{Id, scope::Scope};

const DEPTH: usize = 4;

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
    file: String,
    csv: bool,
}

impl Listing {
    #[must_use]
    pub fn matches(&self, scope: &Scope) -> bool {
        scope.all
            || scope.channels.contains(&self.id)
            || self
                .guild
                .map_or(scope.dms, |guild| scope.guilds.contains(&guild))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: Id,
    pub content: String,
}

enum Source {
    Folder(PathBuf),
    Zip(ZipArchive<File>),
}

pub struct Package {
    source: Source,
    user: Option<Id>,
    channels: Vec<Listing>,
}

#[derive(Deserialize)]
struct Account {
    id: Id,
}

#[derive(Deserialize)]
struct Channel {
    id: Id,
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
}

#[derive(Default)]
struct Folder {
    channel: Option<String>,
    json: Option<String>,
    csv: Option<String>,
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
                    account = Some(name);
                }
                [.., parent, "index.json"] if parent.eq_ignore_ascii_case("messages") => {
                    index = Some(name);
                }
                [.., parent, folder, file] if parent.eq_ignore_ascii_case("messages") => {
                    let entry = folders.entry(folder.to_owned()).or_default();
                    match file {
                        "channel.json" => entry.channel = Some(name),
                        "messages.json" => entry.json = Some(name),
                        "messages.csv" => entry.csv = Some(name),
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
        let user = match &account {
            Some(name) => Some(source.json::<Account>(name)?.id),
            None => None,
        };
        let mut channels = Vec::new();
        for folder in folders.into_values() {
            let Some(channel) = folder.channel else {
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
                guild: guild.and_then(|guild| guild.id),
                label,
                file,
                csv,
            });
        }
        if channels.is_empty() {
            return Err(Error::Empty);
        }
        channels.sort_by_key(|channel| channel.id);
        Ok(Self {
            source,
            user,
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

    pub fn messages(&mut self, listing: &Listing) -> Result<Vec<Entry>, Error> {
        let name = &listing.file;
        if !listing.csv {
            let messages: Vec<Message> = self.source.json(name)?;
            return Ok(messages
                .into_iter()
                .map(|message| Entry {
                    id: message.id,
                    content: message.content.unwrap_or_default(),
                })
                .collect());
        }
        let bytes = self.source.read(name)?;
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(bytes.as_slice());
        let mut entries = Vec::new();
        for row in reader.records() {
            let row = row.map_err(|source| Error::Csv {
                name: name.clone(),
                source,
            })?;
            let id = row
                .get(0)
                .and_then(|id| id.trim().parse().ok())
                .ok_or_else(|| Error::Row { name: name.clone() })?;
            entries.push(Entry {
                id,
                content: row.get(2).unwrap_or_default().to_owned(),
            });
        }
        Ok(entries)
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
        match self {
            Self::Folder(root) => fs::read(root.join(name)).map_err(fault),
            Self::Zip(archive) => {
                let mut bytes = Vec::new();
                archive
                    .by_name(name)?
                    .read_to_end(&mut bytes)
                    .map_err(fault)?;
                Ok(bytes)
            }
        }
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
        if !entry.file_type().map_err(fault)?.is_dir() {
            names.push(name);
        } else if depth > 1 {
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
