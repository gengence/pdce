use std::{fs, path::Path, process::Command};

use anyhow::Result;
use pdce_core::{Id, archive::Archive, discord::Record};
use serde_json::{Value, json};

fn fixture(root: &Path) -> Result<()> {
    fs::create_dir_all(root.join("Account"))?;
    fs::write(
        root.join("Account/user.json"),
        r#"{"id":"9","username":"Ada"}"#,
    )?;
    for (channel, kind) in [(10, "GUILD_TEXT"), (20, "PUBLIC_THREAD"), (30, "DM")] {
        let folder = root.join(format!("Messages/c{channel}"));
        fs::create_dir_all(&folder)?;
        let mut data = json!({"id":channel,"type":kind,"name":kind});
        if channel != 30 {
            data["guild"] = json!({"id":"7","name":"Server"});
        }
        fs::write(folder.join("channel.json"), data.to_string())?;
        if channel == 30 {
            fs::write(
                folder.join("messages.csv"),
                "ID,Timestamp,Contents,Attachments\n31,2019-01-01,private,https://example.test/private.txt\n",
            )?;
        } else {
            let rows = json!([{"ID":channel+1, "Contents":"=1+2", "Timestamp":"2024-03-03 12:01:00", "Attachments":format!("https://cdn.discordapp.com/attachments/{channel}/99/file.txt")}]);
            fs::write(folder.join("messages.json"), rows.to_string())?;
        }
    }
    Ok(())
}

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pdce"));
    command
        .current_dir(root)
        .env_remove("PDCE_TOKEN")
        .env("PDCE_DB", root.join("archive.db"));
    command
}

#[test]
fn import_export_and_review() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root)?;
    let db = root.join("archive.db");
    for _ in 0..2 {
        let import = cli(root).args(["import", "."]).output()?;
        assert!(import.status.success(), "{import:?}");
    }
    for format in ["json", "text", "csv", "html"] {
        let export = cli(root)
            .args(["export", "--offline", "10", "-f", format])
            .output()?;
        assert!(export.status.success(), "{export:?}");
        let text = String::from_utf8(export.stdout)?;
        assert!(text.contains("file.txt"));
        if format == "json" {
            let data: Value = serde_json::from_str(&text)?;
            assert_eq!(data["messages"][0]["timestamp"], "2024-03-03 12:01:00");
            assert_eq!(data["messages"][0]["attachments"][0]["id"], "99");
            assert_eq!(data["messages"][0]["author"]["id"], "9");
        }
        if format == "csv" {
            assert!(text.contains("'=1+2"));
        }
    }
    let mut archive = Archive::open(&db)?;
    let channel = Id::new(10);
    assert_eq!(archive.owner()?, Some(Id::new(9)));
    assert_eq!(archive.messages(channel)?, 1);
    assert_eq!(archive.cursor(channel)?, Id::new(0));
    let history = archive.history(channel, Id::new(0), None, "")?;
    assert_eq!(history.items[0].files, ["file.txt"]);
    let raw = r#"{"id":"11","author":{"id":"9"},"content":"live revision"}"#;
    archive.append(channel, &[Record::parse(serde_json::from_str(raw)?)?])?;
    drop(archive);
    let import = cli(root).args(["import", "."]).output()?;
    assert!(import.status.success(), "{import:?}");
    let archive = Archive::open(&db)?;
    assert_eq!(archive.cursor(channel)?, Id::new(11));
    let review = archive.review(
        Id::new(9),
        &[channel, Id::new(20), Id::new(30)],
        Id::new(0),
        None,
        None,
        false,
    )?;
    assert_eq!(review.total(), 3);
    let page = review.page(0, 10)?;
    assert_eq!(page[0].content, "live revision");
    assert_eq!(page[1].files, ["file.txt"]);
    assert_eq!(page[2].files, ["private.txt"]);
    assert_eq!(Archive::open(&db)?.tally()?.len(), 0);
    fs::write(root.join("Account/user.json"), r#"{"id":"8"}"#)?;
    assert!(!cli(root).args(["import", "."]).output()?.status.success());
    assert!(Archive::open(&db)?.bind(Id::new(8)).is_err());
    Ok(())
}

fn assert_rollback(root: &Path) -> Result<()> {
    for args in [
        &["import", "."][..],
        &["delete", "plan", "--package", ".", "--all"],
    ] {
        assert!(!cli(root).args(args).output()?.status.success());
        let archive = Archive::open(&root.join("archive.db"))?;
        assert_eq!(archive.tally()?.len(), 0);
        assert!(archive.load(Id::new(10))?.is_none());
        assert_eq!(archive.owner()?, None);
    }
    Ok(())
}

#[test]
fn atomic_plans_and_imports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root)?;
    fs::write(root.join("Messages/c20/messages.json"), "broken")?;
    assert_rollback(root)
}

#[test]
fn truncated_csv_rolls_back_and_can_be_retried() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root)?;
    let path = root.join("Messages/c30/messages.csv");
    let csv = fs::read_to_string(&path)?;
    for row in ["32", "32,2019-01-02", "32,2019-01-02,partial"] {
        fs::write(&path, format!("{csv}{row}"))?;
        assert_rollback(root)?;
    }
    fs::write(&path, "ID\n32\n")?;
    assert_rollback(root)?;

    fs::write(
        &path,
        format!("{csv}32,2019-01-02,restored,\n33,2019-01-03,,https://example.test/photo.png\n"),
    )?;
    let import = cli(root).args(["import", "."]).output()?;
    assert!(import.status.success(), "{import:?}");
    let archive = Archive::open(&root.join("archive.db"))?;
    let history = archive.history(Id::new(30), Id::new(0), None, "")?;
    assert_eq!(history.items.len(), 3);
    assert_eq!(history.items[0].files, ["photo.png"]);
    assert_eq!(history.items[1].content, "restored");
    Ok(())
}

#[test]
fn isolated_plans() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fixture(root)?;
    for scope in [&["--guild", "7", "--no-threads"][..], &["--dms"]] {
        let plan = cli(root)
            .args(["delete", "plan", "--package", "."])
            .args(scope)
            .output()?;
        assert!(plan.status.success(), "{plan:?}");
    }
    let archive = Archive::open(&root.join("archive.db"))?;
    let author = Id::new(9);
    assert_eq!(archive.tally()?.len(), 2);
    assert_eq!(archive.planned(author, 1, None)?[0].messages, [Id::new(11)]);
    assert_eq!(archive.planned(author, 2, None)?[0].messages, [Id::new(31)]);
    let list = cli(root)
        .args(["delete", "show", "--plan", "2", "--list"])
        .output()?;
    assert!(String::from_utf8(list.stdout)?.starts_with("2\t30\t31\t"));
    let lock = archive.lock()?;
    assert!(
        !cli(root)
            .args(["delete", "clear", "--plan", "2"])
            .output()?
            .status
            .success()
    );
    drop(lock);
    assert!(
        cli(root)
            .args(["delete", "clear", "--plan", "2"])
            .output()?
            .status
            .success()
    );
    assert_eq!(archive.tally()?.len(), 1);
    assert_eq!(archive.planned(author, 2, None)?.len(), 0);
    assert_eq!(archive.planned(author, 1, None)?.len(), 1);
    Ok(())
}
