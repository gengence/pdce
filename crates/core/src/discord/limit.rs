use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use reqwest::Method;
use tokio::{
    sync::{Mutex as Gate, OwnedMutexGuard},
    time::{Instant, sleep_until},
};

const WINDOW: Duration = Duration::from_secs(600);
const CAP: u32 = 5_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub method: Method,
    pub path: &'static str,
    pub major: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Limits {
    pub bucket: Option<String>,
    pub remaining: Option<u32>,
    pub after: Option<Duration>,
}

struct Window {
    remaining: u32,
    reset: Instant,
}

type Bucket = Arc<Gate<Window>>;

struct Pace {
    next: Instant,
    start: Instant,
    count: u32,
}

pub(crate) struct Limiter {
    gap: Duration,
    pace: Mutex<Pace>,
    routes: Mutex<HashMap<Key, Bucket>>,
    shared: Mutex<HashMap<(String, u64), Bucket>>,
}

impl Limiter {
    pub fn new(rate: u32) -> Self {
        let now = Instant::now();
        Self {
            gap: Duration::from_secs(1) / rate.max(1),
            pace: Mutex::new(Pace {
                next: now,
                start: now,
                count: 0,
            }),
            routes: Mutex::default(),
            shared: Mutex::default(),
        }
    }

    pub async fn acquire(&self, key: Key) -> Permit<'_> {
        let bucket = self
            .routes
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_insert_with(|| {
                Arc::new(Gate::new(Window {
                    remaining: 1,
                    reset: Instant::now(),
                }))
            })
            .clone();
        let window = bucket.clone().lock_owned().await;
        Permit {
            limiter: self,
            key,
            bucket,
            window,
        }
    }

    async fn turn(&self) {
        let at = {
            let mut pace = self.pace.lock().unwrap();
            let now = Instant::now();
            if now.duration_since(pace.start) >= WINDOW {
                pace.start = now;
                pace.count = 0;
            }
            let mut at = pace.next.max(now);
            if pace.count >= CAP {
                at = at.max(pace.start + WINDOW);
                pace.start = at;
                pace.count = 0;
            }
            pace.next = at + self.gap;
            at
        };
        sleep_until(at).await;
    }
}

pub(crate) struct Permit<'a> {
    limiter: &'a Limiter,
    key: Key,
    bucket: Bucket,
    window: OwnedMutexGuard<Window>,
}

impl Permit<'_> {
    pub async fn ready(&self) {
        if self.window.remaining == 0 {
            sleep_until(self.window.reset).await;
        }
        self.limiter.turn().await;
    }

    pub fn update(&mut self, limits: Limits) {
        if let (Some(remaining), Some(after)) = (limits.remaining, limits.after) {
            self.window.remaining = remaining;
            self.window.reset = Instant::now() + after;
        }
        let Some(hash) = limits.bucket else {
            return;
        };
        let id = (hash, self.key.major);
        let mut shared = self.limiter.shared.lock().unwrap();
        match shared.get(&id) {
            Some(bucket) if !Arc::ptr_eq(bucket, &self.bucket) => {
                let bucket = bucket.clone();
                self.limiter
                    .routes
                    .lock()
                    .unwrap()
                    .insert(self.key.clone(), bucket);
            }
            Some(_) => {}
            None => {
                shared.insert(id, self.bucket.clone());
            }
        }
    }

    pub fn limit(&mut self, wait: Duration, global: bool) {
        let until = Instant::now() + wait;
        if global {
            let mut pace = self.limiter.pace.lock().unwrap();
            pace.next = pace.next.max(until);
        } else {
            self.window.remaining = 0;
            self.window.reset = until;
        }
    }

    pub fn invalid(&self) {
        self.limiter.pace.lock().unwrap().count += 1;
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use super::*;

    const LONG: Duration = Duration::from_secs(3600);

    fn key(path: &'static str, major: u64) -> Key {
        Key {
            method: Method::GET,
            path,
            major,
        }
    }

    fn limits(bucket: Option<&str>, remaining: u32, secs: u64) -> Limits {
        Limits {
            bucket: bucket.map(str::to_owned),
            remaining: Some(remaining),
            after: Some(Duration::from_secs(secs)),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn exhausted() {
        let limiter = Limiter::new(40);
        let start = Instant::now();
        let mut permit = limiter.acquire(key("/a", 1)).await;
        permit.ready().await;
        permit.update(limits(None, 0, 5));
        drop(permit);
        limiter.acquire(key("/a", 1)).await.ready().await;
        assert!(start.elapsed() >= Duration::from_secs(5));
        assert!(start.elapsed() < Duration::from_secs(6));
    }

    #[tokio::test(start_paused = true)]
    async fn remaining() {
        let limiter = Limiter::new(40);
        let start = Instant::now();
        let mut permit = limiter.acquire(key("/a", 1)).await;
        permit.ready().await;
        permit.update(limits(None, 3, 5));
        drop(permit);
        limiter.acquire(key("/a", 1)).await.ready().await;
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn serial() {
        let limiter = Limiter::new(40);
        let held = limiter.acquire(key("/a", 1)).await;
        assert!(timeout(LONG, limiter.acquire(key("/a", 1))).await.is_err());
        assert!(timeout(LONG, limiter.acquire(key("/a", 2))).await.is_ok());
        assert!(timeout(LONG, limiter.acquire(key("/b", 1))).await.is_ok());
        drop(held);
        assert!(timeout(LONG, limiter.acquire(key("/a", 1))).await.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn shared() {
        let limiter = Limiter::new(40);
        for (path, major) in [("/a", 1), ("/b", 1), ("/b", 2)] {
            let mut permit = limiter.acquire(key(path, major)).await;
            permit.update(limits(Some("hash"), 1, 1));
        }
        let held = limiter.acquire(key("/a", 1)).await;
        assert!(timeout(LONG, limiter.acquire(key("/b", 1))).await.is_err());
        assert!(timeout(LONG, limiter.acquire(key("/b", 2))).await.is_ok());
        drop(held);
    }

    #[tokio::test(start_paused = true)]
    async fn paced() {
        let limiter = Limiter::new(10);
        let start = Instant::now();
        for major in 0..=10 {
            limiter.acquire(key("/a", major)).await.ready().await;
        }
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn limited() {
        let limiter = Limiter::new(40);
        let start = Instant::now();
        let mut permit = limiter.acquire(key("/a", 1)).await;
        permit.limit(Duration::from_secs(30), false);
        drop(permit);
        limiter.acquire(key("/b", 1)).await.ready().await;
        assert!(start.elapsed() < Duration::from_secs(1));
        limiter.acquire(key("/a", 1)).await.ready().await;
        assert!(start.elapsed() >= Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn global() {
        let limiter = Limiter::new(40);
        let start = Instant::now();
        let mut permit = limiter.acquire(key("/a", 1)).await;
        permit.limit(Duration::from_secs(30), true);
        drop(permit);
        limiter.acquire(key("/b", 2)).await.ready().await;
        assert!(start.elapsed() >= Duration::from_secs(30));
    }

    #[tokio::test(start_paused = true)]
    async fn budget() {
        let limiter = Limiter::new(40);
        let start = Instant::now();
        let permit = limiter.acquire(key("/a", 1)).await;
        for _ in 0..CAP {
            permit.invalid();
        }
        permit.ready().await;
        assert!(start.elapsed() >= WINDOW);
        let mark = Instant::now();
        permit.ready().await;
        assert!(mark.elapsed() < Duration::from_secs(1));
    }
}
