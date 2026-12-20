#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browse;
mod dates;
mod deletion;
mod export;

use std::{env, path::PathBuf};

use anyhow::{Context, Result};
use dates::Dates;
use pdce_core::{
    Id,
    archive::{self, Archive},
    discord::{Client, Token},
    scope::Scope,
};
use serde::{Deserialize, Serialize};
use tauri::async_runtime::spawn_blocking;

#[derive(Serialize)]
struct Entry {
    id: Id,
    label: String,
    messages: usize,
}

#[derive(Deserialize)]
struct Account {
    token: String,
    bot: bool,
}

impl Account {
    fn required(self) -> Result<Client, String> {
        self.connect()
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "Enter a Discord token or set PDCE_TOKEN.".to_owned())
    }

    fn connect(self) -> Result<Option<Client>> {
        let token = if self.token.trim().is_empty() {
            env::var("PDCE_TOKEN").unwrap_or_default()
        } else {
            self.token
        };
        let token = token.trim().to_owned();
        if token.is_empty() {
            return Ok(None);
        }
        let token = if self.bot {
            Token::Bot(token)
        } else {
            Token::User(token)
        };
        Ok(Some(Client::new(&token)?))
    }
}

fn store() -> Result<Archive> {
    let path = env::var_os("PDCE_DB")
        .map(PathBuf::from)
        .or_else(archive::path)
        .context("Cannot locate the archive. Set PDCE_DB to its path.")?;
    Ok(Archive::open(&path)?)
}

async fn worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T, String> {
    spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:#}"))
}

#[tauri::command]
async fn library() -> Result<Vec<Entry>, String> {
    worker(|| {
        let archive = store()?;
        let scope = Scope {
            all: true,
            ..Scope::default()
        };
        let mut entries = Vec::new();
        for id in archive.select(&scope)? {
            if let Some(stored) = archive.load(id)? {
                let label = stored.label()?;
                entries.push(Entry {
                    id,
                    label: if label.is_empty() {
                        id.to_string()
                    } else {
                        label
                    },
                    messages: archive.messages(id)?,
                });
            }
        }
        Ok(entries)
    })
    .await
}

#[tauri::command]
async fn matching(channels: Vec<Id>, dates: Dates) -> Result<usize, String> {
    worker(move || {
        let (after, before) = dates.range()?;
        let archive = store()?;
        let mut total = 0;
        for id in channels {
            total += archive.count_messages(id, after, before)?;
        }
        Ok(total)
    })
    .await
}

fn main() {
    tauri::Builder::default()
        .manage(browse::Catalog::default())
        .manage(deletion::Deletion::default())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            library,
            matching,
            browse::servers,
            browse::discover,
            browse::forget,
            browse::sync_channels,
            export::export_channels,
            deletion::review,
            deletion::page,
            deletion::cancel_review,
            deletion::delete_messages
        ])
        .run(tauri::generate_context!())
        .expect("failed to run pdce");
}
