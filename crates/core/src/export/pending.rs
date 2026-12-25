use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use tempfile::{Builder, TempPath};

fn resolve(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut rest = Vec::new();
    let mut current = path.as_path();
    loop {
        match fs::canonicalize(current) {
            Ok(mut full) => {
                for part in rest.into_iter().rev() {
                    if part == ".." {
                        full.pop();
                    } else {
                        full.push(part);
                    }
                }
                return Ok(full);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(parent) = current.parent() else {
                    return Err(error);
                };
                rest.push(current.strip_prefix(parent).unwrap().as_os_str());
                current = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

pub fn protect(db: &Path, output: &Path) -> io::Result<()> {
    let output = resolve(output)?;
    let media = resolve(&db.with_extension("media"))?;
    let db = resolve(db)?;
    let conflict = || io::Error::other("export destination conflicts with archive storage");
    if output.starts_with(media) {
        return Err(conflict());
    }
    for suffix in ["", "-wal", "-shm", "-journal", ".lock"] {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        let path = Path::new(&name);
        if output == path
            || (path.try_exists()?
                && output.try_exists()?
                && same_file::is_same_file(&output, path)?)
        {
            return Err(conflict());
        }
    }
    Ok(())
}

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
