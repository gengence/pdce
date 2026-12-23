use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use super::{Error, Pending, post::Post};
use crate::{archive::Archive, media::Store};

pub struct Files<'a> {
    archive: &'a Archive,
    store: Store,
    folder: PathBuf,
    pub missing: usize,
}

impl<'a> Files<'a> {
    pub fn new(archive: &'a Archive, folder: &Path) -> Result<Self, Error> {
        let path = archive
            .home()
            .ok_or_else(|| io::Error::other("archive has no media folder"))?;
        Ok(Self {
            archive,
            store: Store::beside(path),
            folder: folder.to_owned(),
            missing: 0,
        })
    }

    pub(super) fn include(&mut self, post: &mut Post<'_>) -> Result<(), Error> {
        let forwarded = post
            .message_snapshots
            .iter_mut()
            .flat_map(|part| &mut part.message.attachments);
        for file in post.attachments.iter_mut().chain(forwarded) {
            if let Some(id) = file.id
                && let Some(hash) = self.archive.kept(id)?
            {
                file.local = self.copy(&hash, &file.filename)?;
            }
            if file.local.is_none() {
                self.missing += 1;
            }
        }
        Ok(())
    }

    fn copy(&self, hash: &[u8; 32], filename: &str) -> io::Result<Option<String>> {
        let hash = blake3::Hash::from_bytes(*hash);
        let link = format!("media/{hash}.{}", extension(filename));
        let path = self.folder.join(&link);
        if let Some(db) = self.archive.home() {
            super::protect(db, &path)?;
        }
        let source = self.store.path(hash.as_bytes());
        let mut input = match File::open(source) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let folder = self.folder.join("media");
        fs::create_dir_all(&folder)?;
        if folder.is_symlink() || path.is_symlink() {
            return Err(io::Error::other(
                "refusing to export media through a symbolic link",
            ));
        }
        if path.try_exists()? && path.metadata()?.len() == input.metadata()?.len() {
            let mut hasher = blake3::Hasher::new();
            hasher.update_reader(File::open(&path)?)?;
            if hasher.finalize() == hash {
                return Ok(Some(link));
            }
        }
        let (output, pending) = Pending::create(&path)?;
        copy(&mut input, output, hash)?;
        pending.commit()?;
        Ok(Some(link))
    }
}

fn copy(input: &mut File, mut output: File, hash: blake3::Hash) -> io::Result<()> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        hasher.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    if hasher.finalize() != hash {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("archive attachment {hash} failed its integrity check"),
        ));
    }
    Ok(())
}

fn extension(filename: &str) -> String {
    let ext = filename.rsplit_once('.').map_or("", |(_, ext)| ext);
    let ext = ext.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "mp4" | "webm" | "mov" | "mp3"
        | "wav" | "ogg" | "flac" | "m4a" | "txt" | "pdf" | "zip" | "csv" => ext,
        _ => "bin".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Id,
        discord::Record,
        export::{Format, Head, Writer, options},
    };
    use jiff::Timestamp;

    #[test]
    fn names() {
        assert_eq!(extension("../../file.JPG"), "jpg");
        for name in [
            "../../",
            "evil.html",
            "x.svg",
            "script.js",
            "file.png/../test",
            "a.png\"",
        ] {
            assert_eq!(extension(name), "bin");
        }
    }

    #[test]
    fn copied() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = root.join("archive.db");
        let mut archive = Archive::open(&db).unwrap();
        let head = Head {
            exported: Timestamp::UNIX_EPOCH,
            guild: None,
            parent: None,
            channel: r#"{"id":"1","type":1}"#,
        };
        archive
            .save_channel(&Record::parse(serde_json::from_str(head.channel).unwrap()).unwrap())
            .unwrap();
        let raw = r#"{"id":"2","attachments":[{"id":"3","filename":"../../photo.PNG","url":"https://expired.test"},{"id":"4","filename":"other.png"},{"id":"5","filename":"missing","url":"https://missing.test"}]}"#;
        archive
            .append(
                Id::new(1),
                &[Record::parse(serde_json::from_str(raw).unwrap()).unwrap()],
            )
            .unwrap();
        let hash = blake3::hash(b"image");
        let path = Store::beside(&db).path(hash.as_bytes());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"image").unwrap();
        for id in [3, 4] {
            archive.keep(Id::new(id), hash.as_bytes()).unwrap();
        }
        let folder = root.join("exports");
        for format in [Format::Html, Format::Text, Format::Csv] {
            let mut files = Files::new(&archive, &folder).unwrap();
            let options = options(format);
            let mut bytes = Vec::new();
            let mut writer = Writer::new(&mut bytes, &head, &options).unwrap();
            writer.write_with(raw, Some(&mut files)).unwrap();
            assert_eq!(writer.finish().unwrap(), 1);
            let text = String::from_utf8(bytes).unwrap();
            assert_eq!(files.missing, 1);
            assert!(text.contains("https://missing.test"));
            assert!(!text.contains("https://expired.test"));
            assert!(text.contains(&format!("media/{hash}.png")));
            if format == Format::Html {
                assert_eq!(text.matches("<img ").count(), 2);
            }
        }
        assert_eq!(fs::read_dir(folder.join("media")).unwrap().count(), 1);
        assert_eq!(
            fs::read(folder.join(format!("media/{hash}.png"))).unwrap(),
            b"image"
        );
        let mut files = Files::new(&archive, &folder).unwrap();
        let saved = folder.join(format!("media/{hash}.png"));
        fs::write(&saved, b"wrong").unwrap();
        files
            .include(&mut serde_json::from_str(raw).unwrap())
            .unwrap();
        assert_eq!(fs::read(&saved).unwrap(), b"image");
        fs::remove_file(saved).unwrap();
        fs::write(&path, b"wrong").unwrap();
        assert!(
            files
                .include(&mut serde_json::from_str(raw).unwrap())
                .is_err()
        );
        assert_eq!(fs::read_dir(folder.join("media")).unwrap().count(), 0);
        let mut files = Files::new(&archive, &folder).unwrap();
        fs::remove_file(path).unwrap();
        files
            .include(&mut serde_json::from_str(raw).unwrap())
            .unwrap();
        assert_eq!(files.missing, 3);
    }
}
