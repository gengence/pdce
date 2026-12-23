use std::io::{self, Write};

use jiff::civil::Date;

use super::{
    Error, Head, Options,
    markdown::{Escape, Markdown, web},
    markup::{Lookup, stamp},
    post::{Embed, File, Post, Sticker},
};
use crate::{
    Id,
    discord::{Channel, Guild},
};

const STYLE: &str = include_str!("style.css");

pub struct Html<'a, W: Write> {
    out: W,
    options: &'a Options,
    channel: Id,
    date: Option<Date>,
    count: usize,
}

impl<'a, W: Write> Html<'a, W> {
    pub fn new(mut out: W, head: &Head<'_>, options: &'a Options) -> Result<Self, Error> {
        let channel: Channel = serde_json::from_str(head.channel)?;
        let guild: Option<Guild> = head.guild.map(serde_json::from_str).transpose()?;
        let mut title = channel.title();
        if title.is_empty() {
            title = channel.id.to_string();
        }
        if let Some(parent) = head.parent
            && channel.thread()
        {
            let parent: Channel = serde_json::from_str(parent)?;
            title = format!("{} / {title}", parent.title());
        }
        let title = Escape(&title);
        let group = Escape(
            guild
                .as_ref()
                .map_or("Direct messages", |guild| &guild.name),
        );
        let time = stamp(head.exported, &options.zone, "%Y-%m-%d %H:%M %:z");
        writeln!(
            out,
            r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src 'self' file:; media-src 'self' file:; base-uri 'none'; form-action 'none'">
<meta name="referrer" content="no-referrer">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} · {group}</title><style>{STYLE}</style></head>
<body><header id="top"><div class="meta"><b>pdce</b> / {group}</div>
<h1>{title}</h1>"#
        )?;
        if let Some(topic) = channel
            .topic
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            writeln!(out, "<p>{}</p>", Escape(topic))?;
        }
        writeln!(
            out,
            "<small>Channel {} · Exported {time}</small></header><main>",
            channel.id
        )?;
        Ok(Self {
            out,
            options,
            channel: channel.id,
            date: None,
            count: 0,
        })
    }

    pub(super) fn write(&mut self, post: &Post<'_>) -> Result<(), Error> {
        let lookup = Lookup {
            users: &post.mentions,
            names: &self.options.names,
            zone: &self.options.zone,
        };
        let time = post.id.time().to_zoned_datetime(lookup.zone.clone());
        let out = &mut self.out;
        if self.date != Some(time.date()) {
            self.date = Some(time.date());
            writeln!(
                out,
                "<h2 class=\"day\">{}</h2>",
                time.strftime("%A, %-d %B %Y")
            )?;
        }
        let name = post
            .author
            .as_ref()
            .map_or("unknown", |person| person.title());
        let initial = name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        let color = post.author.as_ref().map_or(0, |person| person.id.get() % 6);
        let id = post.id;
        let class = if post.pinned { "pinned" } else { "message" };
        write!(
            out,
            r#"<article id="m{id}" class="{class}"><span class="avatar c{color}" aria-hidden="true">{}</span><div><div class="by"><bdi>{}</bdi>"#,
            Escape(&initial),
            Escape(name)
        )?;
        if let Some(author) = &post.author
            && !author.username.is_empty()
            && author.username != name
        {
            write!(out, "<small>@{}</small>", Escape(&author.username))?;
        }
        write!(
            out,
            r##"<a href="#m{id}" title="Message {id}"><time datetime="{}">{}</time></a>"##,
            post.id.time(),
            time.strftime("%H:%M:%S")
        )?;
        if post.edited_timestamp.is_some() {
            write!(out, "<small>edited</small>")?;
        }
        if post.pinned {
            write!(out, "<small>Pinned</small>")?;
        }
        write!(out, "</div>")?;
        if post.reply() {
            reply(out, post, self.channel)?;
        }
        if let Some(notice) = post.notice() {
            write!(out, "<p class=\"notice\">{}</p>", Escape(&notice))?;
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
            write!(out, "<section><small>Forwarded</small>")?;
            body(
                out,
                &lookup,
                &part.content,
                &part.attachments,
                &part.embeds,
                &part.sticker_items,
            )?;
            write!(out, "</section>")?;
        }
        for reaction in &post.reactions {
            write!(
                out,
                "<span class=\"reaction\">{} {}</span>",
                Escape(&reaction.emoji.label()),
                reaction.count
            )?;
        }
        writeln!(out, "</div></article>")?;
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<usize, Error> {
        let noun = if self.count == 1 {
            "message"
        } else {
            "messages"
        };
        writeln!(
            self.out,
            r##"</main><footer>{} {noun}<a href="#top">Back to top ↑</a></footer></body></html>"##,
            self.count
        )?;
        self.out.flush()?;
        Ok(self.count)
    }
}

fn reply(out: &mut impl Write, post: &Post<'_>, channel: Id) -> io::Result<()> {
    let Some(reference) = &post.message_reference else {
        return write!(out, "<small>↳ Reply</small>");
    };
    let Some(message) = reference.message_id else {
        return write!(out, "<small>↳ Reply</small>");
    };
    let fallback = message.to_string();
    let name = post
        .referenced_message
        .as_ref()
        .and_then(|reply| reply.author.as_ref())
        .map_or(fallback.as_str(), |author| author.title());
    let name = Escape(name);
    if reference.channel_id.is_none_or(|id| id == channel) {
        write!(
            out,
            r##"<a class="reply" href="#m{message}">↳ Reply to {name}</a>"##
        )
    } else {
        write!(out, "<small>↳ Reply to {name}</small>")
    }
}

fn body(
    out: &mut impl Write,
    lookup: &Lookup<'_>,
    content: &str,
    files: &[File<'_>],
    embeds: &[Embed<'_>],
    stickers: &[Sticker<'_>],
) -> io::Result<()> {
    if !content.is_empty() {
        write!(out, "{}", Markdown(content, lookup))?;
    }
    for file in files {
        attachment(out, file)?;
    }
    for embed in embeds {
        card(out, lookup, embed)?;
    }
    for sticker in stickers {
        write!(out, "<p>Sticker · ")?;
        link(out, &sticker.url(), &sticker.name)?;
        write!(out, "</p>")?;
    }
    Ok(())
}

fn link(out: &mut impl Write, url: &str, label: &str) -> io::Result<()> {
    if web(url) {
        write!(
            out,
            r#"<a href="{}" rel="noreferrer">{}</a>"#,
            Escape(url),
            Escape(label)
        )
    } else {
        write!(out, "{}", Escape(label))
    }
}

fn attachment(out: &mut impl Write, file: &File<'_>) -> io::Result<()> {
    let spoiler = file.filename.starts_with("SPOILER_");
    if spoiler {
        write!(out, "<details><summary>Spoiler attachment</summary>")?;
    }
    write!(out, "<div class=\"file\">")?;
    let name = if file.filename.is_empty() {
        "Attachment"
    } else {
        &file.filename
    };
    if let Some(path) = &file.local {
        let url = Escape(path);
        let name = Escape(name);
        match path.rsplit('.').next().unwrap_or("") {
            "png" | "jpg" | "jpeg" | "gif" | "avif" | "webp" => {
                write!(out, r#"<img loading="lazy" src="{url}" alt="{name}">"#)?;
            }
            "mp4" | "mov" | "webm" => {
                write!(
                    out,
                    r#"<video controls preload="none" src="{url}"></video>"#
                )?;
            }
            "ogg" | "mp3" | "m4a" | "flac" | "wav" => {
                write!(
                    out,
                    r#"<audio controls preload="none" src="{url}"></audio>"#
                )?;
            }
            _ => {}
        }
        write!(out, r#"<a href="{url}" download="{name}">{name}</a>"#)?;
    } else {
        link(out, &file.url, name)?;
    }
    write!(out, "</div>")?;
    if spoiler {
        write!(out, "</details>")?;
    }
    Ok(())
}

fn card(out: &mut impl Write, lookup: &Lookup<'_>, embed: &Embed<'_>) -> io::Result<()> {
    write!(out, "<section>")?;
    if let Some(author) = embed
        .author
        .as_ref()
        .and_then(|person| person.name.as_deref())
    {
        write!(out, "<small>{}</small>", Escape(author))?;
    }
    if let Some(title) = embed.title.as_deref().or(embed.url.as_deref()) {
        write!(out, "<div><strong>")?;
        link(out, embed.url.as_deref().unwrap_or_default(), title)?;
        write!(out, "</strong></div>")?;
    }
    if let Some(description) = &embed.description {
        write!(out, "{}", Markdown(description, lookup))?;
    }
    for field in &embed.fields {
        write!(
            out,
            "<strong>{}</strong>{}",
            Escape(&field.name),
            Markdown(&field.value, lookup)
        )?;
    }
    if let Some(url) = embed.media() {
        link(out, url, "View media")?;
    }
    if let Some(text) = embed
        .footer
        .as_ref()
        .and_then(|footer| footer.text.as_deref())
    {
        write!(out, "<small>{}</small>", Escape(text))?;
    }
    write!(out, "</section>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Format, Writer, options};
    use jiff::Timestamp;

    fn page(messages: &[&str]) -> String {
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: Some(r#"{"id":"1","name":"<Server>"}"#),
            parent: Some(r#"{"id":"2","type":0,"name":"Parent"}"#),
            channel: r#"{"id":"3","type":11,"name":"A & B","topic":"</title><script>"}"#,
        };
        let mut bytes = Vec::new();
        let options = options(Format::Html);
        let mut writer = Writer::new(&mut bytes, &head, &options).unwrap();
        for raw in messages {
            writer.write(raw).unwrap();
        }
        assert_eq!(writer.finish().unwrap(), messages.len());
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn chronology() {
        let text = page(&[
            r#"{"id":"1","type":7,"author":{"id":"5","username":"ada","global_name":"Ada"}}"#,
            r#"{"id":"2","type":19,"message_reference":{"message_id":"1","channel_id":"3"},"referenced_message":{"author":{"id":"5","username":"Ada"},"content":"private reply body"},"pinned":true,"edited_timestamp":"x","content":"**yes**"}"#,
            r#"{"id":"362387865600000","type":19,"message_reference":{"message_id":"4","channel_id":"7"}}"#,
        ]);
        assert!(text.contains("Parent / A &amp; B · &lt;Server&gt;"));
        assert_eq!(text.matches("class=\"day\"").count(), 2);
        assert!(text.contains("Joined the server."));
        assert!(text.contains("href=\"#m1\">↳ Reply to Ada"));
        assert!(!text.contains("private reply body"));
        assert!(!text.contains("href=\"#m4\""));
        assert!(text.contains("<strong>yes</strong>"));
        assert!(text.contains("<small>edited</small><small>Pinned</small>"));
        assert!(text.contains("3 messages"));
        assert!(page(&[]).contains("0 messages"));
    }

    #[test]
    fn rich_content() {
        let text = page(&[
            r#"{"id":"1","message_snapshots":[{"message":{"content":"see <#20>","sticker_items":[{"id":"2","name":"Wave"}]}}],"embeds":[{"title":"Reference","url":"https://example.com","description":"__underlined__","fields":[{"name":"A","value":"**B**"}],"footer":{"text":"Here"}}],"reactions":[{"emoji":{"name":"🎉"},"count":4}]}"#,
        ]);
        for part in [
            "Forwarded",
            "#general",
            "Wave",
            "Reference",
            "<u>underlined</u>",
            "<strong>B</strong>",
            "Here",
            "🎉 4",
            "1 message",
        ] {
            assert!(text.contains(part), "{part}");
        }
    }

    #[test]
    fn untrusted() {
        let text = page(&[
            r#"{"id":"1","author":{"id":"2","username":"</bdi><script>"},"content":"<script>alert(1)</script>","attachments":[{"filename":"SPOILER_\" onmouseover=\"x","url":"file:///private"},{"filename":"cat","url":"https://example.org/cat.png"}],"embeds":[{"title":"<script>","url":"javascript:alert(1)"}]}"#,
        ]);
        assert!(text.contains("&lt;script&gt;"));
        assert!(!text.contains("<script"));
        assert!(!text.contains("href=\"file:"));
        assert!(!text.contains("href=\"javascript:"));
        assert!(text.contains("<details>"));
        assert!(text.contains("href=\"https://example.org/cat.png\""));
        assert!(!text.contains("<img"));
        assert!(text.contains("default-src 'none'"));
    }
}
