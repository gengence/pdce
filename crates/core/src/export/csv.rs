use std::{
    borrow::Cow,
    io::{self, Write},
};

use super::{
    Error, Options,
    markup::{Lookup, plain, stamp},
    post::Post,
};

const HEADER: [&str; 7] = [
    "id",
    "time",
    "author_id",
    "author",
    "content",
    "attachments",
    "reactions",
];

fn cell(text: &str) -> Cow<'_, str> {
    if text.starts_with(['\t', '\r', '\n'])
        || text
            .trim_start()
            .starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
    {
        Cow::Owned(format!("'{text}"))
    } else {
        Cow::Borrowed(text)
    }
}

pub struct Csv<'a, W: Write> {
    out: csv::Writer<W>,
    options: &'a Options,
    count: usize,
}

impl<'a, W: Write> Csv<'a, W> {
    pub fn new(out: W, options: &'a Options) -> Result<Self, Error> {
        let mut out = csv::Writer::from_writer(out);
        out.write_record(HEADER).map_err(io::Error::from)?;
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
        let time = post.time();
        let forwarded = post
            .message_snapshots
            .first()
            .map(|snapshot| &snapshot.message);
        let content = match (post.notice(), forwarded) {
            (Some(notice), _) => notice,
            (None, Some(part)) if post.content.is_empty() => {
                plain(&part.content, &lookup).into_owned()
            }
            (None, _) => plain(&post.content, &lookup).into_owned(),
        };
        let attachments = post
            .attachments
            .iter()
            .chain(forwarded.into_iter().flat_map(|part| &part.attachments))
            .map(super::post::File::link)
            .collect::<Vec<_>>()
            .join(" ");
        let reactions = post
            .reactions
            .iter()
            .map(|reaction| format!("{} {}", reaction.emoji.label(), reaction.count))
            .collect::<Vec<_>>()
            .join(", ");
        let author = post.author.as_ref();
        self.out
            .write_record([
                post.id.to_string().as_str(),
                &stamp(time, &self.options.zone, "%Y-%m-%dT%H:%M:%S%.3f%:z"),
                &author
                    .map(|author| author.id.to_string())
                    .unwrap_or_default(),
                &cell(author.map_or("", |author| &*author.username)),
                &cell(&content),
                &cell(&attachments),
                &cell(&reactions),
            ])
            .map_err(io::Error::from)?;
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<usize, Error> {
        self.out.flush()?;
        Ok(self.count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Id,
        export::{Format, options},
    };

    #[test]
    fn spreadsheet_cells() {
        for text in ["=1+2", " +1", "-1", "@name", "\tx", "＝1"] {
            assert_eq!(cell(text), format!("'{text}"));
        }
        assert_eq!(cell("ordinary text"), "ordinary text");
    }

    #[test]
    fn rows() {
        let options = options(Format::Csv);
        let id = Id::from_millis(1_700_000_000_123);
        let messages = [
            format!(
                r#"{{"id":"{id}","content":"a, \"b\"\n<@&30>","author":{{"id":"4","username":"ada","global_name":"Ada"}},"attachments":[{{"filename":"a.png","url":"https://x/a.png"}},{{"filename":"b.png","url":"https://x/b.png"}}],"reactions":[{{"count":2,"emoji":{{"id":null,"name":"👍"}}}},{{"count":1,"emoji":{{"id":"8","name":"pepe"}}}}]}}"#
            ),
            r#"{"id":"0","type":6,"author":{"id":"5","username":"grace"}}"#.to_owned(),
            r#"{"id":"1","content":"","message_snapshots":[{"message":{"content":"inner","attachments":[{"filename":"c","url":"https://x/c"}]}}]}"#.to_owned(),
        ];
        let mut bytes = Vec::new();
        let mut csv = Csv::new(&mut bytes, &options).unwrap();
        for raw in &messages {
            csv.write(&serde_json::from_str(raw).unwrap()).unwrap();
        }
        assert_eq!(csv.finish().unwrap(), 3);

        let mut reader = ::csv::Reader::from_reader(&bytes[..]);
        assert_eq!(reader.headers().unwrap(), &HEADER[..]);
        let rows: Vec<Vec<String>> = reader
            .records()
            .map(|row| row.unwrap().iter().map(str::to_owned).collect())
            .collect();
        assert_eq!(
            rows[0],
            [
                id.to_string().as_str(),
                "2023-11-14T22:13:20.123+00:00",
                "4",
                "ada",
                "a, \"b\"\n@mods",
                "https://x/a.png https://x/b.png",
                "👍 2, :pepe: 1",
            ]
        );
        assert_eq!(
            rows[1],
            [
                "0",
                "2015-01-01T00:00:00.000+00:00",
                "5",
                "grace",
                "Pinned a message.",
                "",
                ""
            ]
        );
        assert_eq!(rows[2][2..], ["", "", "inner", "https://x/c", ""]);
    }
}
