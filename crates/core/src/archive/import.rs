use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};

use super::{Archive, Error, Id, Scope};
use crate::package::{Entry, Listing, Package};

#[derive(Serialize)]
pub struct Imported {
    pub channels: Vec<Id>,
    pub messages: usize,
    pub existing: usize,
    pub author: Id,
}

pub struct Plan {
    pub id: i64,
    pub messages: usize,
    pub channels: usize,
}

fn valid(id: Id) -> Result<Id, Error> {
    if id.get() == 0 || id >= Id::MAX {
        return Err(crate::package::Error::Row {
            name: id.to_string(),
        }
        .into());
    }
    Ok(id)
}

fn attachment(link: &str) -> Value {
    let mut file = json!({"url": link, "filename": "attachment"});
    if let Ok(url) = reqwest::Url::parse(link)
        && let Some(parts) = url.path_segments()
    {
        let parts = parts.collect::<Vec<_>>();
        if let Some(name) = parts.last() {
            file["filename"] = json!(name);
        }
        if let ["attachments", _, id, _] = parts[..]
            && let Ok(id) = id.parse::<Id>()
            && valid(id).is_ok()
            && matches!(
                url.host_str(),
                Some("cdn.discordapp.com" | "media.discordapp.net")
            )
        {
            file["id"] = json!(id);
        }
    }
    file
}

impl Archive {
    pub fn plan(
        &self,
        author: Id,
        scope: &Scope,
        after: Id,
        before: Option<Id>,
        package: Option<&mut Package>,
    ) -> Result<Plan, Error> {
        let _lock = self.lock()?;
        let tx = self.db.unchecked_transaction()?;
        self.bind(valid(author)?)?;
        let id = tx
            .prepare("INSERT INTO plan (author) VALUES (?1)")?
            .insert([author])?;
        let mut plan = Plan {
            id,
            messages: 0,
            channels: 0,
        };
        let mut add = |count| {
            plan.messages += count;
            plan.channels += usize::from(count > 0);
        };
        if let Some(package) = package {
            if package.user().is_some_and(|id| id != author) {
                return Err(Error::PackageOwner);
            }
            for listing in package.channels().to_vec() {
                if !listing.matches(scope) {
                    continue;
                }
                let channel = valid(listing.id)?;
                let mut entries = Vec::with_capacity(512);
                let mut count = 0;
                let mut flush = |entries: &mut Vec<Entry>| -> Result<(), Error> {
                    count += self.enqueue_in(
                        id,
                        author,
                        channel,
                        &listing.label,
                        entries
                            .iter()
                            .map(|entry| (entry.id, entry.content.as_str())),
                    )?;
                    entries.clear();
                    Ok(())
                };
                package.visit(&listing, |entry| {
                    valid(entry.id)?;
                    if entry.id > after && before.is_none_or(|end| entry.id < end) {
                        entries.push(entry);
                        if entries.len() >= 512 {
                            flush(&mut entries)?;
                        }
                    }
                    Ok::<_, Error>(())
                })?;
                flush(&mut entries)?;
                add(count);
            }
        } else {
            for channel in self.select(scope)? {
                add(self.queue_in(id, author, channel, after, before)?);
            }
        }
        if plan.messages > 0 {
            tx.commit()?;
        }
        Ok(plan)
    }

    pub fn import(
        &self,
        package: &mut Package,
        account: Option<Id>,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Imported, Error> {
        let mut last = 0;
        self.import_until(package, account, |done, total, _| {
            if done > last {
                last = done;
                progress(done, total);
            }
            true
        })
    }

    pub fn import_until(
        &self,
        package: &mut Package,
        account: Option<Id>,
        mut progress: impl FnMut(usize, usize, usize) -> bool,
    ) -> Result<Imported, Error> {
        let author = valid(package.user().or(account).ok_or(Error::MissingOwner)?)?;
        if account.is_some_and(|id| id != author) {
            return Err(Error::PackageOwner);
        }
        let tx = self.db.unchecked_transaction()?;
        self.bind(author)?;
        let mut report = Imported {
            author,
            channels: Vec::new(),
            messages: 0,
            existing: 0,
        };
        let username = package
            .username
            .clone()
            .unwrap_or_else(|| author.to_string());
        let channels = package.channels().to_vec();
        for (index, listing) in channels.iter().enumerate() {
            self.import_channel(listing)?;
            package.visit(listing, |entry| {
                let checked = report.messages + report.existing;
                if checked.is_multiple_of(5000) && !progress(index, channels.len(), checked) {
                    return Err(Error::Cancelled);
                }
                if self.import_message(listing.id, author, &username, &entry)? {
                    report.messages += 1;
                } else {
                    report.existing += 1;
                }
                Ok(())
            })?;
            report.channels.push(listing.id);
            if !progress(index + 1, channels.len(), report.messages + report.existing) {
                return Err(Error::Cancelled);
            }
        }
        tx.commit()?;
        Ok(report)
    }

    fn import_channel(&self, listing: &Listing) -> Result<(), Error> {
        if let Some(id) = listing.guild {
            let guild = json!({"id":valid(id)?, "name":listing.server.clone().unwrap_or_else(|| id.to_string())});
            self.db.execute(
                "INSERT INTO guild (id, raw) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                params![id, guild.to_string()],
            )?;
        }
        let name = listing
            .server
            .as_ref()
            .and_then(|server| listing.label.strip_prefix(&format!("{server} / ")))
            .unwrap_or(&listing.label);
        let channel = json!({
            "id": valid(listing.id)?, "name":name, "guild_id": listing.guild,
            "type":listing.kind.unwrap_or(255), "parent_id":listing.parent, "pdce_source":"package"
        });
        self.db.execute(
            "INSERT INTO channel (id, guild, raw) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
            params![listing.id, listing.guild, channel.to_string()],
        )?;
        Ok(())
    }

    fn import_message(
        &self,
        channel: Id,
        author: Id,
        username: &str,
        entry: &Entry,
    ) -> Result<bool, Error> {
        let files: Vec<_> = entry
            .attachments
            .split_whitespace()
            .map(attachment)
            .collect();
        let raw = json!({
            "id": valid(entry.id)?, "channel_id": channel, "author":{"id":author, "username":username},
            "timestamp":entry.timestamp, "content":entry.content, "attachments":files, "pdce_source":"package"
        });
        let count = self.db.prepare_cached(
            "INSERT INTO message (channel, id, author, raw) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING"
        )?.execute(params![channel, entry.id, author, raw.to_string()])?;
        if count == 0 {
            return Ok(false);
        }
        for file in &files {
            if let Some(id) = file["id"].as_str() {
                self.db.prepare_cached(
                    "INSERT INTO attachment (id, channel, message, name, size) VALUES (?1, ?2, ?3, ?4, 0) ON CONFLICT DO NOTHING"
                )?.execute(params![id, channel, entry.id, file["filename"].as_str().unwrap_or_default()])?;
            }
        }
        Ok(true)
    }
}
