use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use reqwest::{
    Method, StatusCode,
    header::{AUTHORIZATION, HeaderMap, HeaderValue, RETRY_AFTER},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use tokio::time::sleep;

use super::{
    error::Error,
    limit::{Key, Limiter, Limits},
    model::{Channel, Guild, Member, Message, Record, User},
};
use crate::{AGENT, Id};

const BASE: &str = "https://discord.com/api/v10";
const RATE: u32 = 40;
const TRIES: u32 = 5;
const PAGE: usize = 200;
pub(crate) const BATCH: usize = 100;
const PAUSE: Duration = Duration::from_secs(5);

pub enum Token {
    User(String),
    Bot(String),
}

impl Token {
    fn header(&self) -> Result<HeaderValue, Error> {
        let mut value = match self {
            Self::User(token) => HeaderValue::from_str(token),
            Self::Bot(token) => HeaderValue::from_str(&format!("Bot {token}")),
        }
        .map_err(|_| Error::Token)?;
        value.set_sensitive(true);
        Ok(value)
    }
}

pub struct Client {
    http: reqwest::Client,
    #[cfg(test)]
    base: String,
    limiter: Limiter,
    bot: bool,
    identity: tokio::sync::OnceCell<User>,
    stop: Option<Arc<AtomicBool>>,
}

#[derive(Deserialize)]
struct Threads {
    threads: Vec<Box<RawValue>>,
    #[serde(default)]
    has_more: bool,
}

#[derive(Deserialize)]
struct Archived {
    thread_metadata: Option<Stamp>,
}

#[derive(Deserialize)]
struct Stamp {
    archive_timestamp: Option<String>,
}

impl Client {
    pub fn new(token: &Token) -> Result<Self, Error> {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, token.header()?);
        let builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
        #[cfg(test)]
        let builder = builder.no_proxy();
        let http = builder
            .user_agent(AGENT)
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            #[cfg(test)]
            base: BASE.to_owned(),
            limiter: Limiter::new(RATE),
            bot: matches!(token, Token::Bot(_)),
            identity: tokio::sync::OnceCell::new(),
            stop: None,
        })
    }

    #[must_use]
    pub fn bot(&self) -> bool {
        self.bot
    }

    pub async fn member(&self, guild: Id) -> Result<Member, Error> {
        let path = format!("/users/@me/guilds/{guild}/member");
        self.get("/users/@me/guilds/{guild}/member", guild.get(), &path)
            .await
    }

    pub async fn active(&self, guild: Id) -> Result<Vec<Record<Channel>>, Error> {
        let path = format!("/guilds/{guild}/threads/active");
        let page: Threads = self
            .get("/guilds/{guild}/threads/active", guild.get(), &path)
            .await?;
        records(page.threads)
    }

    pub async fn threads(&self, parent: Id) -> Result<Vec<Record<Channel>>, Error> {
        let mut raws = Vec::new();
        if self.bot {
            let routes = [
                ("public", "/channels/{channel}/threads/archived/public"),
                ("private", "/channels/{channel}/threads/archived/private"),
            ];
            for (kind, route) in routes {
                let mut before: Option<String> = None;
                loop {
                    let mut path = format!("/channels/{parent}/threads/archived/{kind}?limit=100");
                    if let Some(before) = &before {
                        path.push_str("&before=");
                        path.push_str(&before.replace('+', "%2B"));
                    }
                    let Some(page) = self.listing(route, parent, &path).await? else {
                        break;
                    };
                    before = match page.threads.last() {
                        Some(last) => serde_json::from_str::<Archived>(last.get())?
                            .thread_metadata
                            .and_then(|stamp| stamp.archive_timestamp),
                        None => None,
                    };
                    raws.extend(page.threads);
                    if !page.has_more || before.is_none() {
                        break;
                    }
                }
            }
        } else {
            for archived in [false, true] {
                let mut offset = 0;
                loop {
                    let path = format!(
                        "/channels/{parent}/threads/search?archived={archived}&sort_by=last_message_time&sort_order=desc&offset={offset}"
                    );
                    let route = "/channels/{channel}/threads/search";
                    let Some(page) = self.listing(route, parent, &path).await? else {
                        break;
                    };
                    offset += page.threads.len();
                    let more = page.has_more && !page.threads.is_empty();
                    raws.extend(page.threads);
                    if !more {
                        break;
                    }
                }
            }
        }
        records(raws)
    }

    async fn listing(
        &self,
        route: &'static str,
        parent: Id,
        path: &str,
    ) -> Result<Option<Threads>, Error> {
        match self.get(route, parent.get(), path).await {
            Ok(page) => Ok(Some(page)),
            Err(Error::Api {
                status: 403 | 404, ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    #[must_use]
    pub fn with_stop(mut self, stop: Arc<AtomicBool>) -> Self {
        self.stop = Some(stop);
        self
    }

    pub async fn me(&self) -> Result<User, Error> {
        self.identity
            .get_or_try_init(|| self.get("/users/@me", 0, "/users/@me"))
            .await
            .cloned()
    }

    pub(crate) async fn delete(&self, channel: Id, message: Id) -> Result<(), Error> {
        let me = self.me().await?;
        let current = self.message(channel, message).await?;
        verify(&current, me.id, channel, message)?;
        let key = Key {
            method: Method::DELETE,
            path: "/channels/{channel}/messages/{message}",
            major: channel.get(),
        };
        let path = format!("/channels/{channel}/messages/{message}");
        self.send(key, &path).await?;
        Ok(())
    }

    pub async fn guilds(&self) -> Result<Vec<Guild>, Error> {
        let mut guilds = Vec::new();
        let mut after = Id::new(0);
        loop {
            let path = format!("/users/@me/guilds?limit={PAGE}&after={after}");
            let page: Vec<Guild> = self.get("/users/@me/guilds", 0, &path).await?;
            let full = page.len() == PAGE;
            guilds.extend(page);
            match guilds.last() {
                Some(last) if full => after = last.id,
                _ => return Ok(guilds),
            }
        }
    }

    pub async fn channels(&self, guild: Id) -> Result<Vec<Record<Channel>>, Error> {
        let path = format!("/guilds/{guild}/channels");
        let raws = self
            .get("/guilds/{guild}/channels", guild.get(), &path)
            .await?;
        records(raws)
    }

    pub async fn dms(&self) -> Result<Vec<Record<Channel>>, Error> {
        if self.bot {
            return Err(Error::BotDms);
        }
        let raws = self
            .get("/users/@me/channels", 0, "/users/@me/channels")
            .await?;
        records(raws)
    }

    pub async fn guild(&self, guild: Id) -> Result<Record<Guild>, Error> {
        let path = format!("/guilds/{guild}");
        let raw = self.get("/guilds/{guild}", guild.get(), &path).await?;
        Ok(Record::parse(raw)?)
    }

    pub async fn channel(&self, channel: Id) -> Result<Record<Channel>, Error> {
        let path = format!("/channels/{channel}");
        let raw = self
            .get("/channels/{channel}", channel.get(), &path)
            .await?;
        Ok(Record::parse(raw)?)
    }

    pub async fn message(&self, channel: Id, message: Id) -> Result<Message, Error> {
        if self.bot {
            let path = format!("/channels/{channel}/messages/{message}");
            return self
                .get(
                    "/channels/{channel}/messages/{message}",
                    channel.get(),
                    &path,
                )
                .await;
        }
        let path = format!("/channels/{channel}/messages?limit=1&around={message}");
        let page: Vec<Message> = self
            .get("/channels/{channel}/messages", channel.get(), &path)
            .await?;
        page.into_iter()
            .find(|found| found.id == message)
            .ok_or_else(|| Error::Api {
                status: 404,
                code: Error::UNKNOWN_MESSAGE,
                message: "Unknown Message".to_owned(),
            })
    }

    pub async fn messages(&self, channel: Id, after: Id) -> Result<Vec<Record<Message>>, Error> {
        let path = format!("/channels/{channel}/messages?limit={BATCH}&after={after}");
        let raws = self
            .get("/channels/{channel}/messages", channel.get(), &path)
            .await?;
        let mut page: Vec<Record<Message>> = records(raws)?;
        page.sort_unstable_by_key(|message| message.data.id);
        Ok(page)
    }

    async fn get<T: DeserializeOwned>(
        &self,
        route: &'static str,
        major: u64,
        path: &str,
    ) -> Result<T, Error> {
        let key = Key {
            method: Method::GET,
            path: route,
            major,
        };
        let body = self.send(key, path).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    async fn wait<T>(&self, future: impl Future<Output = T>) -> Result<T, Error> {
        let Some(stop) = &self.stop else {
            return Ok(future.await);
        };
        let mut future = std::pin::pin!(future);
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if let Ok(value) = tokio::time::timeout(Duration::from_millis(100), &mut future).await {
                return Ok(value);
            }
        }
    }

    async fn send(&self, key: Key, path: &str) -> Result<Vec<u8>, Error> {
        #[cfg(test)]
        let base = &self.base;
        #[cfg(not(test))]
        let base = BASE;
        let url = format!("{base}{path}");
        let method = key.method.clone();
        let mut permit = self.wait(self.limiter.acquire(key)).await?;
        let mut tries = 0;
        loop {
            self.wait(permit.ready()).await?;
            if self
                .stop
                .as_ref()
                .is_some_and(|stop| stop.load(Ordering::Relaxed))
            {
                return Err(Error::Cancelled);
            }
            tries += 1;
            let (status, headers, body) = match self.exchange(method.clone(), &url).await {
                Ok(reply) => reply,
                Err(err) if tries < TRIES && (err.is_connect() || err.is_timeout()) => {
                    self.wait(sleep(backoff(tries))).await?;
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            permit.update(limits(&headers));
            if counted(status, &headers) {
                permit.invalid();
            }
            match judge(status, &headers, &body) {
                Verdict::Done => return Ok(body),
                Verdict::Wait { wait, global } => {
                    if tries >= TRIES {
                        return Err(Error::Limited(tries));
                    }
                    permit.limit(wait, global);
                }
                Verdict::Fail { error, retry } => {
                    if !retry || tries >= TRIES {
                        return Err(error);
                    }
                    self.wait(sleep(backoff(tries))).await?;
                }
            }
        }
    }

    async fn exchange(
        &self,
        method: Method,
        url: &str,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), reqwest::Error> {
        let reply = self.http.request(method, url).send().await?;
        let status = reply.status();
        let headers = reply.headers().clone();
        let body = reply.bytes().await?;
        Ok((status, headers, body.into()))
    }
}

fn verify(current: &Message, author: Id, channel: Id, message: Id) -> Result<(), Error> {
    if current.id != message
        || current.channel_id != Some(channel)
        || current.author.as_ref().map(|user| user.id) != Some(author)
    {
        return Err(Error::Ownership);
    }
    Ok(())
}

fn records<T: DeserializeOwned>(raws: Vec<Box<RawValue>>) -> Result<Vec<Record<T>>, Error> {
    Ok(raws
        .into_iter()
        .map(Record::parse)
        .collect::<Result<_, _>>()?)
}

enum Verdict {
    Done,
    Wait { wait: Duration, global: bool },
    Fail { error: Error, retry: bool },
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Throttle {
    retry_after: Option<f64>,
    global: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Fault {
    code: u32,
    message: String,
}

fn judge(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> Verdict {
    if status == StatusCode::ACCEPTED {
        let throttle: Throttle = serde_json::from_slice(body).unwrap_or_default();
        let wait = throttle
            .retry_after
            .and_then(|secs| Duration::try_from_secs_f64(secs).ok())
            .filter(|wait| !wait.is_zero())
            .unwrap_or(PAUSE);
        return Verdict::Wait {
            wait,
            global: false,
        };
    }
    if status.is_success() {
        return Verdict::Done;
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        let throttle: Throttle = serde_json::from_slice(body).unwrap_or_default();
        let wait = throttle
            .retry_after
            .or_else(|| text(headers, RETRY_AFTER.as_str())?.parse().ok())
            .and_then(|secs| Duration::try_from_secs_f64(secs).ok())
            .unwrap_or(PAUSE);
        let global = throttle.global || text(headers, "x-ratelimit-global") == Some("true");
        return Verdict::Wait { wait, global };
    }
    if status == StatusCode::UNAUTHORIZED {
        return Verdict::Fail {
            error: Error::Unauthorized,
            retry: false,
        };
    }
    let fault: Fault = serde_json::from_slice(body).unwrap_or_default();
    Verdict::Fail {
        error: Error::Api {
            status: status.as_u16(),
            code: fault.code,
            message: fault.message,
        },
        retry: status.is_server_error(),
    }
}

fn counted(status: StatusCode, headers: &HeaderMap) -> bool {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => true,
        StatusCode::TOO_MANY_REQUESTS => text(headers, "x-ratelimit-scope") != Some("shared"),
        _ => false,
    }
}

fn limits(headers: &HeaderMap) -> Limits {
    Limits {
        bucket: text(headers, "x-ratelimit-bucket").map(str::to_owned),
        remaining: text(headers, "x-ratelimit-remaining").and_then(|value| value.parse().ok()),
        after: text(headers, "x-ratelimit-reset-after")
            .and_then(|value| value.parse().ok())
            .and_then(|secs| Duration::try_from_secs_f64(secs).ok()),
    }
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn backoff(tries: u32) -> Duration {
    Duration::from_secs(1 << tries.saturating_sub(1).min(5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "uses the public Discord gateway endpoint"]
    async fn gateway() {
        let reply = reqwest::Client::builder()
            .user_agent(AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap()
            .get(format!("{BASE}/gateway"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let data: serde_json::Value =
            serde_json::from_slice(&reply.bytes().await.unwrap()).unwrap();
        assert!(data["url"].as_str().unwrap().starts_with("wss://"));
    }

    async fn simulate(
        token: Token,
        replies: &[(&str, u16, &str)],
        account: impl AsyncFnOnce(Client),
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = Client::new(&token).unwrap();
        client.base = format!("http://{}", listener.local_addr().unwrap());
        let header = token.header().unwrap();
        let expected = format!("authorization: {}", header.to_str().unwrap());
        let server = async {
            for (request, status, body) in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut lines = BufReader::new(&mut socket).lines();
                assert_eq!(
                    lines.next_line().await.unwrap().unwrap(),
                    format!("{request} HTTP/1.1")
                );
                let mut auth = false;
                while let Some(line) = lines.next_line().await.unwrap() {
                    if line.is_empty() {
                        break;
                    }
                    auth |= line.eq_ignore_ascii_case(&expected);
                }
                assert!(auth);
                let response = format!(
                    "HTTP/1.1 {status} Mock\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(server, account(client));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn simulated_account() {
        let replies = [
            ("GET /users/@me", 429, r#"{"retry_after":0.01}"#),
            ("GET /users/@me", 200, r#"{"id":"9","username":"Test"}"#),
            (
                "GET /channels/2/messages?limit=100&after=0",
                200,
                r#"[{"id":"5"},{"id":"4"}]"#,
            ),
            (
                "GET /channels/2/messages?limit=1&around=4",
                200,
                r#"[{"id":"4","channel_id":"2","author":{"id":"8"}}]"#,
            ),
            (
                "GET /channels/2/messages?limit=1&around=5",
                200,
                r#"[{"id":"5","channel_id":"2","author":{"id":"9"}}]"#,
            ),
            ("DELETE /channels/2/messages/5", 204, ""),
            (
                "GET /channels/2/messages?limit=1&around=5",
                200,
                r#"[{"id":"4","channel_id":"2","author":{"id":"8"}}]"#,
            ),
            ("GET /users/@me/channels", 401, "{}"),
        ];
        simulate(Token::User("simulated".into()), &replies, async |client| {
            let channel = Id::new(2);
            assert_eq!(client.me().await.unwrap().id, Id::new(9));
            let page = client.messages(channel, Id::new(0)).await.unwrap();
            assert_eq!(page[0].data.id, Id::new(4));
            assert!(matches!(
                client.delete(channel, Id::new(4)).await,
                Err(Error::Ownership)
            ));
            client.delete(channel, Id::new(5)).await.unwrap();
            assert!(matches!(
                client.delete(channel, Id::new(5)).await,
                Err(Error::Api {
                    code: Error::UNKNOWN_MESSAGE,
                    ..
                })
            ));
            assert!(matches!(client.dms().await, Err(Error::Unauthorized)));
        })
        .await;
    }

    #[tokio::test]
    async fn simulated_bot() {
        let replies = [("GET /channels/2/messages/5", 200, r#"{"id":"5"}"#)];
        simulate(Token::Bot("simulated".into()), &replies, async |client| {
            let message = client.message(Id::new(2), Id::new(5)).await.unwrap();
            assert_eq!(message.id, Id::new(5));
        })
        .await;
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    name.parse::<reqwest::header::HeaderName>().unwrap(),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn interrupts_waits() {
        let stop = Arc::new(AtomicBool::new(false));
        let client = Client::new(&Token::User("test".into()))
            .unwrap()
            .with_stop(stop.clone());
        let waiting = client.wait(sleep(Duration::from_secs(60)));
        let cancel = async {
            sleep(Duration::from_secs(1)).await;
            stop.store(true, Ordering::Relaxed);
        };
        let (result, ()) = tokio::time::timeout(
            Duration::from_secs(2),
            futures_util::future::join(waiting, cancel),
        )
        .await
        .unwrap();
        assert!(matches!(result, Err(Error::Cancelled)));
    }

    #[test]
    fn ownership() {
        let message: Message =
            serde_json::from_str(r#"{"id":"3","channel_id":"2","author":{"id":"1"}}"#).unwrap();
        for raw in [
            r#"{"id":"3","channel_id":"2"}"#,
            r#"{"id":"3","author":{"id":"1"}}"#,
        ] {
            let incomplete: Message = serde_json::from_str(raw).unwrap();
            assert!(verify(&incomplete, Id::new(1), Id::new(2), Id::new(3)).is_err());
        }
        for (author, channel, id, valid) in [
            (1, 2, 3, true),
            (9, 2, 3, false),
            (1, 9, 3, false),
            (1, 2, 9, false),
        ] {
            assert_eq!(
                verify(&message, Id::new(author), Id::new(channel), Id::new(id)).is_ok(),
                valid
            );
        }
    }

    #[test]
    fn token() {
        let user = Token::User("abc".into()).header().unwrap();
        let bot = Token::Bot("abc".into()).header().unwrap();
        assert_eq!(user.to_str().unwrap(), "abc");
        assert_eq!(bot.to_str().unwrap(), "Bot abc");
        assert!(user.is_sensitive());
        assert!(matches!(
            Token::User("a\nb".into()).header(),
            Err(Error::Token)
        ));
    }

    #[test]
    fn parsed() {
        let map = headers(&[
            ("x-ratelimit-bucket", "abcd1234"),
            ("x-ratelimit-remaining", "4"),
            ("x-ratelimit-reset-after", "1.250"),
        ]);
        assert_eq!(
            limits(&map),
            Limits {
                bucket: Some("abcd1234".into()),
                remaining: Some(4),
                after: Some(Duration::from_millis(1250)),
            }
        );
        assert_eq!(limits(&HeaderMap::new()), Limits::default());
    }

    #[test]
    fn done() {
        assert!(matches!(
            judge(StatusCode::OK, &HeaderMap::new(), b"[]"),
            Verdict::Done
        ));
    }

    #[test]
    fn unindexed() {
        for (after, expected) in [(2, Duration::from_secs(2)), (0, PAUSE)] {
            let body = format!(r#"{{"code":110000,"retry_after":{after}}}"#);
            assert!(matches!(
                judge(StatusCode::ACCEPTED, &HeaderMap::new(), body.as_bytes()),
                Verdict::Wait { wait, global: false } if wait == expected
            ));
        }
    }

    #[test]
    fn throttled() {
        let body =
            br#"{"message":"You are being rate limited.","retry_after":64.57,"global":false}"#;
        let Verdict::Wait { wait, global } =
            judge(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new(), body)
        else {
            panic!("expected a wait");
        };
        assert_eq!(wait, Duration::from_secs_f64(64.57));
        assert!(!global);
    }

    #[test]
    fn worldwide() {
        let body = br#"{"message":"You are being rate limited.","retry_after":2.0,"global":true}"#;
        assert!(matches!(
            judge(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new(), body),
            Verdict::Wait { global: true, .. }
        ));
        let map = headers(&[("x-ratelimit-global", "true"), ("retry-after", "7")]);
        let Verdict::Wait { wait, global } = judge(StatusCode::TOO_MANY_REQUESTS, &map, b"<html>")
        else {
            panic!("expected a wait");
        };
        assert_eq!(wait, Duration::from_secs(7));
        assert!(global);
    }

    #[test]
    fn fallback() {
        let Verdict::Wait { wait, global } =
            judge(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new(), b"")
        else {
            panic!("expected a wait");
        };
        assert_eq!(wait, PAUSE);
        assert!(!global);
    }

    #[test]
    fn failed() {
        assert!(matches!(
            judge(StatusCode::UNAUTHORIZED, &HeaderMap::new(), b"{}"),
            Verdict::Fail {
                error: Error::Unauthorized,
                retry: false
            }
        ));
        let body = br#"{"message":"Missing Access","code":50001}"#;
        let Verdict::Fail { error, retry } = judge(StatusCode::FORBIDDEN, &HeaderMap::new(), body)
        else {
            panic!("expected a failure");
        };
        assert!(!retry);
        assert_eq!(error.to_string(), "Discord returned 403: Missing Access");
        assert!(matches!(
            judge(StatusCode::BAD_GATEWAY, &HeaderMap::new(), b"<html>"),
            Verdict::Fail { retry: true, .. }
        ));
    }

    #[test]
    fn invalid() {
        let shared = headers(&[("x-ratelimit-scope", "shared")]);
        let user = headers(&[("x-ratelimit-scope", "user")]);
        assert!(counted(StatusCode::UNAUTHORIZED, &HeaderMap::new()));
        assert!(counted(StatusCode::FORBIDDEN, &HeaderMap::new()));
        assert!(counted(StatusCode::TOO_MANY_REQUESTS, &user));
        assert!(!counted(StatusCode::TOO_MANY_REQUESTS, &shared));
        assert!(!counted(StatusCode::NOT_FOUND, &HeaderMap::new()));
    }

    #[test]
    fn delays() {
        assert_eq!(backoff(1), Duration::from_secs(1));
        assert_eq!(backoff(4), Duration::from_secs(8));
    }
}
