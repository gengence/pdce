use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::discord::Message;

use super::{Archive, Batch, ELIGIBLE, Error, Id};

pub struct Review {
    archive: Archive,
    author: Id,
    version: i64,
    total: usize,
    channels: usize,
}

pub struct Preview {
    pub channel: Id,
    pub message: Id,
    pub content: String,
    pub files: Vec<String>,
}

fn version(db: &Connection) -> rusqlite::Result<i64> {
    db.pragma_query_value(None, "data_version", |row| row.get(0))
}

impl Archive {
    pub fn review(
        mut self,
        author: Id,
        channels: &[Id],
        after: Id,
        before: Option<Id>,
        limit: Option<u32>,
        pending: bool,
    ) -> Result<Review, Error> {
        let before = before.unwrap_or(Id::MAX);
        let tx = self.db.transaction()?;
        let version = version(&tx)?;
        if let Some(owner) = tx
            .query_row("SELECT owner FROM profile", [], |row| row.get::<_, Id>(0))
            .optional()?
            && owner != author
        {
            return Err(Error::Account(owner));
        }
        tx.execute_batch("CREATE TEMP TABLE review (channel INTEGER, id INTEGER) STRICT")?;
        let mut total = 0;
        let mut matched = 0;
        let mut seen = HashSet::new();
        {
            let mut insert = tx.prepare(&format!(
                "INSERT INTO review
                 SELECT m.channel, m.id FROM message m
                 LEFT JOIN removal r ON r.channel = m.channel AND r.id = m.id
                 WHERE m.channel = ?1 AND m.author = ?2 AND m.id > ?3 AND m.id < ?4
                 AND {ELIGIBLE}
                 AND ((?5 = 0 AND r.id IS NULL) OR
                      (r.author = ?2 AND (r.state = 0 OR (?5 = 0 AND r.state = 3))))
                 ORDER BY m.id LIMIT ?6"
            ))?;
            for &channel in channels {
                if !seen.insert(channel) {
                    continue;
                }
                let remaining = limit.map_or(-1, |n| {
                    i64::from(n.saturating_sub(u32::try_from(total).unwrap_or(u32::MAX)))
                });
                if remaining == 0 {
                    break;
                }
                let count =
                    insert.execute(params![channel, author, after, before, pending, remaining])?;
                total += count;
                matched += usize::from(count > 0);
            }
        }
        tx.commit()?;
        Ok(Review {
            archive: self,
            author,
            version,
            total,
            channels: matched,
        })
    }
}

impl Review {
    pub fn lock(&self) -> Result<Option<std::fs::File>, Error> {
        self.archive.lock()
    }

    #[must_use]
    pub fn total(&self) -> usize {
        self.total
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn page(&self, offset: u32, size: u32) -> Result<Vec<Preview>, Error> {
        let db = &self.archive.db;
        if version(db)? != self.version {
            return Err(Error::Changed);
        }
        let mut select = db.prepare_cached(
            "SELECT r.channel, r.id, coalesce(json_extract(m.raw, '$.content'), ''),
                    m.raw
             FROM review r JOIN message m ON m.channel = r.channel AND m.id = r.id
             WHERE r.rowid > ?1 ORDER BY r.rowid LIMIT ?2",
        )?;
        let mut rows = select.query(params![offset, size])?;
        let mut page = Vec::new();
        while let Some(row) = rows.next()? {
            let data: Message =
                serde_json::from_str(row.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?)?;
            page.push(Preview {
                channel: row.get(0)?,
                message: row.get(1)?,
                content: row.get(2)?,
                files: data.files().map(|file| file.filename.clone()).collect(),
            });
        }
        Ok(page)
    }

    pub fn confirm(mut self, author: Id, answer: &str) -> Result<(Archive, Vec<Batch>), Error> {
        if author != self.author || self.total == 0 || answer != self.total.to_string() {
            return Err(Error::Confirmation);
        }
        let tx = self
            .archive
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version(&tx)? != self.version {
            return Err(Error::Changed);
        }
        tx.execute(
            "INSERT INTO profile (id, owner) VALUES (1, ?1) ON CONFLICT DO NOTHING",
            [author],
        )?;
        let plan = tx
            .prepare("INSERT INTO plan (author) VALUES (?1)")?
            .insert([author])?;
        tx.execute(
            "INSERT INTO removal (channel, id, author, plan)
             SELECT channel, id, ?1, ?2 FROM review WHERE true
             ON CONFLICT (channel, id) DO UPDATE SET state = 0, detail = NULL, plan = excluded.plan, preview = NULL
             WHERE removal.state = 3 AND removal.author = excluded.author",
            params![author, plan],
        )?;
        let batches = super::batches(
            tx.prepare("SELECT channel, id FROM review ORDER BY rowid")?
                .query([])?,
        )?;
        tx.execute_batch("DROP TABLE temp.review")?;
        tx.commit()?;
        Ok((self.archive, batches))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{archive::State, discord::Record};
    use serde_json::{json, value::to_raw_value};

    const OWNER: Id = Id::new(9);
    const ONE: Id = Id::new(1);
    const TWO: Id = Id::new(2);

    fn seed(archive: &mut Archive) {
        for channel in [ONE, TWO] {
            let raw = to_raw_value(&json!({"id":channel, "type":1})).unwrap();
            archive.save_channel(&Record::parse(raw).unwrap()).unwrap();
            let mut page = vec![];
            for n in 1..=9 {
                let id = channel.get() * 10 + n;
                let mut data = json!({
                    "id": id, "author":{"id": if n == 2 {8} else {9}},
                    "content": format!("Message {id}"),
                    "type": if n == 3 {21} else {0},
                });
                if n == 4 {
                    data["message_snapshots"] =
                        json!([{"message":{"attachments":[{"id":id,"filename":"report.csv"}]}}]);
                }
                page.push(Record::parse(to_raw_value(&data).unwrap()).unwrap());
            }
            archive.append(channel, &page).unwrap();
        }
    }

    fn review() -> Review {
        let mut archive = Archive::memory();
        seed(&mut archive);
        archive
            .review(OWNER, &[ONE], Id::new(0), None, None, false)
            .unwrap()
    }

    #[test]
    fn preview_is_read_only_and_confirmation_is_scoped() {
        let mut archive = Archive::memory();
        seed(&mut archive);
        archive.queue(OWNER, TWO, Id::new(0), None).unwrap();
        archive
            .enqueue(Id::new(8), ONE, "", [(Id::new(15), "other")])
            .unwrap();
        archive.queue(OWNER, ONE, Id::new(15), None).unwrap();
        for (id, state) in [(16, State::Gone), (17, State::Deleted), (18, State::Failed)] {
            archive.mark(ONE, Id::new(id), state, None).unwrap();
        }
        let before = archive.tally().unwrap();
        let review = archive
            .review(
                OWNER,
                &[ONE, ONE],
                Id::new(11),
                Some(Id::new(19)),
                None,
                false,
            )
            .unwrap();
        assert_eq!(review.channels(), 1);
        assert_eq!(review.total(), 2);
        assert_eq!(review.archive.tally().unwrap(), before);
        let first = review.page(0, 1).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].files, ["report.csv"]);
        assert_eq!(first[0].content, "Message 14");
        assert_eq!(review.page(1, 1).unwrap()[0].message, Id::new(18));
        assert!(review.page(2, 1).unwrap().is_empty());
        let (archive, batches) = review.confirm(OWNER, "2").unwrap();
        assert_eq!(
            batches,
            [Batch {
                channel: ONE,
                messages: vec![Id::new(14), Id::new(18)]
            }]
        );
        assert_eq!(archive.pending(OWNER, None).unwrap().len(), 2);
        assert_eq!(archive.strangers(OWNER).unwrap(), 1);
        let pending = archive
            .review(OWNER, &[ONE], Id::new(0), None, None, true)
            .unwrap();
        assert_eq!(pending.total(), 3);
        assert_eq!(pending.page(2, 1).unwrap()[0].message, Id::new(19));
    }

    #[test]
    fn requires_matching_account_and_count() {
        assert!(matches!(
            review().confirm(Id::new(8), "7"),
            Err(Error::Confirmation)
        ));
        assert!(matches!(
            review().confirm(OWNER, "6"),
            Err(Error::Confirmation)
        ));
        let archive = Archive::memory();
        let empty = archive
            .review(OWNER, &[ONE], Id::new(0), None, None, false)
            .unwrap();
        assert!(matches!(
            empty.confirm(OWNER, "0"),
            Err(Error::Confirmation)
        ));
    }

    #[test]
    fn global_limit_spans_channels() {
        let mut archive = Archive::memory();
        seed(&mut archive);
        let review = archive
            .review(OWNER, &[TWO, ONE], Id::new(0), None, Some(8), false)
            .unwrap();
        assert_eq!(review.total(), 8);
        let page = review.page(6, 10).unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].channel, TWO);
        assert_eq!(page[1].message, Id::new(11));
    }

    #[test]
    fn changed_archive_invalidates_review() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.db");
        let mut archive = Archive::open(&path).unwrap();
        seed(&mut archive);
        let other = Archive::open(&path).unwrap();
        let review = archive
            .review(OWNER, &[ONE], Id::new(0), None, None, false)
            .unwrap();
        other.queue(OWNER, TWO, Id::new(0), None).unwrap();
        assert!(matches!(review.page(0, 1), Err(Error::Changed)));
        assert!(matches!(review.confirm(OWNER, "7"), Err(Error::Changed)));
        assert_eq!(other.pending(OWNER, None).unwrap().len(), 1);
    }
}
