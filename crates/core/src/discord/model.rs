use serde::{
    Deserialize, Deserializer,
    de::{DeserializeOwned, Error as _},
};
use serde_json::value::RawValue;

use crate::Id;

#[derive(Clone, Debug)]
pub struct Record<T> {
    pub data: T,
    pub raw: Box<RawValue>,
}

impl<T: DeserializeOwned> Record<T> {
    pub fn parse(raw: Box<RawValue>) -> Result<Self, serde_json::Error> {
        let data = serde_json::from_str(raw.get())?;
        Ok(Self { data, raw })
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Message {
    pub id: Id,
    pub channel_id: Option<Id>,
    pub author: Option<Author>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub message_snapshots: Vec<Snapshot>,
}

impl Message {
    pub fn files(&self) -> impl Iterator<Item = &Attachment> {
        self.attachments.iter().chain(
            self.message_snapshots
                .iter()
                .flat_map(|part| &part.message.attachments),
        )
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Snapshot {
    pub message: Forward,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Forward {
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

fn missing() -> Id {
    Id::new(0)
}

#[derive(Clone, Debug, Deserialize)]
pub struct Attachment {
    #[serde(default = "missing")]
    pub id: Id,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Author {
    pub id: Id,
}

#[derive(Clone, Debug, Deserialize)]
pub struct User {
    pub id: Id,
    pub username: String,
    pub global_name: Option<String>,
}

impl User {
    #[must_use]
    pub fn title(&self) -> &str {
        self.global_name.as_deref().unwrap_or(&self.username)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Guild {
    pub id: Id,
    pub name: String,
    pub owner_id: Option<Id>,
    #[serde(default)]
    pub roles: Vec<Role>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Role {
    pub id: Id,
    #[serde(default)]
    pub name: String,
    #[serde(deserialize_with = "bits")]
    pub permissions: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Overwrite {
    pub id: Id,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(deserialize_with = "bits")]
    pub allow: u64,
    #[serde(deserialize_with = "bits")]
    pub deny: u64,
}

impl Overwrite {
    pub const ROLE: u8 = 0;
    pub const MEMBER: u8 = 1;
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Member {
    #[serde(default)]
    pub roles: Vec<Id>,
}

fn bits<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Number(u64),
        Text(String),
    }

    match Raw::deserialize(deserializer)? {
        Raw::Number(value) => Ok(value),
        Raw::Text(text) => {
            let value: u128 = text.parse().map_err(D::Error::custom)?;
            Ok(u64::try_from(value & u128::from(u64::MAX)).unwrap_or(u64::MAX))
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Channel {
    pub id: Id,
    #[serde(rename = "type")]
    pub kind: u8,
    pub guild_id: Option<Id>,
    pub parent_id: Option<Id>,
    pub name: Option<String>,
    pub topic: Option<String>,
    pub position: Option<i32>,
    pub last_message_id: Option<Id>,
    #[serde(default)]
    pub recipients: Vec<User>,
    #[serde(default)]
    pub permission_overwrites: Vec<Overwrite>,
}

impl Channel {
    pub const CATEGORY: u8 = 4;

    #[must_use]
    pub const fn textual(&self) -> bool {
        matches!(self.kind, 0..=3 | 5 | 10..=13)
    }

    #[must_use]
    pub const fn container(&self) -> bool {
        matches!(self.kind, 15 | 16)
    }

    #[must_use]
    pub const fn thread(&self) -> bool {
        matches!(self.kind, 10..=12)
    }

    #[must_use]
    pub const fn threaded(&self) -> bool {
        matches!(self.kind, 0 | 5 | 15 | 16) && self.last_message_id.is_some()
    }

    #[must_use]
    pub fn title(&self) -> String {
        match self.name.as_deref() {
            Some(name) if !name.is_empty() => name.to_owned(),
            _ => self
                .recipients
                .iter()
                .map(User::title)
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text() {
        let channel: Channel = serde_json::from_str(
            r#"{"id":"41771983423143937","type":0,"guild_id":"41771983423143930","name":"general","position":6,"parent_id":null,"last_message_id":"155117677105512449","nsfw":false}"#,
        )
        .unwrap();
        assert_eq!(channel.id, Id::new(41_771_983_423_143_937));
        assert_eq!(channel.kind, 0);
        assert_eq!(channel.position, Some(6));
        assert_eq!(channel.parent_id, None);
        assert_eq!(channel.title(), "general");
        assert!(channel.textual());
    }

    #[test]
    fn group() {
        let channel: Channel = serde_json::from_str(
            r#"{"id":"319674150115710528","type":3,"name":null,"last_message_id":null,"recipients":[{"id":"1","username":"ada","global_name":"Ada"},{"id":"2","username":"grace","global_name":null}]}"#,
        )
        .unwrap();
        assert_eq!(channel.guild_id, None);
        assert_eq!(channel.title(), "Ada, grace");
    }

    #[test]
    fn kinds() {
        let channel = |kind: u8, last: &str| {
            serde_json::from_str::<Channel>(&format!(
                r#"{{"id":"1","type":{kind},"last_message_id":{last}}}"#
            ))
            .unwrap()
        };
        assert!(channel(15, "\"5\"").container());
        assert!(!channel(15, "\"5\"").textual());
        assert!(channel(15, "\"5\"").threaded());
        assert!(!channel(0, "null").threaded());
        assert!(channel(5, "\"5\"").threaded());
        assert!(!channel(2, "\"5\"").threaded());
        assert!(channel(11, "null").thread());
        assert!(channel(11, "null").textual());
        assert!(!channel(0, "null").thread());
    }

    #[test]
    fn guild() {
        let guild: Guild = serde_json::from_str(
            r#"{"id":"1","name":"g","owner_id":"7","roles":[{"id":"1","name":"@everyone","permissions":"1024"},{"id":"2","permissions":8},{"id":"3","permissions":"340282366920938463463374607431768211455"}]}"#,
        )
        .unwrap();
        assert_eq!(guild.owner_id, Some(Id::new(7)));
        let permissions: Vec<u64> = guild.roles.iter().map(|role| role.permissions).collect();
        assert_eq!(permissions, [1024, 8, u64::MAX]);
        let partial: Guild = serde_json::from_str(r#"{"id":"1","name":"g"}"#).unwrap();
        assert!(partial.roles.is_empty());
        let channel: Channel = serde_json::from_str(
            r#"{"id":"2","type":0,"permission_overwrites":[{"id":"1","type":0,"allow":"0","deny":"1024"}]}"#,
        )
        .unwrap();
        assert_eq!(channel.permission_overwrites[0].deny, 1024);
        assert_eq!(channel.permission_overwrites[0].kind, Overwrite::ROLE);
    }

    #[test]
    fn record() {
        let text = r#"{"id":"3","content":"hi","extra":[1,2]}"#;
        let raw = RawValue::from_string(text.to_owned()).unwrap();
        let record: Record<Message> = Record::parse(raw).unwrap();
        assert_eq!(record.data.id, Id::new(3));
        assert_eq!(record.raw.get(), text);
    }
}
