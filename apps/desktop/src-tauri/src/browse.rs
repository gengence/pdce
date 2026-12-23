use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use pdce_core::{
    Id, PARALLEL,
    discord::Client,
    scope::{self, Scope, Target},
    sync,
};
use serde::{Deserialize, Serialize};
use tauri::{
    State,
    async_runtime::{Mutex, block_on},
    ipc::Channel,
};

use super::{Account, store, worker};

struct Session {
    client: Client,
    targets: Vec<Target>,
}

#[derive(Default)]
pub(super) struct Catalog(Mutex<Option<Session>>);

#[derive(Serialize)]
pub(super) struct Item {
    id: Id,
    label: String,
}

#[derive(Serialize)]
pub(super) struct Listing {
    channels: Vec<Item>,
    hidden: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Selection {
    Manual { account: Account, channels: Vec<Id> },
    Listed(Vec<Id>),
}

#[derive(Serialize)]
pub(super) struct Outcome {
    channels: Vec<Id>,
    failed: Vec<String>,
    messages: usize,
}

#[tauri::command]
pub(super) async fn servers(account: Account) -> Result<Vec<Item>, String> {
    let client = account.required()?;
    let guilds = client.guilds().await.map_err(|error| error.to_string())?;
    let mut items: Vec<_> = guilds
        .into_iter()
        .map(|guild| Item {
            id: guild.id,
            label: guild.name,
        })
        .collect();
    items.sort_by_cached_key(|item| item.label.to_lowercase());
    Ok(items)
}

#[tauri::command]
pub(super) async fn discover(
    catalog: State<'_, Catalog>,
    account: Account,
    guild: Option<Id>,
    threads: bool,
) -> Result<Listing, String> {
    let client = account.required()?;
    if guild.is_none() && client.bot() {
        return Err("Direct message discovery requires a user account.".to_owned());
    }
    let scope = Scope {
        dms: guild.is_none(),
        guilds: guild.into_iter().collect(),
        threads,
        ..Scope::default()
    };
    let resolved = scope::resolve(&client, &scope)
        .await
        .map_err(|error| error.to_string())?;
    let channels = resolved
        .targets
        .iter()
        .map(|target| {
            let mut label = target.channel.data.title();
            if label.is_empty() {
                label = target.id().to_string();
            }
            if let Some(parent) = &target.parent {
                label = format!("{} / {label}", parent.data.title());
            }
            Item {
                id: target.id(),
                label,
            }
        })
        .collect();
    *catalog.0.lock().await = Some(Session {
        client,
        targets: resolved.targets,
    });
    Ok(Listing {
        channels,
        hidden: resolved.hidden,
    })
}

#[tauri::command]
pub(super) async fn forget(catalog: State<'_, Catalog>) -> Result<(), String> {
    catalog.0.lock().await.take();
    Ok(())
}

fn selected(mut targets: Vec<Target>, channels: Vec<Id>) -> Result<Vec<Target>> {
    let ids: HashSet<Id> = channels.into_iter().collect();
    ensure!(!ids.is_empty(), "Select at least one channel.");
    targets.retain(|target| ids.contains(&target.id()));
    ensure!(
        targets.len() == ids.len(),
        "Channel selection changed. Reload the list."
    );
    Ok(targets)
}

#[tauri::command]
pub(super) async fn sync_channels(
    catalog: State<'_, Catalog>,
    selection: Selection,
    full: bool,
    progress: Channel<String>,
) -> Result<Outcome, String> {
    let session = catalog.0.lock().await.take();
    worker(move || {
        let (client, targets) = match selection {
            Selection::Manual { account, channels } => {
                let client = account.required().map_err(anyhow::Error::msg)?;
                let scope = Scope {
                    channels,
                    ..Scope::default()
                };
                let resolved = block_on(scope::resolve(&client, &scope))?;
                (client, resolved.targets)
            }
            Selection::Listed(ids) => {
                let session = session.context("Reload the channel list before syncing.")?;
                (session.client, selected(session.targets, ids)?)
            }
        };
        ensure!(!targets.is_empty(), "No readable channels found.");
        let mut archive = store()?;
        archive.bind(block_on(client.me())?.id)?;
        let reports = block_on(sync::run(
            &client,
            &mut archive,
            &targets,
            full,
            PARALLEL,
            |state| {
                let _ = progress.send(format!(
                    "{} of {} channels · {} messages synced",
                    state.done, state.total, state.messages
                ));
            },
        ))?;
        let mut outcome = Outcome {
            channels: Vec::new(),
            failed: Vec::new(),
            messages: 0,
        };
        for report in reports {
            outcome.messages += report.messages;
            if let Some(error) = report.error {
                outcome.failed.push(format!("{} — {error}", report.channel));
            } else {
                outcome.channels.push(report.channel);
            }
        }
        Ok(outcome)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdce_core::discord::Record;

    fn targets() -> Vec<Target> {
        [1, 2, 3]
            .into_iter()
            .map(|id| {
                let raw = format!(r#"{{"id":"{id}","type":1}}"#);
                Target {
                    guild: None,
                    parent: None,
                    channel: Record::parse(serde_json::from_str(&raw).unwrap()).unwrap(),
                }
            })
            .collect()
    }

    #[test]
    fn subset_only() {
        let found = selected(targets(), vec![Id::new(3), Id::new(3), Id::new(1)]).unwrap();
        assert_eq!(
            found.iter().map(Target::id).collect::<Vec<_>>(),
            [Id::new(1), Id::new(3)]
        );
        assert!(selected(targets(), vec![]).is_err());
        assert!(selected(targets(), vec![Id::new(1), Id::new(4)]).is_err());
    }
}
