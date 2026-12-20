use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use tempfile::{Builder, TempPath};

pub struct Pending {
    part: TempPath,
    path: PathBuf,
}

impl Pending {
    pub fn create(path: &Path) -> io::Result<(File, Self)> {
        let folder = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let (file, part) = Builder::new()
            .prefix(".pdce-")
            .suffix(".part")
            .tempfile_in(folder)?
            .into_parts();
        Ok((
            file,
            Self {
                part,
                path: path.to_owned(),
            },
        ))
    }

    pub fn commit(self) -> io::Result<()> {
        self.part.persist(&self.path).map_err(|error| {
            io::Error::new(
                error.error.kind(),
                format!("cannot write {}: {}", self.path.display(), error.error),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Write};

    use super::*;

    #[test]
    fn independent_writers_and_cancel() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("channel.html");
        fs::write(&path, "original")?;
        fs::write(dir.path().join("channel.html.part"), "unrelated")?;
        let (mut file, pending) = Pending::create(&path)?;
        file.write_all(b"complete")?;
        drop(file);
        let (other, cancelled) = Pending::create(&path)?;
        drop(other);
        drop(cancelled);
        assert_eq!(fs::read_to_string(&path)?, "original");
        pending.commit()?;
        assert_eq!(fs::read_to_string(&path)?, "complete");
        assert_eq!(
            fs::read_to_string(dir.path().join("channel.html.part"))?,
            "unrelated"
        );
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn failed_commit_removes_partial_file() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("existing");
        fs::create_dir(&path)?;
        let (file, pending) = Pending::create(&path)?;
        drop(file);
        assert!(pending.commit().is_err());
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
