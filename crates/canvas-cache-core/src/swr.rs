use crate::{
    diff::{Entry, MAX_BODY, RESPONSE_HEADERS},
    Archive, Headers, Route, Tier, ORIGIN,
};
use anyhow::{ensure, Result};
use parking_lot::Mutex;
use reqwest::{
    header::{HeaderMap, SET_COOKIE},
    redirect::Policy,
    Client,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    sync::{atomic::Ordering::Relaxed, Arc},
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, OnceCell, Semaphore};

#[cfg(any(test, target_os = "android"))]
mod navigation;

// Decline any session deletion. A background request has a private cookie
// snapshot, never a cookie jar. Normal refresh headers are discarded entirely.
fn deletes_session(h: &HeaderMap) -> bool {
    h.get_all(SET_COOKIE).iter().any(|header| {
        let Ok(raw) = header.to_str() else {
            return true;
        };
        let mut parts = raw.split(';').map(str::trim);
        let Some((name, value)) = parts.next().and_then(|s| s.split_once('=')) else {
            return true;
        };
        matches!(
            name,
            "canvas_session"
                | "__Host-canvas_session"
                | "_normandy_session"
                | "_legacy_normandy_session"
        ) && (value.trim_matches('"').is_empty()
            || parts.any(|p| {
                p.split_once('=').is_some_and(|(key, value)| {
                    (key.eq_ignore_ascii_case("max-age")
                        && value.parse::<i64>().is_ok_and(|v| v <= 0))
                        || (key.eq_ignore_ascii_case("expires")
                            && httpdate::parse_http_date(value)
                                .map_or(true, |date| date <= std::time::SystemTime::now()))
                })
            }))
    })
}

type Miss = Arc<OnceCell<Option<Entry>>>;
#[derive(Default)]
struct ColdReads {
    active: HashMap<(u64, String), Miss>,
    // If a response needs the browser (e.g. Set-Cookie), avoid probing
    // it with reqwest on every visit. Scope by session and cache epoch.
    bypass: HashMap<(u64, String), Instant>,
}

impl ColdReads {
    fn remember(&mut self, key: (u64, String)) {
        if self.bypass.len() >= 256 {
            self.bypass.clear();
        }
        self.bypass.insert(key, Instant::now());
    }
    fn eligible(&self, key: &(u64, String)) -> bool {
        self.bypass
            .get(key)
            .is_none_or(|time| time.elapsed() >= Duration::from_secs(90))
    }
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub key: String,
    pub url: String,
    pub course_id: Option<String>,
    pub tier: Tier,
    pub status: &'static str,
}
pub struct Engine {
    pub db: Archive,
    pub diagnostics: crate::diagnostics::Diagnostics,
    pub(crate) client: Client,
    running: Mutex<HashSet<String>>,
    cold: Mutex<ColdReads>,
    #[cfg(any(test, target_os = "android"))]
    prepared: Mutex<navigation::Pages>,
    asset_writes: Arc<Semaphore>,
    events: broadcast::Sender<Event>,
    #[cfg(test)]
    pub(crate) mock: Option<url::Url>,
}
#[derive(Clone)]
pub struct Request {
    pub route: Route,
    pub epoch: u64,
    key: String,
    cookie: String,
    headers: Headers,
}
impl Request {
    // Canvas can send several date ranges at once. Only share a browser
    // fallback decision, never cache keys, in-flight reads, or event data.
    fn calendar_fallback(&self) -> Option<(u64, String)> {
        if self.route.tier != Tier::ApiRest || self.route.url.path() != "/api/v1/calendar_events" {
            return None;
        }
        let (scope, _) = self.key.split_once(':')?;
        Some((self.epoch, format!("{scope}:calendar-needs-browser")))
    }
    pub fn storage_key(&self) -> &str {
        &self.key
    }
}
struct Lease<'a>(&'a Engine, String);
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.0.running.lock().remove(&self.1);
    }
}
impl Engine {
    pub fn new(db: Archive) -> Result<Self> {
        let client = Client::builder()
            .redirect(Policy::none())
            .https_only(true)
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            db,
            diagnostics: Default::default(),
            client,
            running: Mutex::default(),
            cold: Mutex::default(),
            #[cfg(any(test, target_os = "android"))]
            prepared: Mutex::default(),
            asset_writes: Arc::new(Semaphore::new(4)),
            events: broadcast::channel(128).0,
            #[cfg(test)]
            mock: None,
        })
    }
    pub fn prepare(&self, route: Route, mut cookie: String, headers: Headers) -> Option<Request> {
        if !route.accepts(&headers) {
            self.diagnostics.headers.fetch_add(1, Relaxed);
            return None;
        }
        if !route.local() {
            cookie.clear()
        }
        let Some(scope) = route.scope(&cookie) else {
            self.diagnostics.no_session.fetch_add(1, Relaxed);
            return None;
        };
        let key = format!("{}:{}", scope, route.key());
        Some(Request {
            route,
            key,
            cookie,
            headers,
            epoch: self.db.generation(),
        })
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    fn notify(&self, r: &Request, status: &'static str) {
        if r.epoch != self.db.generation() {
            return;
        }
        let d = &self.diagnostics;
        match status {
            "offline" => {
                d.offline.fetch_add(1, Relaxed);
            }
            "session_stale" => {
                d.session_stale.fetch_add(1, Relaxed);
            }
            "archive-error" => {
                d.archive_error.fetch_add(1, Relaxed);
            }
            _ => {}
        }
        let _ = self.events.send(Event {
            key: r.route.key.clone(),
            url: r.route.url().to_owned(),
            tier: r.route.tier,
            course_id: r.route.course.clone(),
            status,
        });
    }
    pub fn lookup(&self, r: &Request) -> Result<Option<Entry>> {
        ensure!(self.db.generation() == r.epoch, "invalidated");
        let entry = if r.route.calendar() {
            self.db.calendar(&r.key)
        } else {
            self.db.get(&r.key)?
        };
        let counter = if entry.is_some() {
            &self.diagnostics.hits
        } else {
            &self.diagnostics.misses
        };
        counter.fetch_add(1, Relaxed);
        Ok(entry)
    }
    pub fn archive(&self, r: &Request, entry: &Entry) -> Result<bool> {
        self.db.put(r.epoch, &r.key, &r.route, entry)
    }
    // Pass only a typed, allowlisted request. Credentials are never forwarded to asset CDNs.
    async fn send(&self, r: &Request) -> Result<reqwest::Response> {
        let url = r.route.url.clone();
        #[cfg(test)]
        let url = self.mock.clone().unwrap_or(url);
        let mut request = if let Some(body) = &r.route.body {
            self.client
                .post(url)
                .header("content-type", "application/json")
                .header("origin", ORIGIN)
                .body(body.clone())
        } else {
            self.client.get(url)
        };
        if r.route.local() {
            request = request.header("cookie", &r.cookie);
            for (k, v) in &r.headers {
                if matches!(
                    k.to_ascii_lowercase().as_str(),
                    "accept"
                        | "x-csrf-token"
                        | "x-requested-with"
                        | "accept-language"
                        | "user-agent"
                ) {
                    request = request.header(k, v);
                }
            }
        } else {
            request = request.header("origin", ORIGIN);
        }
        Ok(request.send().await?)
    }
    async fn success(&self, r: &Request) -> Result<reqwest::Response> {
        let res = self.send(r).await?;
        if res.status() != 200 {
            self.diagnostics.rejected_response.fetch_add(1, Relaxed);
            anyhow::bail!("non-success or redirect");
        }
        Ok(res)
    }
    async fn load(&self, r: &Request) -> Result<Entry> {
        self.decode(r, self.success(r).await?, MAX_BODY).await
    }
    async fn load_miss(self: &Arc<Self>, r: &Request) -> Result<Entry> {
        let res = self.success(r).await?;
        // Android must let WebView process cookie-setting responses on the native path.
        if res.headers().contains_key("set-cookie") {
            self.diagnostics.cookie_response.fetch_add(1, Relaxed);
            if r.route.quick_navigation() {
                self.diagnostics.page_cookie.fetch_add(1, Relaxed);
            } else if r.route.tier == Tier::ApiRest {
                self.diagnostics.api_cookie.fetch_add(1, Relaxed);
                if let Some(key) = r.calendar_fallback() {
                    self.cold.lock().remember(key);
                    // Preserve a usable Events response for the next visit.
                    // This consumes bytes already requested, never sends a retry.
                    if !deletes_session(res.headers()) {
                        let engine = self.clone();
                        let request = r.clone();
                        tokio::spawn(async move {
                            if let Ok(entry) = engine.decode(&request, res, MAX_BODY).await {
                                let _ = tokio::task::spawn_blocking(move || {
                                    engine.archive(&request, &entry)
                                })
                                .await;
                            }
                        });
                    }
                }
            }
            anyhow::bail!("requires browser")
        }
        self.decode(r, res, MAX_BODY).await
    }
    async fn decode(&self, r: &Request, mut res: reqwest::Response, limit: usize) -> Result<Entry> {
        let mut headers = Headers::new();
        for &h in RESPONSE_HEADERS {
            let vals = res
                .headers()
                .get_all(h)
                .iter()
                .map(|v| v.to_str())
                .collect::<Result<Vec<_>, _>>()?;
            if !vals.is_empty() {
                headers.insert(h.to_string(), vals.join(", "));
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await? {
            ensure!(bytes.len() + chunk.len() <= limit, "oversize");
            bytes.extend_from_slice(&chunk);
        }
        let route = r.route.clone();
        tokio::task::spawn_blocking(move || Entry::validate(&route, 200, headers, bytes))
            .await?
            .inspect_err(|_| {
                self.diagnostics.rejected_response.fetch_add(1, Relaxed);
            })
    }
    // A foreground WebView navigation must never queue behind an HTML probe.
    // WebView owns the live load, including any cookie changes or redirects.
    #[cfg(any(test, target_os = "android"))]
    pub(crate) async fn foreground_miss(self: &Arc<Self>, r: Request) -> Option<Entry> {
        if r.route.quick_navigation() {
            self.diagnostics.browser.fetch_add(1, Relaxed);
            return None;
        }
        self.fetch_and_cache(r).await.ok()
    }

    pub async fn fetch_and_cache(self: &Arc<Self>, r: Request) -> Result<Entry> {
        ensure!(
            r.route.tier != Tier::ApiGraphql && r.epoch == self.db.generation(),
            "browser only"
        );
        let key = (r.epoch, r.key.clone());
        let shared = {
            let mut cold = self.cold.lock();
            ensure!(
                cold.eligible(&key)
                    && r.calendar_fallback()
                        .as_ref()
                        .is_none_or(|k| cold.eligible(k)),
                "browser fallback"
            );
            cold.active.entry(key.clone()).or_default().clone()
        };
        let result = shared
            .get_or_init(|| async {
                let entry = self.load_miss(&r).await.ok()?;
                let this = self.clone();
                let copy = entry.clone();
                let permit = (r.route.tier == Tier::UiAsset)
                    .then(|| self.asset_writes.clone().try_acquire_owned().ok())
                    .flatten();
                let wait = permit.is_none();
                let write = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    this.archive(&r, &copy)
                });
                // Hand validated scripts and styles to WebView without waiting
                // on the writer. Keep tab data available before finishing warmup.
                if wait {
                    let _ = write.await;
                }
                Some(entry)
            })
            .await
            .clone();
        let mut cold = self.cold.lock();
        if cold
            .active
            .get(&key)
            .is_some_and(|cell| Arc::ptr_eq(cell, &shared))
        {
            cold.active.remove(&key);
            if result.is_none() {
                cold.remember(key.clone());
            }
        }
        ensure!(key.0 == self.db.generation(), "invalidated");
        result.ok_or_else(|| anyhow::anyhow!("use browser"))
    }
    pub async fn revalidate(self: &Arc<Self>, r: Request) {
        if r.route.tier.ui() || r.epoch != self.db.generation() {
            return;
        }
        if !self.running.lock().insert(r.key.clone()) {
            return;
        }
        let _lease = Lease(self, r.key.clone());
        match self.load(&r).await {
            Ok(entry) => {
                let this = self.clone();
                let req = r.clone();
                let result = tokio::task::spawn_blocking(move || this.archive(&req, &entry)).await;
                match result {
                    Ok(Ok(true)) => self.notify(&r, "data-updated"),
                    Ok(Ok(false)) => self.notify(&r, "synced"),
                    _ => self.notify(&r, "archive-error"),
                }
            }
            Err(e) => {
                let offline = e
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(|x| x.is_connect() || x.is_timeout());
                self.notify(&r, if offline { "offline" } else { "session_stale" })
            }
        }
    }
    pub async fn check_ui(&self, r: Request) -> Result<bool> {
        ensure!(r.route.tier == Tier::UiHtml, "expected HTML");
        let old = self.lookup(&r)?.and_then(|e| e.version);
        let new = self
            .load(&r)
            .await?
            .version
            .ok_or_else(|| anyhow::anyhow!("no bundles"))?;
        if old.as_deref().is_some_and(|v| v != new) {
            self.db.pending(r.epoch, &new)?;
            self.notify(&r, "ui-pending");
            return Ok(true);
        }
        Ok(false)
    }
}
#[cfg(test)]
mod tests;
