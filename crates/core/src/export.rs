mod csv;
mod files;
mod html;
mod json;
mod markdown;
mod markup;
mod pending;
mod post;
mod text;

use std::{
    collections::HashMap,
    io::{self, Write},
};

use jiff::{Timestamp, tz::TimeZone};

use self::{csv::Csv, html::Html, json::Json, post::Post, text::Text};
pub use self::{
    files::Files,
    pending::{Pending, protect},
};
use crate::{
    Id,
    archive::{Archive, Stored},
    discord::{Channel, Guild},
};

pub const VERSION: u32 = 1;

const LENGTH: usize = 120;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("unreadable data: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Archive(#[from] crate::archive::Error),
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Archive(error.into())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Json,
    Text,
    Csv,
    Html,
}

impl Format {
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Text => "txt",
            Self::Csv => "csv",
            Self::Html => "html",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Names {
    pub(crate) channels: HashMap<Id, String>,
    pub(crate) roles: HashMap<Id, String>,
}

impl Names {
    pub fn channel(&mut self, channel: &Channel) {
        let title = channel.title();
        if !title.is_empty() {
            self.channels.insert(channel.id, title);
        }
    }

    pub fn guild(&mut self, guild: &Guild) {
        for role in &guild.roles {
            if !role.name.is_empty() {
                self.roles.insert(role.id, role.name.clone());
            }
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.channels.extend(other.channels);
        self.roles.extend(other.roles);
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub format: Format,
    pub zone: TimeZone,
    pub names: Names,
}

pub struct Head<'a> {
    pub exported: Timestamp,
    pub guild: Option<&'a str>,
    pub parent: Option<&'a str>,
    pub channel: &'a str,
}

impl<'a> Head<'a> {
    #[must_use]
    pub fn stored(exported: Timestamp, stored: &'a Stored) -> Self {
        Self {
            exported,
            guild: stored.guild.as_deref(),
            parent: stored.parent.as_deref(),
            channel: &stored.channel,
        }
    }
}

pub enum Writer<'a, W: Write> {
    Json(Json<W>),
    Text(Text<'a, W>),
    Csv(Box<Csv<'a, W>>),
    Html(Html<'a, W>),
}

impl<'a, W: Write> Writer<'a, W> {
    pub fn new(out: W, head: &Head<'_>, options: &'a Options) -> Result<Self, Error> {
        Ok(match options.format {
            Format::Json => Self::Json(Json::new(out, head)?),
            Format::Text => Self::Text(Text::new(out, head, options)?),
            Format::Html => Self::Html(Html::new(out, head, options)?),
            Format::Csv => Self::Csv(Box::new(Csv::new(out, options)?)),
        })
    }

    pub fn write(&mut self, raw: &str) -> Result<(), Error> {
        self.write_with(raw, None)
    }

    pub fn write_with(&mut self, raw: &str, files: Option<&mut Files<'_>>) -> Result<(), Error> {
        let parse = || -> Result<Post<'_>, Error> {
            let mut post = serde_json::from_str(raw)?;
            if let Some(files) = files {
                files.include(&mut post)?;
            }
            Ok(post)
        };
        match self {
            Self::Json(json) => Ok(json.write(raw)?),
            Self::Text(text) => text.write(&parse()?),
            Self::Csv(csv) => csv.write(&parse()?),
            Self::Html(html) => html.write(&parse()?),
        }
    }

    pub fn write_archive(
        mut self,
        archive: &Archive,
        channel: Id,
        after: Id,
        before: Option<Id>,
        mut files: Option<&mut Files<'_>>,
    ) -> Result<usize, Error> {
        archive.read(channel, after, before, |raw| {
            self.write_with(raw, files.as_deref_mut())
        })?;
        self.finish()
    }

    pub fn finish(self) -> Result<usize, Error> {
        match self {
            Self::Json(json) => Ok(json.finish()?),
            Self::Text(text) => text.finish(),
            Self::Csv(csv) => csv.finish(),
            Self::Html(html) => html.finish(),
        }
    }
}

#[must_use]
pub fn name(guild: Option<&str>, parent: Option<&str>, channel: &Channel) -> String {
    let title = channel.title();
    let mut stem: String = [
        guild.unwrap_or_default(),
        parent.unwrap_or_default(),
        &title,
    ]
    .into_iter()
    .filter(|part| !part.trim().is_empty())
    .collect::<Vec<_>>()
    .join(" - ")
    .chars()
    .map(|char| match char {
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
        char if char.is_control() => '_',
        char => char,
    })
    .take(LENGTH)
    .collect();
    stem.truncate(stem.trim_end().len());
    if stem.is_empty() {
        channel.id.to_string()
    } else {
        format!("{stem} [{}]", channel.id)
    }
}

#[cfg(test)]
pub(crate) fn options(format: Format) -> Options {
    let mut names = Names::default();
    names.channels.insert(Id::new(20), "general".to_owned());
    names.roles.insert(Id::new(30), "mods".to_owned());
    names.roles.insert(Id::new(1), "@everyone".to_owned());
    Options {
        format,
        zone: TimeZone::UTC,
        names,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let channel = |text: &str| serde_json::from_str::<Channel>(text).unwrap();
        let general = channel(r#"{"id":"2","type":0,"name":"general"}"#);
        assert_eq!(name(Some("Rust"), None, &general), "Rust - general [2]");
        assert_eq!(name(None, None, &general), "general [2]");
        assert_eq!(
            name(Some("Rust"), Some("help"), &general),
            "Rust - help - general [2]"
        );
        let odd = channel(r#"{"id":"3","type":0,"name":"a/b:c*d?\"e<f>g|h\\i\tj"}"#);
        assert_eq!(
            name(Some("x / y"), None, &odd),
            "x _ y - a_b_c_d__e_f_g_h_i_j [3]"
        );
        let bare = channel(r#"{"id":"4","type":1}"#);
        assert_eq!(name(None, None, &bare), "4");
        let long = channel(&format!(
            r#"{{"id":"5","type":0,"name":"{}"}}"#,
            "é".repeat(500)
        ));
        assert_eq!(name(None, None, &long), format!("{} [5]", "é".repeat(120)));
        let spaced = channel(&format!(
            r#"{{"id":"6","type":0,"name":"{}b"}}"#,
            "a ".repeat(60)
        ));
        assert!(name(None, None, &spaced).ends_with("a [6]"));
    }

    #[test]
    fn formats() {
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: None,
            parent: None,
            channel: r#"{"id":"2","type":1}"#,
        };
        let raw = r#"{"id":"3","content":"hi","author":{"id":"4","username":"ada"}}"#;
        for (format, start) in [
            (Format::Json, "{\"version\":1"),
            (Format::Text, "Channel: "),
            (Format::Csv, "id,time,"),
            (Format::Html, "<!doctype html>"),
        ] {
            let options = options(format);
            let mut bytes = Vec::new();
            let mut writer = Writer::new(&mut bytes, &head, &options).unwrap();
            writer.write(raw).unwrap();
            assert_eq!(writer.finish().unwrap(), 1);
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.starts_with(start), "{text}");
            assert!(text.contains("hi"));
        }
        assert_eq!(Format::Text.extension(), "txt");
    }

    #[test]
    fn directory() {
        let guild: Guild = serde_json::from_str(
            r#"{"id":"1","name":"g","roles":[{"id":"1","name":"@everyone","permissions":"0"},{"id":"5","name":"mods","permissions":"0"}]}"#,
        )
        .unwrap();
        let channel: Channel =
            serde_json::from_str(r#"{"id":"2","type":0,"name":"general"}"#).unwrap();
        let bare: Channel = serde_json::from_str(r#"{"id":"3","type":1}"#).unwrap();
        let mut names = Names::default();
        names.guild(&guild);
        names.channel(&channel);
        names.channel(&bare);
        let mut all = Names::default();
        all.merge(names);
        assert_eq!(all.roles[&Id::new(5)], "mods");
        assert_eq!(all.channels[&Id::new(2)], "general");
        assert!(!all.channels.contains_key(&Id::new(3)));
    }
}
