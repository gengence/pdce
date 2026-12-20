use std::borrow::Cow;

use jiff::Timestamp;
use serde::{Deserialize, de::IgnoredAny};

use crate::Id;

const ADDED: u8 = 1;
const REMOVED: u8 = 2;
const CALL: u8 = 3;
const RENAMED: u8 = 4;
const ICON: u8 = 5;
const PINNED: u8 = 6;
const JOINED: u8 = 7;
const THREAD: u8 = 18;
const REPLY: u8 = 19;

#[derive(Debug, Deserialize)]
pub(crate) struct Post<'a> {
    pub id: Id,
    #[serde(rename = "type", default)]
    pub kind: u8,
    #[serde(borrow, default)]
    pub content: Cow<'a, str>,
    #[serde(default)]
    pub edited_timestamp: Option<IgnoredAny>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(borrow)]
    pub author: Option<Person<'a>>,
    #[serde(borrow, default)]
    pub mentions: Vec<Person<'a>>,
    #[serde(borrow, default)]
    pub attachments: Vec<File<'a>>,
    #[serde(borrow, default)]
    pub embeds: Vec<Embed<'a>>,
    #[serde(borrow, default)]
    pub sticker_items: Vec<Sticker<'a>>,
    #[serde(borrow, default)]
    pub reactions: Vec<Reaction<'a>>,
    #[serde(borrow)]
    pub call: Option<Call<'a>>,
    pub message_reference: Option<Reference>,
    #[serde(borrow)]
    pub referenced_message: Option<Reply<'a>>,
    #[serde(borrow, default)]
    pub message_snapshots: Vec<Snapshot<'a>>,
}

impl Post<'_> {
    pub fn reply(&self) -> bool {
        self.kind == REPLY
    }

    pub fn time(&self) -> Timestamp {
        let millis = i64::try_from(self.id.millis()).unwrap_or(i64::MAX);
        Timestamp::from_millisecond(millis).unwrap_or(Timestamp::MAX)
    }

    pub fn notice(&self) -> Option<String> {
        let other = self.mentions.first();
        let named = |verb: &str, tail: &str| match other {
            Some(person) => format!("{verb} {} {tail}.", person.title()),
            None => format!("{verb} someone {tail}."),
        };
        let own = other
            .zip(self.author.as_ref())
            .is_some_and(|(other, author)| other.id == author.id);
        Some(match self.kind {
            ADDED => named("Added", "to the group"),
            REMOVED if own => "Left the group.".to_owned(),
            REMOVED => named("Removed", "from the group"),
            CALL => match self.minutes() {
                Some(1) => "Started a call that lasted 1 minute.".to_owned(),
                Some(minutes) => format!("Started a call that lasted {minutes} minutes."),
                None => "Started a call.".to_owned(),
            },
            RENAMED if self.content.is_empty() => "Changed the channel name.".to_owned(),
            RENAMED => format!("Changed the channel name: {}", self.content),
            ICON => "Changed the channel icon.".to_owned(),
            PINNED => "Pinned a message.".to_owned(),
            JOINED => "Joined the server.".to_owned(),
            THREAD if self.content.is_empty() => "Started a thread.".to_owned(),
            THREAD => format!("Started a thread: {}", self.content),
            _ => return None,
        })
    }

    fn minutes(&self) -> Option<i64> {
        let ended: Timestamp = self
            .call
            .as_ref()?
            .ended_timestamp
            .as_deref()?
            .parse()
            .ok()?;
        let start = i64::try_from(self.id.millis()).ok()?;
        Some((ended.as_millisecond() - start).max(0) / 60_000)
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Person<'a> {
    pub id: Id,
    #[serde(borrow, default)]
    pub username: Cow<'a, str>,
    #[serde(borrow, default)]
    pub global_name: Option<Cow<'a, str>>,
}

impl Person<'_> {
    pub fn title(&self) -> &str {
        match self.global_name.as_deref() {
            Some(name) if !name.is_empty() => name,
            _ => &self.username,
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Reply<'a> {
    #[serde(borrow)]
    pub author: Option<Person<'a>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Reference {
    pub message_id: Option<Id>,
    pub channel_id: Option<Id>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct File<'a> {
    pub id: Option<Id>,
    #[serde(skip)]
    pub local: Option<String>,
    #[serde(borrow, default)]
    pub filename: Cow<'a, str>,
    #[serde(borrow, default)]
    pub url: Cow<'a, str>,
}

impl File<'_> {
    pub fn link(&self) -> &str {
        self.local.as_deref().unwrap_or(&self.url)
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Embed<'a> {
    #[serde(borrow, default)]
    pub title: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub description: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub url: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub author: Option<Named<'a>>,
    #[serde(borrow, default)]
    pub fields: Vec<Field<'a>>,
    #[serde(borrow, default)]
    pub image: Option<Link<'a>>,
    #[serde(borrow, default)]
    pub thumbnail: Option<Link<'a>>,
    #[serde(borrow, default)]
    pub video: Option<Link<'a>>,
    #[serde(borrow, default)]
    pub footer: Option<Footer<'a>>,
}

impl Embed<'_> {
    pub fn media(&self) -> Option<&str> {
        [&self.image, &self.video, &self.thumbnail]
            .into_iter()
            .flatten()
            .find_map(|link| link.url.as_deref())
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Named<'a> {
    #[serde(borrow, default)]
    pub name: Option<Cow<'a, str>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Field<'a> {
    #[serde(borrow, default)]
    pub name: Cow<'a, str>,
    #[serde(borrow, default)]
    pub value: Cow<'a, str>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Link<'a> {
    #[serde(borrow, default)]
    pub url: Option<Cow<'a, str>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Footer<'a> {
    #[serde(borrow, default)]
    pub text: Option<Cow<'a, str>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Sticker<'a> {
    pub id: Id,
    #[serde(borrow, default)]
    pub name: Cow<'a, str>,
    #[serde(default)]
    pub format_type: u8,
}

impl Sticker<'_> {
    pub fn url(&self) -> String {
        match self.format_type {
            3 => format!("https://cdn.discordapp.com/stickers/{}.json", self.id),
            4 => format!("https://media.discordapp.net/stickers/{}.gif", self.id),
            _ => format!("https://cdn.discordapp.com/stickers/{}.png", self.id),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Reaction<'a> {
    #[serde(default)]
    pub count: u64,
    #[serde(borrow)]
    pub emoji: Emoji<'a>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Emoji<'a> {
    #[serde(default)]
    pub id: Option<Id>,
    #[serde(borrow, default)]
    pub name: Option<Cow<'a, str>>,
}

impl Emoji<'_> {
    pub fn label(&self) -> Cow<'_, str> {
        let name = self.name.as_deref().unwrap_or_default();
        if self.id.is_some() {
            Cow::Owned(format!(":{name}:"))
        } else {
            Cow::Borrowed(name)
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Call<'a> {
    #[serde(borrow, default)]
    pub ended_timestamp: Option<Cow<'a, str>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Snapshot<'a> {
    #[serde(borrow)]
    pub message: Part<'a>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Part<'a> {
    #[serde(borrow, default)]
    pub content: Cow<'a, str>,
    #[serde(borrow, default)]
    pub attachments: Vec<File<'a>>,
    #[serde(borrow, default)]
    pub embeds: Vec<Embed<'a>>,
    #[serde(borrow, default)]
    pub sticker_items: Vec<Sticker<'a>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(text: &str) -> Option<String> {
        serde_json::from_str::<Post>(text).unwrap().notice()
    }

    #[test]
    fn parses() {
        let post: Post = serde_json::from_str(
            r#"{"id":"175928847299117063","type":0,"content":"plain","edited_timestamp":"2024-01-01T00:00:00+00:00","pinned":true,"author":{"id":"4","username":"ada","global_name":"Ada"},"mentions":[],"attachments":[{"id":"9","filename":"a.png","size":3,"url":"https://x/a.png"}],"embeds":[{"type":"rich","title":"T","thumbnail":{"url":"https://x/t.png"},"fields":[{"name":"n","value":"v","inline":true}]}],"sticker_items":[{"id":"7","name":"wave","format_type":4}],"reactions":[{"count":2,"emoji":{"id":null,"name":"👍"}},{"count":1,"emoji":{"id":"8","name":"pepe"}}],"message_snapshots":[{"message":{"content":"inner","attachments":[],"embeds":[]}}],"unknown":{"deep":[1]}}"#,
        )
        .unwrap();
        assert!(matches!(post.content, Cow::Borrowed("plain")));
        assert!(post.edited_timestamp.is_some());
        assert!(post.pinned);
        assert_eq!(post.author.unwrap().title(), "Ada");
        assert_eq!(post.attachments[0].url, "https://x/a.png");
        assert_eq!(post.embeds[0].media(), Some("https://x/t.png"));
        assert_eq!(post.embeds[0].fields[0].value, "v");
        assert_eq!(
            post.sticker_items[0].url(),
            "https://media.discordapp.net/stickers/7.gif"
        );
        assert_eq!(post.reactions[0].emoji.label(), "👍");
        assert_eq!(post.reactions[1].emoji.label(), ":pepe:");
        assert_eq!(post.message_snapshots[0].message.content, "inner");

        let bare: Post =
            serde_json::from_str(r#"{"id":"1","edited_timestamp":null,"content":"a\nb"}"#).unwrap();
        assert!(bare.edited_timestamp.is_none());
        assert!(bare.author.is_none());
        assert_eq!(bare.content, "a\nb");
        assert_eq!(bare.notice(), None);
    }

    #[test]
    fn notices() {
        let people = r#""author":{"id":"4","username":"ada"},"mentions":[{"id":"5","username":"grace","global_name":"Grace"}]"#;
        let kind = |kind: u8| notice(&format!(r#"{{"id":"1","type":{kind},{people}}}"#));
        assert_eq!(kind(1).unwrap(), "Added Grace to the group.");
        assert_eq!(kind(2).unwrap(), "Removed Grace from the group.");
        assert_eq!(kind(5).unwrap(), "Changed the channel icon.");
        assert_eq!(kind(6).unwrap(), "Pinned a message.");
        assert_eq!(kind(7).unwrap(), "Joined the server.");
        assert_eq!(kind(18).unwrap(), "Started a thread.");
        assert_eq!(kind(0), None);
        assert_eq!(kind(19), None);
        assert_eq!(
            notice(r#"{"id":"1","type":2,"author":{"id":"4","username":"ada"},"mentions":[{"id":"4","username":"ada"}]}"#)
                .unwrap(),
            "Left the group."
        );
        assert_eq!(
            notice(r#"{"id":"1","type":4,"content":"new name"}"#).unwrap(),
            "Changed the channel name: new name"
        );
        assert_eq!(
            notice(r#"{"id":"1","type":1}"#).unwrap(),
            "Added someone to the group."
        );
    }

    #[test]
    fn calls() {
        let id = Id::from_millis(1_700_000_000_000);
        let call = |ended: &str| {
            notice(&format!(
                r#"{{"id":"{id}","type":3,"call":{{"participants":[],"ended_timestamp":{ended}}}}}"#
            ))
            .unwrap()
        };
        assert_eq!(
            call("\"2023-11-14T22:25:20.000000+00:00\""),
            "Started a call that lasted 12 minutes."
        );
        assert_eq!(
            call("\"2023-11-14T22:14:25+00:00\""),
            "Started a call that lasted 1 minute."
        );
        assert_eq!(call("null"), "Started a call.");
    }
}
