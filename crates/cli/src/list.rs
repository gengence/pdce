use std::{cmp::Reverse, collections::HashMap, io::Write};

use anyhow::Result;
use pdce_core::{
    Id,
    discord::{Channel, Client},
};

use crate::output::stdout;

pub async fn guilds(client: &Client) -> Result<()> {
    let guilds = client.guilds().await?;
    let mut out = stdout();
    for guild in guilds {
        writeln!(out, "{}\t{}", guild.id, guild.name)?;
    }
    out.flush()?;
    Ok(())
}

pub async fn channels(client: &Client, guild: Id) -> Result<()> {
    let channels = client.channels(guild).await?;
    let groups: HashMap<Id, &Channel> = channels
        .iter()
        .map(|channel| &channel.data)
        .filter(|channel| channel.kind == Channel::CATEGORY)
        .map(|channel| (channel.id, channel))
        .collect();
    let mut rows: Vec<_> = channels
        .iter()
        .map(|channel| &channel.data)
        .filter(|channel| channel.kind != Channel::CATEGORY)
        .map(|channel| {
            let group = channel.parent_id.and_then(|id| groups.get(&id));
            (group, channel)
        })
        .collect();
    rows.sort_by_key(|(group, channel)| {
        (
            group.map(|group| (group.position, group.id)),
            channel.position,
            channel.id,
        )
    });
    let mut out = stdout();
    for (group, channel) in rows {
        match group {
            Some(group) => writeln!(
                out,
                "{}\t{} / {}",
                channel.id,
                group.title(),
                channel.title()
            )?,
            None => writeln!(out, "{}\t{}", channel.id, channel.title())?,
        }
    }
    out.flush()?;
    Ok(())
}

pub async fn dms(client: &Client) -> Result<()> {
    let mut channels = client.dms().await?;
    channels.sort_by_key(|channel| Reverse(channel.data.last_message_id));
    let mut out = stdout();
    for channel in channels {
        writeln!(out, "{}\t{}", channel.data.id, channel.data.title())?;
    }
    out.flush()?;
    Ok(())
}
