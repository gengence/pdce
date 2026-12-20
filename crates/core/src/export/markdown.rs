use std::fmt::{self, Write};

use comrak::{
    Arena, Options,
    html::{self, ChildRendering, Context},
    nodes::{Node, NodeValue},
    options::Plugins,
    parse_document,
};

use super::markup::{Lookup, code, token};

pub(super) fn web(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && !url.contains(['\r', '\n', '\t', '\0'])
        && reqwest::Url::parse(url).is_ok_and(|url| url.has_host())
}

pub(super) struct Escape<'a>(pub &'a str);

impl fmt::Display for Escape<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        html::escape(f, self.0)
    }
}

pub(super) struct Markdown<'a>(pub &'a str, pub &'a Lookup<'a>);

impl fmt::Display for Markdown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut options = Options::default();
        options.extension.strikethrough = true;
        options.extension.underline = true;
        options.extension.spoiler = true;
        options.extension.autolink = true;
        options.extension.subtext = true;
        options.extension.greentext = true;
        options.parse.escaped_char_spans = true;
        options.parse.ignore_setext = true;
        options.parse.leave_link_reference_definitions = true;
        options.render.hardbreaks = true;
        options.render.escape = true;
        if let Some((prefix, quote)) = quote(self.0) {
            fragment(f, prefix, self.1, &options)?;
            f.write_str("<blockquote>")?;
            fragment(f, quote, self.1, &options)?;
            f.write_str("</blockquote>")
        } else {
            fragment(f, self.0, self.1, &options)
        }
    }
}

fn quote(text: &str) -> Option<(&str, &str)> {
    if !text.contains(">>> ") {
        return None;
    }
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(quote) = rest.strip_prefix(">>> ") {
            return Some((&text[..text.len() - rest.len()], quote));
        }
        loop {
            let at = rest.find(['\n', '`', '\\'])?;
            rest = &rest[at..];
            match rest.as_bytes()[0] {
                b'\n' => {
                    rest = &rest[1..];
                    break;
                }
                b'`' => rest = &rest[code(rest)..],
                _ => rest = &rest[1 + rest[1..].chars().next().map_or(0, char::len_utf8)..],
            }
        }
    }
    None
}

struct Input<'a> {
    lookup: &'a Lookup<'a>,
    text: &'a str,
}

fn fragment(
    f: &mut fmt::Formatter<'_>,
    text: &str,
    lookup: &Lookup<'_>,
    options: &Options<'_>,
) -> fmt::Result {
    if text.is_empty() {
        return Ok(());
    }
    let arena = Arena::new();
    let root = parse_document(&arena, text, options);
    html::format_document_with_formatter(
        root,
        options,
        f,
        &Plugins::default(),
        render,
        Input { lookup, text },
    )?;
    Ok(())
}

fn render(
    out: &mut Context<Input<'_>>,
    node: Node<'_>,
    entering: bool,
) -> Result<ChildRendering, fmt::Error> {
    let source = || {
        let start = node.data().sourcepos.start;
        out.user
            .text
            .lines()
            .nth(start.line.saturating_sub(1))
            .and_then(|line| line.get(start.column.saturating_sub(1)..))
            .unwrap_or("")
    };
    match &node.data().value {
        NodeValue::SoftBreak | NodeValue::LineBreak if entering => out.write_str("<br>")?,
        NodeValue::Strikethrough(_) if !source().starts_with("~~") => out.write_str("~")?,
        NodeValue::ThematicBreak(_) if entering => {
            write!(out, "<p>{}</p>", Escape(source()))?;
        }
        NodeValue::Heading(heading) if heading.level > 3 => {
            if entering {
                write!(out, "<p>{} ", "#".repeat(usize::from(heading.level)))?;
            } else {
                out.write_str("</p>")?;
            }
        }
        NodeValue::Text(text) if entering && text.contains('<') => {
            let mut rest = text.as_ref();
            while let Some(at) = rest.find('<') {
                out.escape(&rest[..at])?;
                rest = &rest[at..];
                if let Some((len, label)) = token(rest, out.user.lookup) {
                    write!(out, "<span class=\"mention\">{}</span>", Escape(&label))?;
                    rest = &rest[len..];
                } else {
                    out.write_str("&lt;")?;
                    rest = &rest[1..];
                }
            }
            out.escape(rest)?;
        }
        NodeValue::Link(link) | NodeValue::Image(link) => {
            if web(&link.url) {
                if entering {
                    write!(out, "<a href=\"{}\" rel=\"noreferrer\">", Escape(&link.url))?;
                } else {
                    out.write_str("</a>")?;
                }
            }
        }
        NodeValue::SpoileredText => {
            out.write_str(if entering {
                "<span class=\"spoiler\" tabindex=\"0\" title=\"Focus to reveal spoiler\">"
            } else {
                "</span>"
            })?;
        }
        NodeValue::LinkReferenceDefinition(link) if entering => {
            write!(
                out,
                "<p>[{}]: {}</p>",
                Escape(&link.label),
                Escape(&link.url)
            )?;
        }
        _ => return html::format_node_default(out, node, entering),
    }
    Ok(ChildRendering::HTML)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Format, options};

    fn format(text: &str) -> String {
        let options = options(Format::Html);
        let users = [serde_json::from_str(r#"{"id":"5","username":"<b>**Ada**"}"#).unwrap()];
        let lookup = Lookup {
            users: &users,
            names: &options.names,
            zone: &options.zone,
        };
        Markdown(text, &lookup).to_string()
    }

    #[test]
    fn tokens() {
        let text =
            format("<@5> <#20> <@&30> <:foo_bar:9> <a:wave:7> <t:0:t> </ban user:77> <@999>");
        for token in [
            "@&lt;b&gt;**Ada**",
            "#general",
            "@mods",
            ":foo_bar:",
            ":wave:",
            "00:00",
            "/ban user",
        ] {
            assert!(
                text.contains(&format!("<span class=\"mention\">{token}</span>")),
                "{text}"
            );
        }
        assert!(text.contains("&lt;@999&gt;"));
    }

    #[test]
    fn literal() {
        let text = format("\\<@5> `<#20>`\n```rs\n||<@&30>||\n```");
        assert!(!text.contains("mention"), "{text}");
        assert!(text.contains("&lt;@5&gt;"));
        assert!(text.contains("<code>&lt;#20&gt;</code>"));
        assert!(text.contains("||&lt;@&amp;30&gt;||"));
    }

    #[test]
    fn styles() {
        let text =
            format(">>> # Heading\n-# note\n__**yes**__ ~~no~~ ||secret|| *here*\n- one\n- two");
        for part in [
            "<blockquote>",
            "<h1>Heading",
            "<sub>note",
            "<u><strong>yes",
            "<del>no",
            "class=\"spoiler\"",
            "<em>here",
            "<ul>",
            "<li>two",
        ] {
            assert!(text.contains(part), "{text}");
        }
    }

    #[test]
    fn discord_blocks() {
        let text = format("intro\n>>> quote\nnext\n~once~ ~~twice~~");
        assert!(
            text.contains("</p>\n<blockquote><p>quote<br>next<br>~once~ <del>twice</del>"),
            "{text}"
        );
        assert!(format("#### Four\n---").contains("<p>#### Four</p><p>---</p>"));
        assert!(!format("```js\n>>> code\n```").contains("<blockquote>"));
    }

    #[test]
    fn links() {
        let text = format(
            "[safe](https://a.test/?a&b) https://b.test\n[bad](javascript:alert(1)) [local](file:///tmp) ![x](https://c.test)\n<img src=x onerror=bad>",
        );
        assert!(text.contains("href=\"https://a.test/?a&amp;b\""), "{text}");
        assert!(text.contains("href=\"https://b.test\""));
        assert!(!text.contains("href=\"javascript:"));
        assert!(!text.contains("href=\"file:"));
        assert!(!text.contains("<img"));
        assert!(text.contains("&lt;img"));
    }
}
