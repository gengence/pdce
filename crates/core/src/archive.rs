mod review;

pub use review::{Preview, Review};

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use directories::ProjectDirs;
use rusqlite::{
    Connection, OptionalExtension, Row, params,
    types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, Type, ValueRef},
};

use crate::{
    Id,
    discord::{Channel, Guild, Message, Record},
    export::{self, Names},
    purge::Batch,
    scope::Scope,
};

pub(crate) const PAGE: u32 = 128;

const ELIGIBLE: &str = "coalesce(json_extract(raw, '$.type'), 0) NOT IN (1, 2, 3, 4, 5, 21)";

const MIGRATIONS: [&str; 5] = [SCHEMA, REMOVAL, PREVIEW, ATTACHMENT, FORWARDS];

const SCHEMA: &str = "
CREATE TABLE guild (
    id INTEGER PRIMARY KEY,
    raw TEXT NOT NULL
) STRICT;

CREATE TABLE channel (
    id INTEGER PRIMARY KEY,
    guild INTEGER REFERENCES guild (id),
    raw TEXT NOT NULL,
    cursor INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE message (
    channel INTEGER NOT NULL REFERENCES channel (id),
    id INTEGER NOT NULL,
    author INTEGER,
    raw TEXT NOT NULL,
    PRIMARY KEY (channel, id)
) STRICT, WITHOUT ROWID;
";

const REMOVAL: &str = "
CREATE TABLE removal (
    channel INTEGER NOT NULL,
    id INTEGER NOT NULL,
    author INTEGER NOT NULL,
    state INTEGER NOT NULL DEFAULT 0,
    detail TEXT,
    PRIMARY KEY (channel, id)
) STRICT, WITHOUT ROWID;
";

const PREVIEW: &str = "
ALTER TABLE removal ADD COLUMN preview TEXT;

CREATE TABLE label (
    channel INTEGER PRIMARY KEY,
    text TEXT NOT NULL
) STRICT;
";

const ATTACHMENT: &str = "
CREATE TABLE attachment (
    id INTEGER PRIMARY KEY,
    channel INTEGER NOT NULL,
    message INTEGER NOT NULL,
    name TEXT NOT NULL,
    size INTEGER NOT NULL,
    hash BLOB,
    FOREIGN KEY (channel, message) REFERENCES message (channel, id)
) STRICT;

CREATE INDEX attachment_pending ON attachment (channel) WHERE hash IS NULL;

INSERT INTO attachment (id, channel, message, name, size)
SELECT
    CAST(json_extract(item.value, '$.id') AS INTEGER),
    message.channel,
    message.id,
    coalesce(json_extract(item.value, '$.filename'), ''),
    coalesce(json_extract(item.value, '$.size'), 0)
FROM message
JOIN json_each(message.raw, '$.attachments') AS item
WHERE json_extract(item.value, '$.id') IS NOT NULL;
";

const FORWARDS: &str = "
CREATE INDEX message_media ON message(channel, id)
WHERE json_array_length(raw, '$.attachments') > 0
   OR json_array_length(raw, '$.message_snapshots') > 0;

INSERT OR IGNORE INTO attachment (id, channel, message, name, size)
SELECT CAST(json_extract(item.value, '$.id') AS INTEGER),
       message.channel, message.id,
       coalesce(json_extract(item.value, '$.filename'), ''),
       coalesce(json_extract(item.value, '$.size'), 0)
FROM message
JOIN json_each(message.raw, '$.message_snapshots') AS snapshot
JOIN json_each(snapshot.value, '$.message.attachments') AS item
WHERE (json_array_length(raw, '$.attachments') > 0 OR json_array_length(raw, '$.message_snapshots') > 0)
  AND json_extract(item.value, '$.id') IS NOT NULL;
";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot create {}: {source}", path.display())]
    Create { path: PathBuf, source: io::Error },
    #[error("the archive was written by a newer version of pdce")]
    Newer,
    #[error("the archive changed; review the messages again")]
    Changed,
    #[error("the account or message count does not match the review")]
    Confirmation,
    #[error("archive error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("the archive holds unreadable data: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Stored {
    pub guild: Option<String>,
    pub parent: Option<String>,
    pub channel: String,
}

impl Stored {
    pub fn name(&self) -> Result<String, serde_json::Error> {
        let (guild, parent, channel) = self.parse()?;
        let guild = guild.as_ref().map(|guild| guild.name.as_str());
        Ok(export::name(guild, parent.as_deref(), &channel))
    }

    pub fn label(&self) -> Result<String, serde_json::Error> {
        let (guild, parent, channel) = self.parse()?;
        let parts = [guild.map(|guild| guild.name), parent, Some(channel.title())];
        let parts: Vec<_> = parts
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
        Ok(parts.join(" / "))
    }

    fn parse(&self) -> Result<(Option<Guild>, Option<String>, Channel), serde_json::Error> {
        let guild = self
            .guild
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        let channel: Channel = serde_json::from_str(&self.channel)?;
        let parent = match &self.parent {
            Some(parent) if channel.thread() => {
                Some(serde_json::from_str::<Channel>(parent)?.title())
            }
            _ => None,
        };
        Ok((guild, parent, channel))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending = 0,
    Deleted = 1,
    Gone = 2,
    Failed = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tally {
    pub channel: Id,
    pub pending: usize,
    pub deleted: usize,
    pub gone: usize,
    pub failed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub id: Id,
    pub url: String,
}

pub struct Archive {
    db: Connection,
    home: Option<PathBuf>,
}

#[must_use]
pub fn path() -> Option<PathBuf> {
    let dirs = ProjectDirs::from("", "", "pdce")?;
    Some(dirs.data_dir().join("archive.db"))
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self, Error> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| Error::Create {
                path: parent.to_owned(),
                source,
            })?;
        }
        Self::setup(Connection::open(path)?, Some(path.to_owned()))
    }

    #[cfg(test)]
    pub(crate) fn memory() -> Self {
        Self::setup(Connection::open_in_memory().unwrap(), None).unwrap()
    }

    #[must_use]
    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    fn setup(mut db: Connection, home: Option<PathBuf>) -> Result<Self, Error> {
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let done = usize::try_from(version).unwrap_or(usize::MAX);
        if done > MIGRATIONS.len() {
            return Err(Error::Newer);
        }
        for (number, sql) in (1u32..).zip(MIGRATIONS).skip(done) {
            let tx = db.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", number)?;
            tx.commit()?;
        }
        Ok(Self { db, home })
    }

    pub fn save_guild(&self, guild: &Record<Guild>) -> Result<(), Error> {
        self.db.execute(
            "INSERT INTO guild (id, raw) VALUES (?1, ?2)
             ON CONFLICT (id) DO UPDATE SET raw = excluded.raw",
            params![guild.data.id, guild.raw.get()],
        )?;
        Ok(())
    }

    pub fn save_channel(&self, channel: &Record<Channel>) -> Result<(), Error> {
        self.db.execute(
            "INSERT INTO channel (id, guild, raw) VALUES (?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET guild = excluded.guild, raw = excluded.raw",
            params![channel.data.id, channel.data.guild_id, channel.raw.get()],
        )?;
        Ok(())
    }

    pub fn messages(&self, channel: Id) -> Result<usize, Error> {
        self.count_messages(channel, Id::new(0), None)
    }

    pub fn count_messages(
        &self,
        channel: Id,
        after: Id,
        before: Option<Id>,
    ) -> Result<usize, Error> {
        let before = before.unwrap_or(Id::MAX);
        Ok(self
            .db
            .prepare_cached(
                "SELECT count(*) FROM message WHERE channel = ?1 AND id > ?2 AND id < ?3",
            )?
            .query_row([channel, after, before], |row| count(row, 0))?)
    }

    pub fn cursor(&self, channel: Id) -> Result<Id, Error> {
        let cursor = self
            .db
            .query_row(
                "SELECT cursor FROM channel WHERE id = ?1",
                [channel],
                |row| row.get(0),
            )
            .optional()?;
        Ok(cursor.unwrap_or(Id::new(0)))
    }

    pub fn rewind(&self, channel: Id) -> Result<(), Error> {
        self.db
            .execute("UPDATE channel SET cursor = 0 WHERE id = ?1", [channel])?;
        Ok(())
    }

    pub fn append(&mut self, channel: Id, page: &[Record<Message>]) -> Result<(), Error> {
        let Some(last) = page.last() else {
            return Ok(());
        };
        let tx = self.db.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO message (channel, id, author, raw) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (channel, id) DO UPDATE
                 SET author = excluded.author, raw = excluded.raw",
            )?;
            let mut attach = tx.prepare_cached(
                "INSERT INTO attachment (id, channel, message, name, size)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, size = excluded.size",
            )?;
            for message in page {
                let author = message.data.author.as_ref().map(|author| author.id);
                insert.execute(params![channel, message.data.id, author, message.raw.get()])?;
                for attachment in message.data.files() {
                    let size = i64::try_from(attachment.size).unwrap_or(i64::MAX);
                    attach.execute(params![
                        attachment.id,
                        channel,
                        message.data.id,
                        attachment.filename,
                        size
                    ])?;
                }
            }
        }
        tx.execute(
            "UPDATE channel SET cursor = ?2 WHERE id = ?1",
            [channel, last.data.id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn media(
        &self,
        channel: Id,
        after: Id,
        before: Option<Id>,
        limit: u32,
    ) -> Result<Vec<Message>, Error> {
        let before = before.unwrap_or(Id::MAX);
        let mut select = self.db.prepare_cached(
            "SELECT raw FROM message
             WHERE channel = ?1 AND id > ?2 AND id < ?3
             AND (json_array_length(raw, '$.attachments') > 0 OR json_array_length(raw, '$.message_snapshots') > 0)
             ORDER BY id LIMIT ?4",
        )?;
        let mut rows = select.query(params![channel, after, before, limit])?;
        let mut messages = Vec::new();
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
            messages.push(serde_json::from_str(raw)?);
        }
        Ok(messages)
    }

    pub fn wanted(&self, channel: Id) -> Result<Vec<Wanted>, Error> {
        let mut wanted = Vec::new();
        let mut after = Id::new(0);
        loop {
            let page = self.media(channel, after, None, PAGE)?;
            let Some(last) = page.last() else { break };
            after = last.id;
            for file in page.iter().flat_map(Message::files) {
                if !file.url.is_empty() && self.kept(file.id)?.is_none() {
                    wanted.push(Wanted {
                        id: file.id,
                        url: file.url.clone(),
                    });
                }
            }
        }
        Ok(wanted)
    }

    pub fn keep(&self, attachment: Id, hash: &[u8; 32]) -> Result<(), Error> {
        self.db
            .prepare_cached("UPDATE attachment SET hash = ?2 WHERE id = ?1")?
            .execute(params![attachment, &hash[..]])?;
        Ok(())
    }

    pub fn kept(&self, attachment: Id) -> Result<Option<[u8; 32]>, Error> {
        let hash: Option<Option<[u8; 32]>> = self
            .db
            .prepare_cached("SELECT hash FROM attachment WHERE id = ?1")?
            .query_row([attachment], |row| row.get(0))
            .optional()?;
        Ok(hash.flatten())
    }

    pub fn load(&self, channel: Id) -> Result<Option<Stored>, Error> {
        let stored = self
            .db
            .query_row(
                "SELECT channel.raw, guild.raw, parent.raw FROM channel
                 LEFT JOIN guild ON guild.id = channel.guild
                 LEFT JOIN channel AS parent
                 ON parent.id = CAST(json_extract(channel.raw, '$.parent_id') AS INTEGER)
                 WHERE channel.id = ?1",
                [channel],
                |row| {
                    Ok(Stored {
                        channel: row.get(0)?,
                        guild: row.get(1)?,
                        parent: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(stored)
    }

    pub fn names(&self) -> Result<Names, Error> {
        let mut names = Names::default();
        let mut select = self.db.prepare("SELECT raw FROM guild")?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
            names.guild(&serde_json::from_str(raw)?);
        }
        let mut select = self
            .db
            .prepare("SELECT raw FROM channel WHERE guild IS NOT NULL")?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
            names.channel(&serde_json::from_str(raw)?);
        }
        Ok(names)
    }

    pub fn select(&self, scope: &Scope) -> Result<Vec<Id>, Error> {
        let kinds = if scope.threads {
            "0, 2, 5, 10, 11, 12, 13"
        } else {
            "0, 2, 5, 13"
        };
        let mut ids = Vec::new();
        let mut kind = self
            .db
            .prepare_cached("SELECT json_extract(raw, '$.type') FROM channel WHERE id = ?1")?;
        let mut posts = self.db.prepare_cached(
            "SELECT id FROM channel
             WHERE CAST(json_extract(raw, '$.parent_id') AS INTEGER) = ?1
             AND json_extract(raw, '$.type') IN (10, 11, 12)
             ORDER BY id",
        )?;
        for channel in &scope.channels {
            let found: Option<Option<i64>> =
                kind.query_row([channel], |row| row.get(0)).optional()?;
            if let Some(Some(15 | 16)) = found {
                let rows = posts.query_map([channel], |row| row.get(0))?;
                ids.extend(rows.collect::<Result<Vec<Id>, _>>()?);
            } else {
                ids.push(*channel);
            }
        }
        let mut guilds = self.db.prepare(&format!(
            "SELECT id FROM channel
             WHERE guild = ?1 AND json_extract(raw, '$.type') IN ({kinds})
             ORDER BY id"
        ))?;
        for guild in &scope.guilds {
            let rows = guilds.query_map([guild], |row| row.get(0))?;
            ids.extend(rows.collect::<Result<Vec<Id>, _>>()?);
        }
        let rest = match (scope.all, scope.dms) {
            (true, _) => Some(format!(
                "SELECT id FROM channel
                 WHERE guild IS NULL OR json_extract(raw, '$.type') IN ({kinds})
                 ORDER BY guild, id"
            )),
            (false, true) => {
                Some("SELECT id FROM channel WHERE guild IS NULL ORDER BY id".to_owned())
            }
            (false, false) => None,
        };
        if let Some(sql) = rest {
            let mut select = self.db.prepare(&sql)?;
            let rows = select.query_map([], |row| row.get(0))?;
            ids.extend(rows.collect::<Result<Vec<Id>, _>>()?);
        }
        let mut seen = HashSet::new();
        ids.retain(|id| seen.insert(*id));
        Ok(ids)
    }

    pub fn queue(
        &self,
        author: Id,
        channel: Id,
        after: Id,
        before: Option<Id>,
    ) -> Result<usize, Error> {
        let before = before.unwrap_or(Id::MAX);
        let count = self
            .db
            .prepare_cached(&format!(
                "INSERT INTO removal (channel, id, author)
                 SELECT channel, id, author FROM message
                 WHERE channel = ?1 AND author = ?2 AND id > ?3 AND id < ?4
                 AND {ELIGIBLE}
                 ON CONFLICT (channel, id) DO UPDATE SET state = 0, detail = NULL
                 WHERE removal.state = 3"
            ))?
            .execute([channel, author, after, before])?;
        Ok(count)
    }

    pub fn enqueue<'a>(
        &mut self,
        author: Id,
        channel: Id,
        label: &str,
        entries: impl IntoIterator<Item = (Id, &'a str)>,
    ) -> Result<usize, Error> {
        let tx = self.db.transaction()?;
        let mut count = 0;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO removal (channel, id, author, preview) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (channel, id) DO UPDATE SET state = 0, detail = NULL
                 WHERE removal.state = 3",
            )?;
            for (message, preview) in entries {
                count += insert.execute(params![channel, message, author, preview])?;
            }
        }
        tx.execute(
            "INSERT INTO label (channel, text) VALUES (?1, ?2)
             ON CONFLICT (channel) DO UPDATE SET text = excluded.text",
            params![channel, label],
        )?;
        tx.commit()?;
        Ok(count)
    }

    pub fn label(&self, channel: Id) -> Result<String, Error> {
        if let Some(stored) = self.load(channel)? {
            return Ok(stored.label()?);
        }
        let label = self
            .db
            .query_row(
                "SELECT text FROM label WHERE channel = ?1",
                [channel],
                |row| row.get(0),
            )
            .optional()?;
        Ok(label.unwrap_or_default())
    }

    pub fn pending(&self, author: Id, limit: Option<usize>) -> Result<Vec<Batch>, Error> {
        let limit = limit.map_or(-1, |limit| i64::try_from(limit).unwrap_or(i64::MAX));
        let mut select = self.db.prepare_cached(
            "SELECT channel, id FROM removal
             WHERE state = 0 AND author = ?1
             ORDER BY channel, id LIMIT ?2",
        )?;
        batches(select.query(params![author, limit])?)
    }

    pub fn strangers(&self, author: Id) -> Result<usize, Error> {
        let count = self.db.query_row(
            "SELECT count(*) FROM removal WHERE state = 0 AND author != ?1",
            [author],
            |row| count(row, 0),
        )?;
        Ok(count)
    }

    pub fn mark(
        &self,
        channel: Id,
        message: Id,
        state: State,
        detail: Option<&str>,
    ) -> Result<(), Error> {
        self.db
            .prepare_cached(
                "UPDATE removal SET state = ?3, detail = ?4 WHERE channel = ?1 AND id = ?2",
            )?
            .execute(params![channel, message, state as i64, detail])?;
        Ok(())
    }

    pub fn tally(&self) -> Result<Vec<Tally>, Error> {
        let mut select = self.db.prepare_cached(
            "SELECT channel, sum(state = 0), sum(state = 1), sum(state = 2), sum(state = 3)
             FROM removal GROUP BY channel ORDER BY channel",
        )?;
        let rows = select.query_map([], |row| {
            Ok(Tally {
                channel: row.get(0)?,
                pending: count(row, 1)?,
                deleted: count(row, 2)?,
                gone: count(row, 3)?,
                failed: count(row, 4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn discard(&self) -> Result<usize, Error> {
        Ok(self
            .db
            .execute("DELETE FROM removal WHERE state IN (0, 3)", [])?)
    }

    pub fn queued<E: From<rusqlite::Error>>(
        &self,
        mut each: impl FnMut(Id, Id, Option<&str>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut select = self.db.prepare_cached(
            "SELECT removal.channel, removal.id,
             coalesce(removal.preview, json_extract(message.raw, '$.content'))
             FROM removal LEFT JOIN message
             ON message.channel = removal.channel AND message.id = removal.id
             WHERE removal.state = 0
             ORDER BY removal.channel, removal.id",
        )?;
        let mut rows = select.query([])?;
        while let Some(row) = rows.next()? {
            let content = row
                .get_ref(2)?
                .as_str_or_null()
                .map_err(rusqlite::Error::from)?;
            each(row.get(0)?, row.get(1)?, content)?;
        }
        Ok(())
    }

    pub fn read<E: From<rusqlite::Error>>(
        &self,
        channel: Id,
        after: Id,
        before: Option<Id>,
        mut each: impl FnMut(&str) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut select = self.db.prepare_cached(
            "SELECT raw FROM message
             WHERE channel = ?1 AND id > ?2 AND id < ?3
             ORDER BY id",
        )?;
        let before = before.unwrap_or(Id::MAX);
        let mut rows = select.query([channel, after, before])?;
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
            each(raw)?;
        }
        Ok(())
    }
}

fn batches(mut rows: rusqlite::Rows<'_>) -> Result<Vec<Batch>, Error> {
    let mut batches: Vec<Batch> = Vec::new();
    while let Some(row) = rows.next()? {
        let channel: Id = row.get(0)?;
        let message: Id = row.get(1)?;
        match batches.last_mut() {
            Some(batch) if batch.channel == channel => batch.messages.push(message),
            _ => batches.push(Batch {
                channel,
                messages: vec![message],
            }),
        }
    }
    Ok(batches)
}

fn count(row: &Row<'_>, index: usize) -> rusqlite::Result<usize> {
    let value: i64 = row.get(index)?;
    usize::try_from(value)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(index, Type::Integer, err.into()))
}

impl ToSql for Id {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        i64::try_from(self.get())
            .map(ToSqlOutput::from)
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))
    }
}

impl FromSql for Id {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        u64::try_from(value.as_i64()?)
            .map(Id::new)
            .map_err(|err| FromSqlError::Other(err.into()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::value::RawValue;

    use super::*;

    fn record<T: serde::de::DeserializeOwned>(text: &str) -> Record<T> {
        Record::parse(RawValue::from_string(text.to_owned()).unwrap()).unwrap()
    }

    fn page(ids: impl IntoIterator<Item = u64>) -> Vec<Record<Message>> {
        ids.into_iter()
            .map(|id| record(&format!(r#"{{"id":"{id}","author":{{"id":"9"}}}}"#)))
            .collect()
    }

    fn seeded() -> Archive {
        let archive = Archive::memory();
        archive
            .save_guild(&record(r#"{"id":"1","name":"g"}"#))
            .unwrap();
        archive
            .save_channel(&record(r#"{"id":"2","type":0,"guild_id":"1"}"#))
            .unwrap();
        archive
            .save_channel(&record(r#"{"id":"3","type":1}"#))
            .unwrap();
        archive
    }

    fn ids(archive: &Archive, channel: u64, after: u64, before: Option<u64>) -> Vec<u64> {
        let mut found = Vec::new();
        archive
            .read(
                Id::new(channel),
                Id::new(after),
                before.map(Id::new),
                |raw| {
                    let message: Message = serde_json::from_str(raw).unwrap();
                    found.push(message.id.get());
                    Ok::<_, rusqlite::Error>(())
                },
            )
            .unwrap();
        found
    }

    #[test]
    fn cursor() {
        let mut archive = seeded();
        assert_eq!(archive.cursor(Id::new(2)).unwrap(), Id::new(0));
        assert_eq!(archive.cursor(Id::new(404)).unwrap(), Id::new(0));
        archive.append(Id::new(2), &page(10..=12)).unwrap();
        assert_eq!(archive.cursor(Id::new(2)).unwrap(), Id::new(12));
        archive.append(Id::new(2), &[]).unwrap();
        assert_eq!(archive.cursor(Id::new(2)).unwrap(), Id::new(12));
        archive
            .save_channel(&record(
                r#"{"id":"2","type":0,"guild_id":"1","name":"new"}"#,
            ))
            .unwrap();
        assert_eq!(archive.cursor(Id::new(2)).unwrap(), Id::new(12));
        archive.rewind(Id::new(2)).unwrap();
        assert_eq!(archive.cursor(Id::new(2)).unwrap(), Id::new(0));
    }

    #[test]
    fn read() {
        let mut archive = seeded();
        archive.append(Id::new(2), &page([30, 10, 20])).unwrap();
        archive.append(Id::new(3), &page([15])).unwrap();
        assert_eq!(ids(&archive, 2, 0, None), [10, 20, 30]);
        assert_eq!(ids(&archive, 2, 10, None), [20, 30]);
        assert_eq!(ids(&archive, 2, 0, Some(30)), [10, 20]);
        assert_eq!(ids(&archive, 3, 0, None), [15]);
        assert_eq!(ids(&archive, 404, 0, None), [0; 0]);
    }

    #[test]
    fn upsert() {
        let mut archive = seeded();
        archive.append(Id::new(2), &page([10])).unwrap();
        let edited = record(r#"{"id":"10","content":"edited"}"#);
        archive.append(Id::new(2), &[edited]).unwrap();
        let mut raws = Vec::new();
        archive
            .read(Id::new(2), Id::new(0), None, |raw| {
                raws.push(raw.to_owned());
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
        assert_eq!(raws, [r#"{"id":"10","content":"edited"}"#]);
    }

    #[test]
    fn load() {
        let archive = seeded();
        assert_eq!(
            archive.load(Id::new(2)).unwrap(),
            Some(Stored {
                guild: Some(r#"{"id":"1","name":"g"}"#.into()),
                parent: None,
                channel: r#"{"id":"2","type":0,"guild_id":"1"}"#.into(),
            })
        );
        assert_eq!(archive.load(Id::new(3)).unwrap().unwrap().guild, None);
        archive
            .save_channel(&record(
                r#"{"id":"2","type":0,"guild_id":"1","name":"general"}"#,
            ))
            .unwrap();
        let stored = archive.load(Id::new(2)).unwrap().unwrap();
        assert_eq!(stored.name().unwrap(), "g - general [2]");
        assert_eq!(archive.load(Id::new(404)).unwrap(), None);
    }

    #[test]
    fn names() {
        let archive = seeded();
        archive
            .save_guild(&record(
                r#"{"id":"1","name":"g","roles":[{"id":"5","name":"mods","permissions":"0"}]}"#,
            ))
            .unwrap();
        archive
            .save_channel(&record(
                r#"{"id":"2","type":0,"guild_id":"1","name":"general"}"#,
            ))
            .unwrap();
        let names = archive.names().unwrap();
        assert_eq!(names.roles[&Id::new(5)], "mods");
        assert_eq!(names.channels[&Id::new(2)], "general");
        assert_eq!(names.channels.len(), 1);
    }

    #[test]
    fn select() {
        let archive = seeded();
        archive
            .save_channel(&record(r#"{"id":"4","type":0,"guild_id":"1"}"#))
            .unwrap();
        let pick = |scope: Scope| {
            let ids = archive.select(&scope).unwrap();
            ids.into_iter().map(Id::get).collect::<Vec<_>>()
        };
        let scope = |channels: &[u64], guilds: &[u64], dms, all| Scope {
            channels: channels.iter().copied().map(Id::new).collect(),
            guilds: guilds.iter().copied().map(Id::new).collect(),
            dms,
            all,
            threads: true,
        };
        assert_eq!(pick(scope(&[], &[1], false, false)), [2, 4]);
        assert_eq!(pick(scope(&[], &[], true, false)), [3]);
        assert_eq!(pick(scope(&[4, 99], &[1], true, false)), [4, 99, 2, 3]);
        assert_eq!(pick(scope(&[], &[], false, true)), [3, 2, 4]);
        assert_eq!(pick(scope(&[], &[404], false, false)), [0; 0]);
    }

    #[test]
    fn threads() {
        let archive = seeded();
        for raw in [
            r#"{"id":"20","type":15,"guild_id":"1","name":"help"}"#,
            r#"{"id":"21","type":11,"guild_id":"1","name":"a post","parent_id":"20"}"#,
            r#"{"id":"22","type":11,"guild_id":"1","name":"reply","parent_id":"2"}"#,
            r#"{"id":"23","type":4,"guild_id":"1","name":"category"}"#,
        ] {
            archive.save_channel(&record(raw)).unwrap();
        }
        let pick = |channels: &[u64], guilds: &[u64], all, threads| {
            let scope = Scope {
                channels: channels.iter().copied().map(Id::new).collect(),
                guilds: guilds.iter().copied().map(Id::new).collect(),
                dms: false,
                all,
                threads,
            };
            let ids = archive.select(&scope).unwrap();
            ids.into_iter().map(Id::get).collect::<Vec<_>>()
        };
        assert_eq!(pick(&[], &[1], false, true), [2, 21, 22]);
        assert_eq!(pick(&[], &[1], false, false), [2]);
        assert_eq!(pick(&[], &[], true, true), [3, 2, 21, 22]);
        assert_eq!(pick(&[], &[], true, false), [3, 2]);
        assert_eq!(pick(&[20], &[], false, true), [21]);
        assert_eq!(pick(&[22, 404], &[], false, false), [22, 404]);

        let post = archive.load(Id::new(21)).unwrap().unwrap();
        assert_eq!(post.name().unwrap(), "g - help - a post [21]");
        assert_eq!(post.label().unwrap(), "g / help / a post");
        let reply = archive.load(Id::new(22)).unwrap().unwrap();
        assert_eq!(reply.label().unwrap(), "g / reply");
    }

    fn attached(id: u64, files: &[(u64, &str)]) -> Record<Message> {
        let files: Vec<_> = files
            .iter()
            .map(|(file, url)| {
                format!(r#"{{"id":"{file}","filename":"f{file}.png","size":{file},"url":"{url}"}}"#)
            })
            .collect();
        record(&format!(
            r#"{{"id":"{id}","attachments":[{}]}}"#,
            files.join(",")
        ))
    }

    fn urls(archive: &Archive, channel: u64) -> Vec<(u64, String)> {
        let wanted = archive.wanted(Id::new(channel)).unwrap();
        wanted
            .into_iter()
            .map(|wanted| (wanted.id.get(), wanted.url))
            .collect()
    }

    #[test]
    fn attachments() {
        let mut archive = seeded();
        archive
            .append(
                Id::new(2),
                &[
                    attached(10, &[(100, "https://a/100"), (101, "https://a/101")]),
                    attached(11, &[]),
                    attached(12, &[(102, "https://a/102")]),
                ],
            )
            .unwrap();
        archive
            .append(Id::new(3), &[attached(20, &[(200, "https://a/200")])])
            .unwrap();
        assert_eq!(
            urls(&archive, 2),
            [
                (100, "https://a/100".to_owned()),
                (101, "https://a/101".to_owned()),
                (102, "https://a/102".to_owned()),
            ]
        );
        assert_eq!(archive.kept(Id::new(100)).unwrap(), None);
        archive.keep(Id::new(100), &[7; 32]).unwrap();
        assert_eq!(archive.kept(Id::new(100)).unwrap(), Some([7; 32]));
        assert_eq!(archive.kept(Id::new(404)).unwrap(), None);
        assert_eq!(urls(&archive, 2).len(), 2);

        archive
            .append(
                Id::new(2),
                &[attached(
                    10,
                    &[(100, "https://b/100"), (101, "https://b/101")],
                )],
            )
            .unwrap();
        assert_eq!(archive.kept(Id::new(100)).unwrap(), Some([7; 32]));
        assert_eq!(urls(&archive, 2)[0], (101, "https://b/101".to_owned()));
        assert_eq!(urls(&archive, 3).len(), 1);
    }

    #[test]
    fn backfill() {
        let db = Connection::open_in_memory().unwrap();
        for sql in [SCHEMA, REMOVAL, PREVIEW] {
            db.execute_batch(sql).unwrap();
        }
        db.pragma_update(None, "user_version", 3).unwrap();
        db.execute_batch(
            r#"INSERT INTO channel (id, raw) VALUES (3, '{"id":"3","type":1}');
               INSERT INTO message (channel, id, raw) VALUES
               (3, 1, '{"id":"1","attachments":[{"id":"50","filename":"a.png","size":9,"url":"https://a/50"}]}'),
               (3, 2, '{"id":"2","content":"none"}'),
               (3, 4, '{"id":"4","attachments":[]}');"#,
        )
        .unwrap();
        let archive = Archive::setup(db, None).unwrap();
        assert_eq!(urls(&archive, 3), [(50, "https://a/50".to_owned())]);
    }

    #[test]
    fn forwarded_backfill() {
        let db = Connection::open_in_memory().unwrap();
        for sql in [SCHEMA, REMOVAL, PREVIEW, ATTACHMENT] {
            db.execute_batch(sql).unwrap();
        }
        db.pragma_update(None, "user_version", 4).unwrap();
        db.execute_batch(
            r#"INSERT INTO channel (id, raw) VALUES (3, '{"id":"3","type":1}');
               INSERT INTO message (channel, id, raw) VALUES
               (3, 1, '{"id":"1","message_snapshots":[{"message":{"attachments":[{"id":"50","filename":"a.png","url":"https://a/50"}]}}]}');"#,
        ).unwrap();
        let archive = Archive::setup(db, None).unwrap();
        assert_eq!(urls(&archive, 3), [(50, "https://a/50".to_owned())]);
        archive.keep(Id::new(50), &[7; 32]).unwrap();
        assert_eq!(archive.kept(Id::new(50)).unwrap(), Some([7; 32]));
        assert!(urls(&archive, 3).is_empty());
    }

    #[test]
    fn orphan() {
        let mut archive = seeded();
        assert!(archive.append(Id::new(404), &page([1])).is_err());
        assert_eq!(ids(&archive, 404, 0, None), [0; 0]);
    }

    #[test]
    fn reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("archive.db");
        {
            let mut archive = Archive::open(&path).unwrap();
            archive
                .save_channel(&record(r#"{"id":"3","type":1}"#))
                .unwrap();
            archive.append(Id::new(3), &page(1..=5)).unwrap();
        }
        let archive = Archive::open(&path).unwrap();
        assert_eq!(archive.cursor(Id::new(3)).unwrap(), Id::new(5));
        assert_eq!(ids(&archive, 3, 0, None), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn newer() {
        let db = Connection::open_in_memory().unwrap();
        let next = u32::try_from(MIGRATIONS.len()).unwrap() + 1;
        db.pragma_update(None, "user_version", next).unwrap();
        assert!(matches!(Archive::setup(db, None), Err(Error::Newer)));
    }

    #[test]
    fn migrate() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.execute_batch(REMOVAL).unwrap();
        db.pragma_update(None, "user_version", 2).unwrap();
        db.execute("INSERT INTO channel (id, raw) VALUES (3, '{}')", [])
            .unwrap();
        db.execute(
            "INSERT INTO removal (channel, id, author) VALUES (3, 4, 9)",
            [],
        )
        .unwrap();
        let mut archive = Archive::setup(db, None).unwrap();
        assert_eq!(archive.tally().unwrap().len(), 1);
        assert!(archive.load(Id::new(3)).unwrap().is_some());
        assert_eq!(
            archive
                .enqueue(Id::new(9), Id::new(3), "label", [(Id::new(5), "five")])
                .unwrap(),
            1
        );
    }

    fn authored(id: u64, author: u64, kind: u8) -> Record<Message> {
        record(&format!(
            r#"{{"id":"{id}","type":{kind},"content":"m{id}","author":{{"id":"{author}"}}}}"#
        ))
    }

    fn flat(batches: &[Batch]) -> Vec<(u64, Vec<u64>)> {
        batches
            .iter()
            .map(|batch| {
                let messages = batch.messages.iter().map(|id| id.get()).collect();
                (batch.channel.get(), messages)
            })
            .collect()
    }

    #[test]
    fn removal() {
        let mut archive = seeded();
        let mine = Id::new(9);
        archive
            .append(
                Id::new(2),
                &[
                    authored(10, 9, 0),
                    authored(11, 8, 0),
                    authored(12, 9, 19),
                    authored(13, 9, 3),
                    authored(14, 9, 21),
                    authored(15, 9, 0),
                ],
            )
            .unwrap();
        archive.append(Id::new(3), &[authored(20, 9, 0)]).unwrap();

        assert_eq!(
            archive
                .queue(mine, Id::new(2), Id::new(0), Some(Id::new(15)))
                .unwrap(),
            2
        );
        assert_eq!(
            archive.queue(mine, Id::new(2), Id::new(0), None).unwrap(),
            1
        );
        assert_eq!(
            archive.queue(mine, Id::new(3), Id::new(0), None).unwrap(),
            1
        );
        assert_eq!(
            archive.queue(mine, Id::new(3), Id::new(0), None).unwrap(),
            0
        );
        assert_eq!(
            flat(&archive.pending(mine, None).unwrap()),
            [(2, vec![10, 12, 15]), (3, vec![20])]
        );
        assert_eq!(
            flat(&archive.pending(mine, Some(2)).unwrap()),
            [(2, vec![10, 12])]
        );
        assert_eq!(archive.pending(Id::new(8), None).unwrap(), []);
        assert_eq!(archive.strangers(Id::new(8)).unwrap(), 4);
        assert_eq!(archive.strangers(mine).unwrap(), 0);

        let mut listed = Vec::new();
        archive
            .queued(|channel, message, content| {
                listed.push((channel.get(), message.get(), content.map(str::to_owned)));
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
        assert_eq!(listed[0], (2, 10, Some("m10".into())));
        assert_eq!(listed.len(), 4);

        archive
            .mark(Id::new(2), Id::new(10), State::Deleted, None)
            .unwrap();
        archive
            .mark(Id::new(2), Id::new(12), State::Gone, None)
            .unwrap();
        archive
            .mark(Id::new(2), Id::new(15), State::Failed, Some("nope"))
            .unwrap();
        assert_eq!(
            archive.tally().unwrap(),
            [
                Tally {
                    channel: Id::new(2),
                    pending: 0,
                    deleted: 1,
                    gone: 1,
                    failed: 1
                },
                Tally {
                    channel: Id::new(3),
                    pending: 1,
                    deleted: 0,
                    gone: 0,
                    failed: 0
                },
            ]
        );
        assert_eq!(flat(&archive.pending(mine, None).unwrap()), [(3, vec![20])]);

        assert_eq!(
            archive.queue(mine, Id::new(2), Id::new(0), None).unwrap(),
            1
        );
        assert_eq!(
            flat(&archive.pending(mine, None).unwrap()),
            [(2, vec![15]), (3, vec![20])]
        );
        assert_eq!(archive.discard().unwrap(), 2);
        assert_eq!(archive.pending(mine, None).unwrap(), []);
        assert_eq!(archive.tally().unwrap().len(), 1);
    }

    #[test]
    fn enqueue() {
        let mut archive = seeded();
        let mine = Id::new(9);
        let entries = [(Id::new(70), "seventy"), (Id::new(71), "")];
        assert_eq!(
            archive
                .enqueue(mine, Id::new(50), "Direct Message with ada", entries)
                .unwrap(),
            2
        );
        assert_eq!(
            archive
                .enqueue(mine, Id::new(50), "renamed", entries)
                .unwrap(),
            0
        );
        archive
            .mark(Id::new(50), Id::new(70), State::Failed, Some("why"))
            .unwrap();
        archive
            .mark(Id::new(50), Id::new(71), State::Deleted, None)
            .unwrap();
        assert_eq!(
            archive
                .enqueue(mine, Id::new(50), "renamed", entries)
                .unwrap(),
            1
        );
        assert_eq!(
            flat(&archive.pending(mine, None).unwrap()),
            [(50, vec![70])]
        );
        let mut listed = Vec::new();
        archive
            .queued(|channel, message, content| {
                listed.push((channel.get(), message.get(), content.map(str::to_owned)));
                Ok::<_, rusqlite::Error>(())
            })
            .unwrap();
        assert_eq!(listed, [(50, 70, Some("seventy".into()))]);
        assert_eq!(archive.label(Id::new(50)).unwrap(), "renamed");
        assert_eq!(archive.label(Id::new(3)).unwrap(), "");
        assert_eq!(archive.label(Id::new(404)).unwrap(), "");
        archive
            .save_channel(&record(
                r#"{"id":"2","type":0,"guild_id":"1","name":"general"}"#,
            ))
            .unwrap();
        assert_eq!(archive.label(Id::new(2)).unwrap(), "g / general");
    }
}
