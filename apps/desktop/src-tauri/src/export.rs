use std::{
    fs,
    io::BufWriter,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use jiff::Timestamp;
use pdce_core::{
    Id,
    archive::Archive,
    export::{Files, Format, Head, Options, Pending, Writer},
    media::{self, Store, Web},
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, async_runtime::block_on, ipc::Channel};
use tauri_plugin_dialog::DialogExt;

use super::{Account, Dates, store, worker};

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Media {
    Links,
    Saved,
    Download,
}

#[derive(Deserialize)]
pub(super) struct Request {
    channels: Vec<Id>,
    format: Format,
    media: Media,
    dates: Dates,
    account: Account,
}

#[derive(Serialize)]
pub(super) struct Report {
    folder: PathBuf,
    messages: usize,
    missing: usize,
    warning: Option<String>,
}

#[tauri::command]
pub(super) async fn export_channels(
    app: AppHandle,
    request: Request,
    progress: Channel<String>,
) -> Result<Option<Report>, String> {
    worker(move || {
        let Some(folder) = app
            .dialog()
            .file()
            .set_title("Choose an export destination")
            .blocking_pick_folder()
        else {
            return Ok(None);
        };
        let folder = folder.into_path()?;
        let archive = store()?;
        let report = export(&archive, &folder, request, |text| {
            let _ = progress.send(text);
        })?;
        Ok(Some(report))
    })
    .await
}

fn export(
    archive: &Archive,
    parent: &Path,
    request: Request,
    progress: impl Fn(String),
) -> Result<Report> {
    ensure!(!request.channels.is_empty(), "Select at least one channel.");
    let format = request.format;
    ensure!(
        format != Format::Json || request.media == Media::Links,
        "JSON keeps original attachment URLs."
    );
    let (after, before) = request.dates.range()?;
    let options = Options {
        format,
        zone: request.dates.zone(),
        names: archive.names()?,
    };
    let exported = Timestamp::now();
    let folder = parent.join(format!("pdce-{}", exported.strftime("%Y%m%d-%H%M%S-%3f")));
    if let Some(db) = archive.home() {
        pdce_core::export::protect(db, &folder)?;
    }
    fs::create_dir(&folder)?;
    let mut warning = None;
    if request.media == Media::Download {
        progress("Checking attachments…".to_owned());
        let client = request.account.connect()?;
        if let Some(client) = &client
            && archive.owner()?.is_some()
        {
            archive.check(block_on(client.me())?.id)?;
        }
        let web = Web::new(client.as_ref())?;
        let store = Store::beside(
            archive
                .home()
                .context("The archive has no folder for attachments.")?,
        );
        let outcome = block_on(media::run(
            &web,
            archive,
            &store,
            &request.channels,
            media::Options {
                after,
                before,
                ..media::Options::default()
            },
            |summary| {
                let done = summary.checked();
                if done % 10 == 0 {
                    progress(format!(
                        "Checked {done} attachments · {} saved",
                        summary.saved
                    ));
                }
            },
        ))?;
        warning = outcome.error.map(|error| error.to_string());
        if outcome.summary.expired > 0 && client.is_none() && warning.is_none() {
            warning = Some("Provide a token to refresh expired links.".to_owned());
        }
    }
    let mut media = (request.media != Media::Links)
        .then(|| Files::new(archive, &folder))
        .transpose()?;
    let mut messages = 0;
    for (index, &id) in request.channels.iter().enumerate() {
        let stored = archive
            .load(id)?
            .context("A selected channel is missing from the archive.")?;
        progress(format!(
            "Exporting {} of {}",
            index + 1,
            request.channels.len()
        ));
        let head = Head::stored(exported, &stored);
        let path = folder.join(format!("{}.{}", stored.name()?, format.extension()));
        let (file, pending) =
            Pending::create(&path).with_context(|| format!("Cannot create {}", path.display()))?;
        messages += Writer::new(BufWriter::new(file), &head, &options)?.write_archive(
            archive,
            id,
            after,
            before,
            media.as_mut(),
        )?;
        pending.commit()?;
    }
    Ok(Report {
        folder,
        messages,
        missing: media.map_or(0, |files| files.missing),
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdce_core::discord::Record;

    #[test]
    fn range_limits_attachments() {
        block_on(worker(|| {
            let dir = tempfile::tempdir()?;
            let root = dir.path();
            let mut archive = Archive::open(&root.join("archive.db"))?;
            let channel = r#"{"id":"1","type":1,"name":"Example"}"#;
            archive.save_channel(&Record::parse(serde_json::from_str(channel)?)?)?;
            let request = Request {
                channels: vec![Id::new(1)],
                format: Format::Html,
                media: Media::Download,
                dates: Dates { from: Some("2024-03-10".to_owned()), through: Some("2024-03-10".to_owned()), utc: true },
                account: Account { token: "test".to_owned(), bot: true },
            };
            let (after, before) = request.dates.range()?;
            let end = before.unwrap().get();
            let mut page = Vec::new();
            for id in [after.get(), after.get()+1, end-1, end] {
                let mut message = serde_json::json!({"id":id.to_string(), "content": "included"});
                if id == after.get() || id == end {
                    message["content"] = serde_json::json!("excluded");
                    message["attachments"] = serde_json::json!([{"id":id.to_string(),"url":"https://other.test/excluded"}]);
                }
                page.push(Record::parse(serde_json::value::to_raw_value(&message)?)?);
            }
            archive.append(Id::new(1), &page)?;
            let expected = archive.count_messages(Id::new(1), after, before)?;
            let report = export(&archive, root, request, |_| {})?;
            assert_eq!(expected, 2);
            assert_eq!(report.messages, expected);
            assert_eq!(report.missing, 0);
            assert!(report.warning.is_none());
            let page = fs::read_to_string(report.folder.join("Example [1].html"))?;
            assert!(!page.contains("excluded"));
            assert!(!report.folder.join("media").exists());
            Ok(())
        })).unwrap();
    }

    #[test]
    fn offline_package() -> Result<()> {
        use pdce_core::package::Package;
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let folder = root.join("Messages/c2");
        fs::create_dir_all(&folder)?;
        fs::create_dir(root.join("Account"))?;
        fs::write(
            root.join("Account/user.json"),
            r#"{"id":"9","username":"Ada"}"#,
        )?;
        fs::write(
            folder.join("channel.json"),
            r#"{"id":"2","type":"DM","name":"Example"}"#,
        )?;
        fs::write(
            folder.join("messages.json"),
            r#"[{"ID":"3","Contents":"Hello","Attachments":"https://example.org/photo.png"}]"#,
        )?;
        let mut package = Package::open(root)?;
        let archive = Archive::open(&root.join("archive.db"))?;
        let imported = archive.import(&mut package, None, |_, _| {})?;
        let history = archive.history(Id::new(2), Id::new(0), None, "hello")?;
        assert_eq!(history.items[0].author, "Ada");
        assert_eq!(history.items[0].files, ["photo.png"]);
        let request = Request {
            channels: imported.channels.clone(),
            format: Format::Json,
            media: Media::Links,
            dates: Dates::default(),
            account: Account {
                token: String::new(),
                bot: false,
            },
        };
        let report = export(&archive, root, request, |_| {})?;
        let path = fs::read_dir(report.folder)?.next().unwrap()?.path();
        let data: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
        assert_eq!(data["messages"][0]["content"], "Hello");
        let review = archive.review(
            imported.author,
            &imported.channels,
            Id::new(0),
            None,
            None,
            false,
        )?;
        assert_eq!(review.total(), 1);
        assert_eq!(review.page(0, 1)?[0].message, Id::new(3));
        Ok(())
    }

    #[test]
    fn exports_in_worker() {
        block_on(worker(|| {
            let dir = tempfile::tempdir()?;
            let root = dir.path();
            let mut archive = Archive::open(&root.join("archive.db"))?;
            let channel = r#"{"id":"1","type":1,"name":"Example"}"#;
            archive.save_channel(&Record::parse(serde_json::from_str(channel)?)?)?;
            let raw = r#"{"id":"2","content":"**hello**","attachments":[{"id":"3","filename":"picture.png","url":"https://other.test/private"}]}"#;
            archive.append(Id::new(1), &[Record::parse(serde_json::from_str(raw)?)?])?;
            let request = Request {
                channels: vec![Id::new(1)],
                format: Format::Html,
                media: Media::Download,
                dates: Dates { utc: true, ..Dates::default() },
                account: Account { token: "test".to_owned(), bot: true },
            };
            let report = export(&archive, root, request, |_| {})?;
            assert_eq!(report.messages, 1);
            assert_eq!(report.missing, 1);
            assert!(report.warning.unwrap().contains("Discord HTTPS"));
            let page = fs::read_to_string(report.folder.join("Example [1].html"))?;
            assert!(page.contains("<strong>hello</strong>"));
            assert!(page.contains("https://other.test/private"));
            Ok(())
        })).unwrap();
    }
}
