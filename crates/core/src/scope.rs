use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    sync::Arc,
};

use futures_util::{StreamExt, TryStreamExt, stream};

use crate::{
    Id, PARALLEL,
    discord::{Channel, Client, Error, Guild, Member, Record, permission},
    export::Names,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub channels: Vec<Id>,
    pub guilds: Vec<Id>,
    pub dms: bool,
    pub all: bool,
    pub threads: bool,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            channels: Vec::new(),
            guilds: Vec::new(),
            dms: false,
            all: false,
            threads: true,
        }
    }
}

impl Scope {
    #[must_use]
    pub fn single(&self) -> Option<Id> {
        match self.channels[..] {
            [channel] if self.guilds.is_empty() && !self.dms && !self.all => Some(channel),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Target {
    pub guild: Option<Arc<Record<Guild>>>,
    pub parent: Option<Arc<Record<Channel>>>,
    pub channel: Record<Channel>,
}

impl Target {
    #[must_use]
    pub fn id(&self) -> Id {
        self.channel.data.id
    }
}

#[derive(Clone, Debug, Default)]
pub struct Resolved {
    pub targets: Vec<Target>,
    pub hidden: usize,
    pub names: Names,
}

pub async fn resolve(client: &Client, scope: &Scope) -> Result<Resolved, Error> {
    let mut resolved = Resolved::default();
    let mut guilds: HashMap<Id, Arc<Record<Guild>>> = HashMap::new();

    for id in &scope.channels {
        let channel = client.channel(*id).await?;
        let guild = match channel.data.guild_id {
            Some(id) => Some(if let Some(guild) = guilds.get(&id) {
                guild.clone()
            } else {
                let guild = Arc::new(client.guild(id).await?);
                resolved.names.guild(&guild.data);
                match client.channels(id).await {
                    Ok(channels) => {
                        for channel in &channels {
                            resolved.names.channel(&channel.data);
                        }
                    }
                    Err(Error::Api { .. }) => {}
                    Err(error) => return Err(error),
                }
                guilds.insert(id, guild.clone());
                guild
            }),
            None => None,
        };
        if channel.data.container() {
            let parent = Arc::new(channel);
            let mut threads = client.threads(parent.data.id).await?;
            if client.bot()
                && let Some(guild) = &guild
            {
                let active = client.active(guild.data.id).await?;
                threads.extend(
                    active
                        .into_iter()
                        .filter(|thread| thread.data.parent_id == Some(parent.data.id)),
                );
            }
            resolved
                .targets
                .extend(threads.into_iter().map(|channel| Target {
                    guild: guild.clone(),
                    parent: Some(parent.clone()),
                    channel,
                }));
            continue;
        }
        let parent = match channel.data.parent_id {
            Some(id) if channel.data.thread() => client.channel(id).await.ok().map(Arc::new),
            _ => None,
        };
        resolved.targets.push(Target {
            guild,
            parent,
            channel,
        });
    }

    let mut ids = scope.guilds.clone();
    if scope.all {
        ids.extend(client.guilds().await?.into_iter().map(|guild| guild.id));
    }
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(*id));
    if !ids.is_empty() {
        let me = client.me().await?.id;
        let expanded: Vec<_> = stream::iter(ids)
            .map(|id| expand(client, me, id, scope.threads))
            .buffered(PARALLEL)
            .try_collect()
            .await?;
        for expanded in expanded {
            resolved.targets.extend(expanded.targets);
            resolved.hidden += expanded.hidden;
            resolved.names.merge(expanded.names);
        }
    }

    if scope.dms || (scope.all && !client.bot()) {
        let mut channels = client.dms().await?;
        channels.sort_by_key(|channel| Reverse(channel.data.last_message_id));
        resolved
            .targets
            .extend(channels.into_iter().map(|channel| Target {
                guild: None,
                parent: None,
                channel,
            }));
    }

    let mut seen = HashSet::new();
    resolved.targets.retain(|target| seen.insert(target.id()));
    for target in &resolved.targets {
        if target.guild.is_some() {
            resolved.names.channel(&target.channel.data);
        }
    }
    Ok(resolved)
}

async fn expand(client: &Client, me: Id, id: Id, threads: bool) -> Result<Resolved, Error> {
    let guild = Arc::new(client.guild(id).await?);
    let channels = client.channels(id).await?;
    let mut names = Names::default();
    names.guild(&guild.data);
    for channel in &channels {
        names.channel(&channel.data);
    }
    let member = match client.member(id).await {
        Ok(member) => Some(member),
        Err(Error::Api { .. }) => None,
        Err(error) => return Err(error),
    };
    let (mut channels, hidden) = visible(&guild.data, me, member.as_ref(), channels);
    channels.sort_by_key(|channel| (channel.data.position, channel.data.id));
    let channels: Vec<_> = channels.into_iter().map(Arc::new).collect();

    let mut found = Vec::new();
    if threads {
        let parents: HashMap<Id, &Arc<Record<Channel>>> = channels
            .iter()
            .filter(|channel| channel.data.threaded())
            .map(|channel| (channel.data.id, channel))
            .collect();
        let mut listed: Vec<Record<Channel>> = stream::iter(parents.keys().copied())
            .map(|parent| client.threads(parent))
            .buffer_unordered(PARALLEL)
            .try_concat()
            .await?;
        if client.bot() {
            listed.extend(client.active(id).await?);
        }
        listed.sort_by_key(|thread| thread.data.id);
        for thread in listed {
            let Some(parent) = thread.data.parent_id.and_then(|id| parents.get(&id)) else {
                continue;
            };
            found.push(Target {
                guild: Some(guild.clone()),
                parent: Some(Arc::clone(parent)),
                channel: thread,
            });
        }
    }

    let mut targets: Vec<Target> = channels
        .iter()
        .filter(|channel| channel.data.textual())
        .map(|channel| Target {
            guild: Some(guild.clone()),
            parent: None,
            channel: Record::clone(channel),
        })
        .collect();
    targets.extend(found);
    Ok(Resolved {
        targets,
        hidden,
        names,
    })
}

fn visible(
    guild: &Guild,
    me: Id,
    member: Option<&Member>,
    channels: Vec<Record<Channel>>,
) -> (Vec<Record<Channel>>, usize) {
    let mut hidden = 0;
    let channels = channels
        .into_iter()
        .filter(|channel| channel.data.textual() || channel.data.container())
        .filter(|channel| {
            let open = member.is_none_or(|member| {
                let overwrites = &channel.data.permission_overwrites;
                permission::readable(guild, me, &member.roles, overwrites)
            });
            hidden += usize::from(!open);
            open
        })
        .collect();
    (channels, hidden)
}

#[cfg(test)]
mod tests {
    use serde_json::value::RawValue;

    use super::*;

    #[test]
    fn single() {
        let one = Scope {
            channels: vec![Id::new(1)],
            ..Scope::default()
        };
        assert_eq!(one.single(), Some(Id::new(1)));
        let two = Scope {
            channels: vec![Id::new(1), Id::new(2)],
            ..Scope::default()
        };
        assert_eq!(two.single(), None);
        let mixed = Scope {
            channels: vec![Id::new(1)],
            dms: true,
            ..Scope::default()
        };
        assert_eq!(mixed.single(), None);
        assert_eq!(Scope::default().single(), None);
        assert!(Scope::default().threads);
    }

    #[test]
    fn hides() {
        let guild: Guild = serde_json::from_str(
            r#"{"id":"1","name":"g","owner_id":"7","roles":[{"id":"1","permissions":"66560"},{"id":"2","permissions":"0"}]}"#,
        )
        .unwrap();
        let channel = |id: u64, kind: u8, overwrites: &str| -> Record<Channel> {
            let text =
                format!(r#"{{"id":"{id}","type":{kind},"permission_overwrites":[{overwrites}]}}"#);
            Record::parse(RawValue::from_string(text).unwrap()).unwrap()
        };
        let secret = r#"{"id":"1","type":0,"allow":"0","deny":"1024"}"#;
        let staff = r#"{"id":"1","type":0,"allow":"0","deny":"1024"},{"id":"2","type":0,"allow":"1024","deny":"0"}"#;
        let channels = || {
            vec![
                channel(10, 0, ""),
                channel(11, 0, secret),
                channel(12, 4, secret),
                channel(13, 15, secret),
                channel(14, 0, staff),
                channel(15, 15, ""),
            ]
        };
        let ids = |channels: Vec<Record<Channel>>| -> Vec<u64> {
            channels
                .iter()
                .map(|channel| channel.data.id.get())
                .collect()
        };

        let plain = Member::default();
        let (open, hidden) = visible(&guild, Id::new(50), Some(&plain), channels());
        assert_eq!(ids(open), [10, 15]);
        assert_eq!(hidden, 3);

        let staffer = Member {
            roles: vec![Id::new(2)],
        };
        let (open, hidden) = visible(&guild, Id::new(50), Some(&staffer), channels());
        assert_eq!(ids(open), [10, 14, 15]);
        assert_eq!(hidden, 2);

        let (open, hidden) = visible(&guild, Id::new(7), Some(&plain), channels());
        assert_eq!(ids(open), [10, 11, 13, 14, 15]);
        assert_eq!(hidden, 0);

        let (open, hidden) = visible(&guild, Id::new(50), None, channels());
        assert_eq!(ids(open).len(), 5);
        assert_eq!(hidden, 0);
    }
}
