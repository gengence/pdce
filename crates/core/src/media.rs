use std::{
    collections::HashSet,
    fs::{self, File},
    future::Future,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::{StreamExt, stream};
use tempfile::TempPath;
use tokio::{io::AsyncWriteExt, task::spawn_blocking, time::sleep};

use crate::{
    AGENT, Id, PARALLEL,
    archive::{self, Archive, PAGE},
    discord::{self, Client, Message},
};

const TRIES: u32 = 3;

struct Wanted {
    id: Id,
    url: String,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the link has expired or the file was removed")]
    Gone,
    #[error(transparent)]
    Discord(#[from] discord::Error),
    #[error("attachment URL must use a Discord HTTPS CDN host")]
    Scheme,
    #[error("the server answered {0}")]
    Status(u16),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub trait Fetch {
    fn refresh(
        &self,
        _channel: Id,
        _message: Id,
    ) -> impl Future<Output = Result<Option<Message>, Error>> {
        async { Ok(None) }
    }

    fn fetch(&self, url: &str, path: &Path) -> impl Future<Output = Result<(), Error>>;
}

pub struct Web<'a> {
    client: Option<&'a Client>,
    http: reqwest::Client,
}

impl<'a> Web<'a> {
    pub fn new(client: Option<&'a Client>) -> Result<Self, Error> {
        let http = reqwest::Client::builder()
            .user_agent(AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { client, http })
    }

    async fn once(&self, url: &str, path: &Path) -> Result<(), Error> {
        let mut reply = self.http.get(url).send().await?;
        match reply.status().as_u16() {
            200..=299 => {}
            403 | 404 => return Err(Error::Gone),
            status => return Err(Error::Status(status)),
        }
        let mut file = tokio::fs::File::create(path).await?;
        while let Some(chunk) = reply.chunk().await? {
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(())
    }
}

impl Fetch for Web<'_> {
    async fn refresh(&self, channel: Id, message: Id) -> Result<Option<Message>, Error> {
        let Some(client) = self.client else {
            return Ok(None);
        };
        match client.message(channel, message).await {
            Ok(fresh) if fresh.id == message => Ok(Some(fresh)),
            Ok(_)
            | Err(discord::Error::Api {
                status: 403 | 404, ..
            }) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn fetch(&self, url: &str, path: &Path) -> Result<(), Error> {
        if !reqwest::Url::parse(url).is_ok_and(|url| {
            url.scheme() == "https"
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(
                    url.host_str(),
                    Some("cdn.discordapp.com" | "media.discordapp.net")
                )
        }) {
            return Err(Error::Scheme);
        }
        let mut tries = 0;
        loop {
            tries += 1;
            match self.once(url, path).await {
                Err(Error::Status(429 | 500..=599) | Error::Http(_)) if tries < TRIES => {
                    sleep(Duration::from_secs(1 << tries)).await;
                }
                Err(Error::Http(error)) => return Err(Error::Http(error.without_url())),
                result => return result,
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    #[must_use]
    pub fn beside(db: &Path) -> Self {
        Self::new(db.with_extension("media"))
    }

    #[must_use]
    pub fn path(&self, hash: &[u8; 32]) -> PathBuf {
        let name = blake3::Hash::from_bytes(*hash).to_hex();
        self.root.join(&name[..2]).join(name.as_str())
    }

    fn temp(&self) -> io::Result<TempPath> {
        let folder = self.root.join("tmp");
        fs::create_dir_all(&folder)?;
        Ok(tempfile::NamedTempFile::new_in(folder)?.into_temp_path())
    }

    fn intact(&self, hash: &[u8; 32]) -> bool {
        let path = self.path(hash);
        if path.is_symlink() || !path.is_file() {
            return false;
        }
        let mut hasher = blake3::Hasher::new();
        File::open(path)
            .and_then(|file| hasher.update_reader(file))
            .is_ok()
            && hasher.finalize().as_bytes() == hash
    }

    fn adopt(&self, temp: TempPath) -> io::Result<([u8; 32], u64)> {
        let mut hasher = blake3::Hasher::new();
        let file = File::open(&temp)?;
        let size = file.metadata()?.len();
        hasher.update_reader(file)?;
        let hash = *hasher.finalize().as_bytes();
        let path = self.path(&hash);
        if !self.intact(&hash) {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            temp.persist(path)?;
        }
        Ok((hash, size))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub saved: usize,
    pub bytes: u64,
    pub expired: usize,
    pub failed: usize,
}

impl Summary {
    #[must_use]
    pub fn checked(self) -> usize {
        self.saved + self.expired + self.failed
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub summary: Summary,
    pub error: Option<Error>,
}

#[must_use]
pub fn expired(url: &str, now: u64) -> bool {
    let Some((_, query)) = url.split_once('?') else {
        return false;
    };
    query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("ex="))
        .filter_map(|hex| u64::from_str_radix(hex, 16).ok())
        .any(|until| until <= now)
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub after: Id,
    pub before: Option<Id>,
    pub parallel: usize,
    pub now: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            after: Id::new(0),
            before: None,
            parallel: PARALLEL,
            now: u64::try_from(jiff::Timestamp::now().as_second()).unwrap_or(0),
        }
    }
}

pub async fn run<F: Fetch>(
    fetch: &F,
    archive: &Archive,
    store: &Store,
    channels: &[Id],
    options: Options,
    mut progress: impl FnMut(Summary),
) -> Result<Outcome, archive::Error> {
    let mut outcome = Outcome::default();
    for &channel in channels {
        let mut after = options.after;
        loop {
            let page = archive.media(channel, after, options.before, PAGE)?;
            let Some(last) = page.last() else { break };
            after = last.id;
            let mut seen = HashSet::new();
            let mut jobs = Vec::new();
            for message in page {
                let mut files = Vec::new();
                for file in message.files() {
                    if file.id.get() == 0 || !seen.insert(file.id) {
                        continue;
                    }
                    if let Some(hash) = archive.kept(file.id)?
                        && store.intact(&hash)
                    {
                        continue;
                    }
                    files.push(Wanted {
                        id: file.id,
                        url: file.url.clone(),
                    });
                }
                if !files.is_empty() {
                    jobs.push((message.id, files));
                }
            }
            let mut results = stream::iter(jobs)
                .map(|(id, files)| download(fetch, store, channel, id, files, options.now))
                .buffer_unordered(options.parallel.max(1));
            while let Some(batch) = results.next().await {
                for (attachment, result) in batch {
                    match result {
                        Ok((hash, size)) => {
                            archive.keep(attachment, &hash)?;
                            outcome.summary.saved += 1;
                            outcome.summary.bytes += size;
                        }
                        Err(Error::Gone) => outcome.summary.expired += 1,
                        Err(error) => {
                            outcome.summary.failed += 1;
                            if matches!(error, Error::Discord(discord::Error::Unauthorized)) {
                                outcome.error = Some(error);
                            } else {
                                outcome.error.get_or_insert(error);
                            }
                        }
                    }
                    progress(outcome.summary);
                }
                if matches!(
                    outcome.error,
                    Some(Error::Discord(discord::Error::Unauthorized))
                ) {
                    return Ok(outcome);
                }
            }
        }
    }
    Ok(outcome)
}

async fn download<F: Fetch>(
    fetch: &F,
    store: &Store,
    channel: Id,
    id: Id,
    files: Vec<Wanted>,
    now: u64,
) -> Vec<(Id, Result<([u8; 32], u64), Error>)> {
    let mut results = Vec::with_capacity(files.len());
    let mut refreshed = false;
    let mut fresh = None;
    for mut file in files {
        let mut result = if file.url.is_empty() || expired(&file.url, now) {
            Err(Error::Gone)
        } else {
            save(fetch, store, &file).await
        };
        if matches!(result, Err(Error::Gone)) {
            if !refreshed {
                refreshed = true;
                match fetch.refresh(channel, id).await {
                    Ok(message) => fresh = message,
                    Err(error) => result = Err(error),
                }
            }
            if let Some(replacement) = fresh
                .as_ref()
                .and_then(|message| message.files().find(|item| item.id == file.id))
                && !replacement.url.is_empty()
                && !expired(&replacement.url, now)
            {
                file.url.clone_from(&replacement.url);
                result = save(fetch, store, &file).await;
            }
        }
        results.push((file.id, result));
    }
    results
}

async fn save<F: Fetch>(
    fetch: &F,
    store: &Store,
    wanted: &Wanted,
) -> Result<([u8; 32], u64), Error> {
    let temp = store.temp()?;
    fetch.fetch(&wanted.url, &temp).await?;
    let store = store.clone();
    spawn_blocking(move || store.adopt(temp))
        .await
        .map_err(io::Error::other)?
        .map_err(Error::from)
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, collections::HashMap};

    use serde_json::value::RawValue;

    use super::*;
    use crate::discord::Record;

    #[derive(Default)]
    struct Fake {
        files: HashMap<&'static str, &'static [u8]>,
        calls: Cell<usize>,
        refreshed: Cell<usize>,
        fresh: Option<Message>,
        unauthorized: bool,
    }

    impl Fetch for Fake {
        async fn refresh(&self, channel: Id, message: Id) -> Result<Option<Message>, Error> {
            assert_eq!(channel, Id::new(1));
            self.refreshed.set(self.refreshed.get() + 1);
            tokio::task::yield_now().await;
            if self.unauthorized {
                return Err(discord::Error::Unauthorized.into());
            }
            Ok(self.fresh.clone().filter(|fresh| fresh.id == message))
        }

        async fn fetch(&self, url: &str, path: &Path) -> Result<(), Error> {
            self.calls.set(self.calls.get() + 1);
            tokio::task::yield_now().await;
            match self.files.get(url) {
                Some([]) => Err(Error::Status(500)),
                Some(bytes) => Ok(fs::write(path, bytes)?),
                None => Err(Error::Gone),
            }
        }
    }

    fn seeded(files: &[(u64, &str)]) -> Archive {
        let mut archive = Archive::memory();
        let raw = RawValue::from_string(r#"{"id":"1","type":1}"#.to_owned()).unwrap();
        archive.save_channel(&Record::parse(raw).unwrap()).unwrap();
        let page: Vec<_> = files
            .iter()
            .map(|(id, url)| {
                let text = format!(
                    r#"{{"id":"{id}","attachments":[{{"id":"{}","filename":"f","size":1,"url":"{url}"}}]}}"#,
                    id + 100
                );
                Record::parse(RawValue::from_string(text).unwrap()).unwrap()
            })
            .collect();
        archive.append(Id::new(1), &page).unwrap();
        archive
    }

    #[test]
    fn expiry() {
        let url = "https://cdn.discordapp.com/attachments/1/2/a.png?ex=65d903de&is=65c68ede&hm=abc";
        assert!(!expired(url, 0x65d9_03dd));
        assert!(expired(url, 0x65d9_03de));
        assert!(expired(url, u64::MAX));
        assert!(!expired(
            "https://cdn.discordapp.com/attachments/1/2/a.png",
            u64::MAX
        ));
        assert!(!expired("https://x/a.png?ex=nothex", u64::MAX));
        assert!(!expired("https://x/a.png?index=1", u64::MAX));
    }

    #[tokio::test]
    async fn downloads() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let archive = seeded(&[
            (1, "https://a/one"),
            (2, "https://a/two"),
            (3, "https://a/same"),
            (4, "https://a/missing"),
            (5, "https://a/broken"),
            (6, "https://a/old?ex=10"),
        ]);
        let mut fake = Fake::default();
        fake.files.insert("https://a/one", b"first");
        fake.files.insert("https://a/two", b"second");
        fake.files.insert("https://a/same", b"first");
        fake.files.insert("https://a/broken", b"");

        let mut last = Summary::default();
        let outcome = run(
            &fake,
            &archive,
            &store,
            &[Id::new(1)],
            Options {
                parallel: 3,
                now: 100,
                ..Options::default()
            },
            |summary| last = summary,
        )
        .await
        .unwrap();
        let expected = Summary {
            saved: 3,
            bytes: 16,
            expired: 2,
            failed: 1,
        };
        assert_eq!(outcome.summary, expected);
        assert_eq!(last, expected);
        assert!(matches!(outcome.error, Some(Error::Status(500))));
        assert_eq!(fake.calls.get(), 5);

        let one = archive.kept(Id::new(101)).unwrap().unwrap();
        let same = archive.kept(Id::new(103)).unwrap().unwrap();
        assert_eq!(one, same);
        assert_eq!(one, *blake3::hash(b"first").as_bytes());
        assert_eq!(fs::read(store.path(&one)).unwrap(), b"first");
        assert_eq!(archive.kept(Id::new(104)).unwrap(), None);
        assert_eq!(fs::read_dir(root.path().join("tmp")).unwrap().count(), 0);

        fake.calls.set(0);
        fake.files.insert("https://a/broken", b"fixed");
        let outcome = run(
            &fake,
            &archive,
            &store,
            &[Id::new(1)],
            Options::default(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(outcome.summary.saved, 1);
        assert_eq!(outcome.summary.expired, 2);
        assert_eq!(fake.calls.get(), 2);
    }

    #[tokio::test]
    async fn repairs_corrupt_files() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let archive = seeded(&[(1, "https://a/one")]);
        let mut fake = Fake::default();
        fake.files.insert("https://a/one", b"first");
        let channels = [Id::new(1)];
        for _ in 0..2 {
            let outcome = run(
                &fake,
                &archive,
                &store,
                &channels,
                Options::default(),
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(outcome.summary.saved, 1);
            let hash = archive.kept(Id::new(101)).unwrap().unwrap();
            assert_eq!(fs::read(store.path(&hash)).unwrap(), b"first");
            fs::write(store.path(&hash), b"wrong").unwrap();
        }
    }

    #[tokio::test]
    async fn refreshes_by_id() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let mut archive = seeded(&[(1, "https://old/before"), (3, "https://old/after")]);
        let raw = r#"{"id":"2","attachments":[{"id":"10","url":"https://old/expired?ex=1"},{"id":"11","url":"https://old/missing"}],"message_snapshots":[{"message":{"attachments":[{"id":"12","url":"https://old/snapshot?ex=1"}]}}]}"#;
        let message = Record::parse(serde_json::from_str(raw).unwrap()).unwrap();
        archive.append(Id::new(1), &[message]).unwrap();
        let fresh = r#"{"id":"2","attachments":[{"id":"11","url":"https://new/11"},{"id":"10","url":"https://new/10"},{"id":"13","url":"https://new/not-requested"}],"message_snapshots":[{"message":{"attachments":[{"id":"12","url":"https://new/12"}]}}]}"#;
        let mut fake = Fake {
            fresh: Some(serde_json::from_str(fresh).unwrap()),
            ..Fake::default()
        };
        fake.files.insert("https://new/10", b"ten");
        fake.files.insert("https://new/11", b"eleven");
        fake.files.insert("https://new/12", b"twelve");
        let options = Options {
            after: Id::new(1),
            before: Some(Id::new(3)),
            ..Options::default()
        };
        let outcome = run(&fake, &archive, &store, &[Id::new(1)], options, |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.summary.saved, 3);
        assert_eq!(fake.refreshed.get(), 1);
        assert_eq!(fake.calls.get(), 4);
        let hash = archive.kept(Id::new(12)).unwrap().unwrap();
        assert_eq!(fs::read(store.path(&hash)).unwrap(), b"twelve");
        assert_eq!(
            archive.kept(Id::new(10)).unwrap(),
            Some(*blake3::hash(b"ten").as_bytes())
        );
        assert_eq!(archive.kept(Id::new(13)).unwrap(), None);
        fs::remove_file(store.path(&hash)).unwrap();
        let outcome = run(&fake, &archive, &store, &[Id::new(1)], options, |_| {})
            .await
            .unwrap();
        assert_eq!(outcome.summary.saved, 1);
        assert_eq!(fake.calls.get(), 5);
    }

    #[tokio::test]
    async fn bounded_batches() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let files: Vec<_> = (1..=260).map(|id| (id, "https://old/file?ex=1")).collect();
        let archive = seeded(&files);
        let fake = Fake::default();
        let outcome = run(
            &fake,
            &archive,
            &store,
            &[Id::new(1)],
            Options::default(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(fake.calls.get(), 0);
        assert_eq!(outcome.summary.expired, 260);
        assert_eq!(fake.refreshed.get(), 260);
    }

    #[tokio::test]
    async fn stops_on_rejected_token() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let archive = seeded(&[
            (1, "https://a/broken"),
            (2, "https://a/old?ex=1"),
            (3, "https://a/later?ex=1"),
        ]);
        let mut fake = Fake {
            unauthorized: true,
            ..Fake::default()
        };
        fake.files.insert("https://a/broken", b"");
        let options = Options {
            parallel: 1,
            ..Options::default()
        };
        let outcome = run(&fake, &archive, &store, &[Id::new(1)], options, |_| {})
            .await
            .unwrap();
        assert_eq!(fake.refreshed.get(), 1);
        assert!(matches!(
            outcome.error,
            Some(Error::Discord(discord::Error::Unauthorized))
        ));
    }

    #[test]
    fn failed_adoption_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().to_owned());
        let temp = store.temp().unwrap();
        let path = temp.to_path_buf();
        let hash = blake3::hash(b"example");
        fs::write(&temp, b"example").unwrap();
        fs::write(store.path(hash.as_bytes()).parent().unwrap(), b"blocked").unwrap();
        assert!(store.adopt(temp).is_err());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn rejects_untrusted_urls() {
        let web = Web::new(None).unwrap();
        for url in [
            "http://cdn.discordapp.com/x",
            "https://cdn.discordapp.com.test/x",
            "https://cdn.discordapp.com@other.test/x",
            "https://localhost/x",
            "file:///tmp/test",
        ] {
            assert!(matches!(
                web.fetch(url, Path::new("unused")).await,
                Err(Error::Scheme)
            ));
        }
    }

    #[tokio::test]
    #[ignore = "needs network"]
    async fn live() {
        let root = tempfile::tempdir().unwrap();
        let web = Web::new(None).unwrap();
        let path = root.path().join("avatar.png");
        web.fetch("https://cdn.discordapp.com/embed/avatars/0.png", &path)
            .await
            .unwrap();
        assert!(fs::read(&path).unwrap().starts_with(b"\x89PNG"));
        let missing = web
            .fetch(
                "https://cdn.discordapp.com/attachments/1/2/missing.png",
                &path,
            )
            .await;
        assert!(matches!(missing, Err(Error::Gone)));
        let plain = web
            .fetch("http://cdn.discordapp.com/embed/avatars/0.png", &path)
            .await;
        assert!(matches!(plain, Err(Error::Scheme)));
    }

    #[test]
    fn paths() {
        let store = Store::beside(Path::new("/data/pdce/archive.db"));
        let path = store.path(&[0xab; 32]);
        assert!(path.starts_with("/data/pdce/archive.media/ab"));
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), "ab".repeat(32));
    }
}
