use std::io::Write;

use super::{
    Error, Head, Options,
    markup::{Lookup, plain, stamp},
    post::{Embed, File, Post, Sticker},
};
use crate::discord::{Channel, Guild};

const MINUTE: &str = "%Y-%m-%d %H:%M";

pub struct Text<'a, W: Write> {
    out: W,
    options: &'a Options,
    count: usize,
}

impl<'a, W: Write> Text<'a, W> {
    pub fn new(mut out: W, head: &Head<'_>, options: &'a Options) -> Result<Self, Error> {
        if let Some(raw) = head.guild {
            let guild: Guild = serde_json::from_str(raw)?;
            writeln!(out, "Server: {}", guild.name)?;
        }
        let channel: Channel = serde_json::from_str(head.channel)?;
        let mut title = channel.title();
        if let Some(raw) = head.parent
            && channel.thread()
        {
            let parent: Channel = serde_json::from_str(raw)?;
            title = format!("{} / {title}", parent.title());
        }
        writeln!(out, "Channel: {title}")?;
        if let Some(topic) = channel.topic.as_deref().map(str::trim)
            && !topic.is_empty()
        {
            writeln!(out, "Topic: {topic}")?;
        }
        let zone = &options.zone;
        let exported = stamp(head.exported, zone, MINUTE);
        match zone.iana_name() {
            Some(name) => writeln!(out, "Exported: {exported} ({name})")?,
            None => writeln!(
                out,
                "Exported: {exported} ({})",
                zone.to_offset(head.exported)
            )?,
        }
        Ok(Self {
            out,
            options,
            count: 0,
        })
    }

    pub(super) fn write(&mut self, post: &Post<'_>) -> Result<(), Error> {
        let lookup = Lookup {
            users: &post.mentions,
            names: &self.options.names,
            zone: &self.options.zone,
        };
        let out = &mut self.out;
        let time = post.id.time();
        let author = post
            .author
            .as_ref()
            .map_or("unknown", |author| author.title());
        write!(
            out,
            "\n[{}] {author}",
            stamp(time, &self.options.zone, MINUTE)
        )?;
        match (post.edited_timestamp.is_some(), post.pinned) {
            (true, true) => writeln!(out, " (edited, pinned)")?,
            (true, false) => writeln!(out, " (edited)")?,
            (false, true) => writeln!(out, " (pinned)")?,
            (false, false) => writeln!(out)?,
        }
        if let Some(notice) = post.notice() {
            writeln!(out, "{notice}")?;
        } else {
            body(
                out,
                &lookup,
                &post.content,
                &post.attachments,
                &post.embeds,
                &post.sticker_items,
            )?;
        }
        for snapshot in &post.message_snapshots {
            let part = &snapshot.message;
            writeln!(out, "[forwarded]")?;
            body(
                out,
                &lookup,
                &part.content,
                &part.attachments,
                &part.embeds,
                &part.sticker_items,
            )?;
        }
        if !post.reactions.is_empty() {
            write!(out, "[reactions]")?;
            for reaction in &post.reactions {
                write!(out, " {} {}", reaction.emoji.label(), reaction.count)?;
            }
            writeln!(out)?;
        }
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<usize, Error> {
        match self.count {
            1 => writeln!(self.out, "\n1 message")?,
            count => writeln!(self.out, "\n{count} messages")?,
        }
        self.out.flush()?;
        Ok(self.count)
    }
}

fn body(
    out: &mut impl Write,
    lookup: &Lookup<'_>,
    content: &str,
    attachments: &[File<'_>],
    embeds: &[Embed<'_>],
    stickers: &[Sticker<'_>],
) -> Result<(), Error> {
    if !content.is_empty() {
        writeln!(out, "{}", plain(content, lookup))?;
    }
    for file in attachments {
        writeln!(out, "[attachment] {} {}", file.filename, file.link())?;
    }
    for embed in embeds {
        let author = embed
            .author
            .as_ref()
            .and_then(|author| author.name.as_deref());
        write!(out, "[embed]")?;
        for part in [embed.title.as_deref().or(author), embed.url.as_deref()]
            .into_iter()
            .flatten()
        {
            write!(out, " {part}")?;
        }
        writeln!(out)?;
        if let Some(description) = embed.description.as_deref() {
            writeln!(out, "{}", plain(description, lookup))?;
        }
        for field in &embed.fields {
            writeln!(out, "{}: {}", field.name, plain(&field.value, lookup))?;
        }
        if let Some(url) = embed.media() {
            writeln!(out, "{url}")?;
        }
        if let Some(text) = embed
            .footer
            .as_ref()
            .and_then(|footer| footer.text.as_deref())
        {
            writeln!(out, "{text}")?;
        }
    }
    for sticker in stickers {
        writeln!(out, "[sticker] {} {}", sticker.name, sticker.url())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Format, options};
    use jiff::Timestamp;

    fn export(head: &Head<'_>, messages: &[&str]) -> String {
        let options = options(Format::Text);
        let mut bytes = Vec::new();
        let mut text = Text::new(&mut bytes, head, &options).unwrap();
        for raw in messages {
            text.write(&serde_json::from_str(raw).unwrap()).unwrap();
        }
        assert_eq!(text.finish().unwrap(), messages.len());
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn channel() {
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: Some(r#"{"id":"1","name":"Rust"}"#),
            parent: Some(r#"{"id":"2","type":0,"name":"help"}"#),
            channel: r#"{"id":"3","type":11,"name":"lifetimes","topic":" borrow checker \n"}"#,
        };
        let id = crate::Id::from_millis(1_700_000_000_000);
        let first = format!(
            r#"{{"id":"{id}","content":"hello <@5>, see <#20>","edited_timestamp":"2024-01-01T00:00:00+00:00","pinned":true,"author":{{"id":"4","username":"ada","global_name":"Ada"}},"mentions":[{{"id":"5","username":"grace"}}],"attachments":[{{"id":"9","filename":"a.png","url":"https://x/a.png"}}],"embeds":[{{"title":"Docs","url":"https://docs","description":"read <#20>","fields":[{{"name":"Since","value":"<t:0:d>"}}],"image":{{"url":"https://x/i.png"}},"footer":{{"text":"foot"}}}}],"sticker_items":[{{"id":"7","name":"wave","format_type":1}}],"reactions":[{{"count":2,"emoji":{{"id":null,"name":"👍"}}}},{{"count":1,"emoji":{{"id":"8","name":"pepe"}}}}]}}"#
        );
        let second = format!(
            r#"{{"id":"{}","type":7,"author":{{"id":"5","username":"grace"}}}}"#,
            id.get() + 1
        );
        let third = format!(
            r#"{{"id":"{}","content":"","author":{{"id":"5","username":"grace"}},"message_snapshots":[{{"message":{{"content":"original","attachments":[{{"filename":"b.txt","url":"https://x/b.txt"}}]}}}}]}}"#,
            id.get() + 2
        );
        assert_eq!(
            export(&head, &[&first, &second, &third]),
            "Server: Rust
Channel: help / lifetimes
Topic: borrow checker
Exported: 1970-01-01 00:00 (UTC)

[2023-11-14 22:13] Ada (edited, pinned)
hello @grace, see #general
[attachment] a.png https://x/a.png
[embed] Docs https://docs
read #general
Since: 1970-01-01
https://x/i.png
foot
[sticker] wave https://cdn.discordapp.com/stickers/7.png
[reactions] 👍 2 :pepe: 1

[2023-11-14 22:13] grace
Joined the server.

[2023-11-14 22:13] grace
[forwarded]
original
[attachment] b.txt https://x/b.txt

3 messages
"
        );
    }

    #[test]
    fn direct() {
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: None,
            parent: None,
            channel: r#"{"id":"3","type":1,"recipients":[{"id":"5","username":"grace","global_name":null}]}"#,
        };
        assert_eq!(
            export(&head, &[r#"{"id":"0","content":"hi"}"#]),
            "Channel: grace
Exported: 1970-01-01 00:00 (UTC)

[2015-01-01 00:00] unknown
hi

1 message
"
        );
        assert!(export(&head, &[]).ends_with("\n\n0 messages\n"));
    }

    #[test]
    fn rejects() {
        let options = options(Format::Text);
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: None,
            parent: None,
            channel: r#"{"id":"3","type":1}"#,
        };
        let mut text = crate::export::Writer::new(Vec::new(), &head, &options).unwrap();
        assert!(matches!(text.write("{}"), Err(Error::Json(_))));
    }
}
