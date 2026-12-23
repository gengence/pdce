use std::{fs, process::Command};

use anyhow::Result;
use pdce_core::{Id, archive::Archive, discord::Record, media::Store};

#[test]
fn offline_export() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let db = root.join("archive.db");
    let mut archive = Archive::open(&db)?;
    let channel = r#"{"id":"1","type":1,"name":"Example"}"#;
    archive.save_channel(&Record::parse(serde_json::from_str(channel)?)?)?;
    let raw = r#"{"id":"2","content":"hello","attachments":[{"id":"3","filename":"file.png","url":"https://example.test/file.png"}]}"#;
    archive.append(Id::new(1), &[Record::parse(serde_json::from_str(raw)?)?])?;
    let hash = [1; 32];
    archive.keep(Id::new(3), &hash)?;
    drop(archive);

    let mut command = Command::new(env!("CARGO_BIN_EXE_pdce"));
    command
        .current_dir(root)
        .env_remove("PDCE_TOKEN")
        .env("PDCE_DB", &db)
        .args(["export", "1", "--offline"]);
    let output = command.output()?;
    assert!(output.status.success(), "{output:?}");
    let json: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(json["messages"][0]["content"], "hello");

    let path = root.join("channel.html");
    command.args(["-f", "html", "-o", "channel.html"]);
    let output = command.output()?;
    assert!(output.status.success(), "{output:?}");
    let original = fs::read_to_string(&path)?;
    assert!(original.contains("hello"));

    let file = Store::beside(&db).path(&hash);
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, "corrupt")?;
    let output = command.arg("--media").output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)?.contains("integrity check"));
    assert_eq!(fs::read_to_string(path)?, original);
    for folder in [root.to_owned(), root.join("media")] {
        for entry in fs::read_dir(folder)? {
            assert!(!entry?.file_name().to_string_lossy().ends_with(".part"));
        }
    }
    Ok(())
}

#[test]
fn rejects_archive_destinations_and_reports_missing_channels() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let db = root.join("archive.db");
    let archive = Archive::open(&db)?;
    archive.save_channel(&Record::parse(serde_json::from_str(
        r#"{"id":"1","type":1}"#,
    )?)?)?;
    fs::create_dir(root.join("archive.media"))?;
    fs::hard_link(&db, root.join("alias"))?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_pdce"));
    command
        .current_dir(root)
        .env_remove("PDCE_TOKEN")
        .env("PDCE_DB", &db)
        .args(["export", "--offline", "1"]);
    for name in [
        "./archive.db",
        "archive.db-wal",
        "archive.db-shm",
        "archive.db-journal",
        "archive.media/file",
        "alias",
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_pdce"))
            .current_dir(root)
            .env_remove("PDCE_TOKEN")
            .env("PDCE_DB", &db)
            .args(["export", "--offline", "1", "-o", name])
            .output()?;
        assert!(!result.status.success(), "{result:?}");
        assert!(String::from_utf8(result.stderr)?.contains("archive storage"));
    }
    let result = command.args(["999", "-o", "out"]).output()?;
    assert!(!result.status.success());
    assert_eq!(fs::read_dir(root.join("out"))?.count(), 1);
    assert!(Archive::open(&db)?.load(Id::new(1))?.is_some());
    Ok(())
}
