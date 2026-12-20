use std::borrow::Cow;

use jiff::{Timestamp, tz::TimeZone};

use super::{Names, post::Person};
use crate::Id;

const SPAN: usize = 96;

pub(crate) struct Lookup<'a> {
    pub users: &'a [Person<'a>],
    pub names: &'a Names,
    pub zone: &'a TimeZone,
}

pub(crate) fn stamp(time: Timestamp, zone: &TimeZone, format: &str) -> String {
    time.to_zoned_datetime(zone.clone())
        .strftime(format)
        .to_string()
}

pub(crate) fn plain<'t>(text: &'t str, lookup: &Lookup<'_>) -> Cow<'t, str> {
    if !text.contains('<') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['<', '`', '\\']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let step = match rest.as_bytes()[0] {
            b'\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            b'`' => code(rest),
            _ => match token(rest, lookup) {
                Some((step, text)) => {
                    out.push_str(&text);
                    rest = &rest[step..];
                    continue;
                }
                None => 1,
            },
        };
        out.push_str(&rest[..step]);
        rest = &rest[step..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

pub(super) fn code(rest: &str) -> usize {
    let run = rest
        .bytes()
        .take(3)
        .take_while(|byte| *byte == b'`')
        .count();
    let fence = &rest[..run];
    match rest[run..].find(fence) {
        Some(at) => run + at + run,
        None => run,
    }
}

pub(super) fn token(rest: &str, lookup: &Lookup<'_>) -> Option<(usize, String)> {
    let end = rest.bytes().take(SPAN).position(|byte| byte == b'>')?;
    let body = &rest[1..end];
    let text = if let Some(role) = body.strip_prefix("@&") {
        let name = lookup.names.roles.get(&id(role)?)?;
        format!("@{}", name.trim_start_matches('@'))
    } else if let Some(user) = body.strip_prefix('@') {
        let user = id(user.strip_prefix('!').unwrap_or(user))?;
        let person = lookup.users.iter().find(|person| person.id == user)?;
        format!("@{}", person.title())
    } else if let Some(channel) = body.strip_prefix('#') {
        format!("#{}", lookup.names.channels.get(&id(channel)?)?)
    } else if let Some(time) = body.strip_prefix("t:") {
        let (seconds, style) = time.split_once(':').unwrap_or((time, "f"));
        let time = Timestamp::from_second(seconds.parse().ok()?).ok()?;
        stamp(time, lookup.zone, layout(style))
    } else if let Some(command) = body.strip_prefix('/') {
        let (name, command) = command.rsplit_once(':')?;
        id(command)?;
        format!("/{name}")
    } else {
        let emoji = body.strip_prefix("a:").or_else(|| body.strip_prefix(':'))?;
        let (name, emoji) = emoji.split_once(':')?;
        id(emoji)?;
        let word = |char: char| char.is_ascii_alphanumeric() || char == '_';
        if name.is_empty() || !name.chars().all(word) {
            return None;
        }
        format!(":{name}:")
    };
    Some((end + 1, text))
}

fn id(text: &str) -> Option<Id> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn layout(style: &str) -> &'static str {
    match style {
        "t" => "%H:%M",
        "T" => "%H:%M:%S",
        "d" => "%Y-%m-%d",
        "D" => "%-d %B %Y",
        "F" => "%A, %-d %B %Y %H:%M",
        "s" => "%Y-%m-%d %H:%M",
        "S" => "%Y-%m-%d %H:%M:%S",
        _ => "%-d %B %Y %H:%M",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Format, options};

    fn render(text: &str) -> String {
        let options = options(Format::Text);
        let users: Vec<Person> = serde_json::from_str(
            r#"[{"id":"10","username":"ada","global_name":"Ada"},{"id":"11","username":"grace"}]"#,
        )
        .unwrap();
        let lookup = Lookup {
            users: &users,
            names: &options.names,
            zone: &options.zone,
        };
        plain(text, &lookup).into_owned()
    }

    #[test]
    fn untouched() {
        let options = options(Format::Text);
        let lookup = Lookup {
            users: &[],
            names: &options.names,
            zone: &options.zone,
        };
        assert!(matches!(
            plain("no tokens *here*", &lookup),
            Cow::Borrowed(_)
        ));
        assert_eq!(render("a < b > c"), "a < b > c");
        assert_eq!(render("<"), "<");
        assert_eq!(render("<<@10>"), "<@Ada");
        assert_eq!(render("<https://example.com>"), "<https://example.com>");
        assert_eq!(render("é<é>é"), "é<é>é");
    }

    #[test]
    fn mentions() {
        assert_eq!(
            render("hi <@10> and <@!11>, see <#20>"),
            "hi @Ada and @grace, see #general"
        );
        assert_eq!(render("<@&30> <@&1>"), "@mods @everyone");
        assert_eq!(render("<@99> <#99> <@&99>"), "<@99> <#99> <@&99>");
        assert_eq!(render("<@abc> <@> <@+10>"), "<@abc> <@> <@+10>");
    }

    #[test]
    fn emoji() {
        assert_eq!(render("<:pepe:123> <a:dance_2:456>"), ":pepe: :dance_2:");
        assert_eq!(render("<:bad name:123> <:x:y>"), "<:bad name:123> <:x:y>");
        assert_eq!(render("</ban user:77> now"), "/ban user now");
    }

    #[test]
    fn times() {
        assert_eq!(render("<t:1618953630>"), "20 April 2021 21:20");
        assert_eq!(render("<t:1618953630:t>"), "21:20");
        assert_eq!(render("<t:1618953630:T>"), "21:20:30");
        assert_eq!(render("<t:1618953630:d>"), "2021-04-20");
        assert_eq!(render("<t:1618953630:D>"), "20 April 2021");
        assert_eq!(render("<t:1618953630:F>"), "Tuesday, 20 April 2021 21:20");
        assert_eq!(render("<t:1618953630:R>"), "20 April 2021 21:20");
        assert_eq!(render("<t:soon>"), "<t:soon>");
        assert_eq!(
            render("<t:99999999999999999999>"),
            "<t:99999999999999999999>"
        );
    }

    #[test]
    fn literal() {
        assert_eq!(render("`<@10>` <@10>"), "`<@10>` @Ada");
        assert_eq!(
            render("```\n<@10> ` <#20>\n``` <#20>"),
            "```\n<@10> ` <#20>\n``` #general"
        );
        assert_eq!(render("``<@10> ` <@10>`` <@10>"), "``<@10> ` <@10>`` @Ada");
        assert_eq!(render("` <@10>"), "` @Ada");
        assert_eq!(render("\\<@10> <@10>"), "\\<@10> @Ada");
        assert_eq!(render("\\` <@10> `"), "\\` @Ada `");
        assert_eq!(render("<@10>\\"), "@Ada\\");
    }
}
