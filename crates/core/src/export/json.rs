use std::io::{self, Write};

use super::{Head, VERSION};

pub struct Json<W: Write> {
    out: W,
    count: usize,
}

impl<W: Write> Json<W> {
    pub fn new(mut out: W, head: &Head<'_>) -> io::Result<Self> {
        write!(
            out,
            r#"{{"version":{VERSION},"exported":"{}","guild":{},"channel":{},"messages":["#,
            head.exported,
            head.guild.unwrap_or("null"),
            head.channel,
        )?;
        Ok(Self { out, count: 0 })
    }

    pub fn write(&mut self, raw: &str) -> io::Result<()> {
        if self.count > 0 {
            self.out.write_all(b",")?;
        }
        self.out.write_all(raw.as_bytes())?;
        self.count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<usize> {
        writeln!(self.out, r#"],"count":{}}}"#, self.count)?;
        self.out.flush()?;
        Ok(self.count)
    }
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn guild() {
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: Some(r#"{"id":"1","name":"g"}"#),
            parent: None,
            channel: r#"{"id":"2","type":0}"#,
        };
        let mut bytes = Vec::new();
        let mut json = Json::new(&mut bytes, &head).unwrap();
        for raw in [
            r#"{"id":"3","content":"a"}"#,
            r#"{"id":"4","content":"b"}"#,
            r#"{"id":"5","content":"\"c\""}"#,
        ] {
            json.write(raw).unwrap();
        }
        assert_eq!(json.finish().unwrap(), 3);
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            value,
            json!({
                "version": 1,
                "exported": "1970-01-01T00:00:00Z",
                "guild": {"id": "1", "name": "g"},
                "channel": {"id": "2", "type": 0},
                "messages": [
                    {"id": "3", "content": "a"},
                    {"id": "4", "content": "b"},
                    {"id": "5", "content": "\"c\""},
                ],
                "count": 3,
            })
        );
        assert!(bytes.ends_with(b"\n"));
    }

    #[test]
    fn empty() {
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: None,
            parent: None,
            channel: r#"{"id":"2","type":1}"#,
        };
        let mut bytes = Vec::new();
        let json = Json::new(&mut bytes, &head).unwrap();
        assert_eq!(json.finish().unwrap(), 0);
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["guild"], Value::Null);
        assert_eq!(value["messages"], json!([]));
        assert_eq!(value["count"], 0);
    }
}
