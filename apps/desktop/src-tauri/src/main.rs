#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browse;
mod dates;
mod deletion;
mod export;

use std::{
    env,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result};
use dates::Dates;
use pdce_core::{
    Id,
    archive::{self, Archive, Imported},
    discord::{Client, Token},
    package::Package,
    scope::Scope,
};
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle,
    async_runtime::{Mutex, spawn_blocking},
    ipc::Channel,
};
use tauri_plugin_dialog::DialogExt;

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

#[derive(Default)]
struct Import(Mutex<Weak<AtomicBool>>);

#[tauri::command]
async fn cancel_import(import: tauri::State<'_, Import>) -> Result<(), String> {
    if let Some(stop) = import.0.lock().await.upgrade() {
        stop.store(true, Ordering::Relaxed);
    }
    Ok(())
}

#[tauri::command]
async fn import_package(
    app: AppHandle,
    import: tauri::State<'_, Import>,
    folder: bool,
    owner: Option<Id>,
    progress: Channel<String>,
) -> Result<Option<Imported>, String> {
    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut active = import.0.lock().await;
        if active.upgrade().is_some() {
            return Err("An import is already in progress.".to_owned());
        }
        *active = Arc::downgrade(&stop);
    }
    worker(move || {
        let picker = app
            .dialog()
            .file()
            .set_title("Select a Discord data package");
        let path = if folder {
            picker.blocking_pick_folder()
        } else {
            picker
                .add_filter("Discord data package", &["zip"])
                .blocking_pick_file()
        };
        let Some(path) = path else { return Ok(None) };
        let _ = progress.send("Reading package…".to_owned());
        let mut package = Package::open(&path.into_path()?)?;
        let result = store()?.import_until(&mut package, owner, |done, total, count| {
            let _ = progress.send(format!(
                "{done} of {total} channels · {count} messages checked"
            ));
            !stop.load(Ordering::Relaxed)
        });
        match result {
            Err(archive::Error::Cancelled) => Ok(None),
            report => Ok(Some(report?)),
        }
    })
    .await
}

#[derive(Serialize)]
struct Library {
    entries: Vec<Entry>,
    owner: Option<Id>,
}

#[tauri::command]
async fn library() -> Result<Library, String> {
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
        Ok(Library {
            entries,
            owner: archive.owner()?,
        })
    })
    .await
}

#[tauri::command]
async fn history(
    channel: Id,
    dates: Dates,
    before: Option<Id>,
    search: String,
) -> Result<archive::History, String> {
    worker(move || {
        let (after, end) = dates.range()?;
        let before = end.into_iter().chain(before).min();
        Ok(store()?.history(channel, after, before, &search)?)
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
        .manage(Import::default())
        .manage(browse::Catalog::default())
        .manage(deletion::Deletion::default())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            library,
            history,
            import_package,
            cancel_import,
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
