use crate::{
    diagnostics::RefreshIssue,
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
    time::Duration,
};
use tokio::sync::{broadcast, OnceCell, Semaphore};

#[derive(Debug)]
struct Rejected(&'static str, u16);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Rejected {}

fn response_issue(res: &reqwest::Response) -> &'static str {
    let code = res.status().as_u16();
    if code == 401 {
        return "unauthorized";
    }
    if code == 403 {
        return "forbidden";
    }
    if res.status().is_redirection() {
        let login = res
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| url::Url::parse(ORIGIN).ok()?.join(value).ok())
            .is_some_and(|url| {
                url.scheme() == "https"
                    && (url.host_str() == Some("login.microsoftonline.com")
                        || (url.origin().ascii_serialization() == ORIGIN
                            && matches!(
                                url.path().split('/').nth(1),
                                Some("login" | "saml" | "logout")
                            )))
            });
        return if login { "login_redirect" } else { "redirect" };
    }
    if res.status().is_server_error() {
        "server_error"
    } else {
        "http"
    }
}

fn deletes_session(h: &HeaderMap) -> bool {
    h.get_all(SET_COOKIE).iter().any(|header| {
        let Ok(raw) = header.to_str() else {
            return true;
        };
        deletes_session_line(raw)
    })
}
fn deletes_session_line(raw: &str) -> bool {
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
                (key.eq_ignore_ascii_case("max-age") && value.parse::<i64>().is_ok_and(|v| v <= 0))
                    || (key.eq_ignore_ascii_case("expires")
                        && httpdate::parse_http_date(value)
                            .map_or(true, |date| date <= std::time::SystemTime::now()))
            })
        }))
}

// Cookies travel only with this live response. Concurrent waiters consume
// the cookie list once. SQLite, response headers and diagnostics exclude it.
#[derive(Clone)]
pub struct Live {
    pub entry: Entry,
    cookies: Arc<Mutex<Vec<String>>>,
    epoch: u64,
}
impl Live {
    pub fn take_cookies(&self) -> Vec<String> {
        std::mem::take(&mut *self.cookies.lock())
    }
}
type Miss = Arc<OnceCell<Option<Live>>>;
#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub key: String,
    pub url: String,
    pub course_id: Option<String>,
    pub tier: Tier,
    pub status: &'static str,
}
mod readings;
pub struct Engine {
    readings: Mutex<Option<readings::Index>>,
    pub db: Archive,
    pub diagnostics: crate::diagnostics::Diagnostics,
    pub(crate) client: Client,
    running: Mutex<HashSet<String>>,
    // A denied GraphQL refresh is never retried. Future user-initiated
    // reads of this operation use Canvas's original WebView request.
    forbidden_graphql: Mutex<HashSet<(u64, String)>>,
    cold: Mutex<HashMap<(u64, String, String), Miss>>,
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
    session: String,
    cookie: String,
    headers: Headers,
}
impl Request {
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
            readings: Mutex::default(),
            client,
            running: Mutex::default(),
            forbidden_graphql: Mutex::default(),
            cold: Mutex::default(),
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
        let epoch = self.db.generation();
        let owner = self.db.account(&scope).unwrap_or_else(|| scope.clone());
        let key = format!("{}:{}", owner, route.key());
        Some(Request {
            route,
            key,
            cookie,
            headers,
            session: scope,
            epoch,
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
                *self.readings.lock() = None;
                d.session_stale.fetch_add(1, Relaxed);
            }
            "refresh-failed" => {
                d.refresh_failed.fetch_add(1, Relaxed);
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
    fn refresh_issue(&self, r: &Request, reason: &'static str, http: Option<u16>) {
        if r.epoch != self.db.generation() {
            return;
        }
        if r.route.tier == Tier::ApiGraphql && http == Some(403) {
            let mut denied = self.forbidden_graphql.lock();
            denied.retain(|(epoch, _)| *epoch == self.db.generation());
            denied.insert((r.epoch, r.key.clone()));
        }
        self.diagnostics.issue(RefreshIssue {
            tier: r.route.tier,
            reason,
            http,
        });
        let status = match reason {
            "unauthorized" | "login_redirect" | "session_ended" => "session_stale",
            "offline" => "offline",
            "archive" => "archive-error",
            _ => "refresh-failed",
        };
        self.notify(r, status);
    }
    pub fn requires_browser(&self, r: &Request) -> bool {
        r.route.tier == Tier::ApiGraphql
            && self
                .forbidden_graphql
                .lock()
                .contains(&(r.epoch, r.key.clone()))
    }
    pub fn lookup(&self, r: &Request) -> Result<Option<Entry>> {
        ensure!(self.db.generation() == r.epoch, "invalidated");
        let key = self
            .db
            .account(&r.session)
            .map(|a| format!("{a}:{}", r.route.key()));
        let entry = self.db.get(key.as_deref().unwrap_or(&r.key))?;
        ensure!(self.db.generation() == r.epoch, "invalidated");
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
    // Called only with native HTTP bytes. Never trust an IPC-supplied user ID.
    fn store_live(&self, r: &Request, entry: &Entry, cookies: &[String]) -> Result<u64> {
        let owner = if r.route.tier == Tier::UiHtml {
            crate::diff::account(&entry.body)
        } else {
            None
        }
        .or_else(|| self.db.account(&r.session));
        if let Some(owner) = owner {
            let refreshed = r.route.refreshed_scope(&r.cookie, cookies);
            let epoch = self
                .db
                .bind(r.epoch, &owner, &r.session, refreshed.as_deref())?;
            let key = format!("{owner}:{}", r.route.key());
            self.db.put(epoch, &key, &r.route, entry)?;
            Ok(epoch)
        } else {
            self.archive(r, entry)?;
            Ok(r.epoch)
        }
    }
    pub fn observe_response(&self, r: &Request, entry: &Entry, cookies: &[String]) -> Result<()> {
        ensure!(
            !cookies.iter().any(|c| deletes_session_line(c)),
            "session ended"
        );
        self.store_live(r, entry, cookies).map(|_| ())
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
            return Err(Rejected(response_issue(&res), res.status().as_u16()).into());
        }
        if r.route.local() && deletes_session(res.headers()) {
            self.diagnostics.rejected_response.fetch_add(1, Relaxed);
            return Err(Rejected("session_ended", 200).into());
        }
        Ok(res)
    }
    async fn load(&self, r: &Request) -> Result<Entry> {
        self.decode(r, self.success(r).await?, MAX_BODY).await
    }
    async fn load_miss(&self, r: &Request) -> Result<(Entry, Vec<String>)> {
        let res = self.success(r).await?;
        let cookies = if r.route.local() {
            res.headers()
                .get_all(SET_COOKIE)
                .iter()
                .map(|v| v.to_str().map(str::to_owned))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            vec![]
        };
        if !cookies.is_empty() {
            self.diagnostics.cookie_response.fetch_add(1, Relaxed);
            if r.route.tier == Tier::UiHtml {
                self.diagnostics.page_cookie.fetch_add(1, Relaxed);
            }
            if r.route.tier == Tier::ApiRest {
                self.diagnostics.api_cookie.fetch_add(1, Relaxed);
            }
        }
        Ok((self.decode(r, res, MAX_BODY).await?, cookies))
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
        let reason = if !route.tier.ui()
            && headers
                .get("content-type")
                .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"))
        {
            "unexpected_html"
        } else {
            "validation"
        };
        tokio::task::spawn_blocking(move || Entry::validate(&route, 200, headers, bytes))
            .await?
            .map_err(|_| {
                self.diagnostics.rejected_response.fetch_add(1, Relaxed);
                Rejected(reason, 200).into()
            })
    }
    pub async fn fetch_and_cache(self: &Arc<Self>, r: Request) -> Result<Live> {
        ensure!(
            r.route.tier != Tier::ApiGraphql && r.epoch == self.db.generation(),
            "browser only"
        );
        let key = (r.epoch, r.session.clone(), r.key.clone());
        let shared = self.cold.lock().entry(key.clone()).or_default().clone();
        let result = shared
            .get_or_init(|| async {
                let (entry, cookies) = self.load_miss(&r).await.ok()?;
                let this = self.clone();
                let copy = entry.clone();
                let lines = cookies.clone();
                let permit = (r.route.tier == Tier::UiAsset && cookies.is_empty())
                    .then(|| self.asset_writes.clone().try_acquire_owned().ok())
                    .flatten();
                let wait = permit.is_none();
                let write = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let result = this.store_live(&r, &copy, &lines);
                    if result.is_err() {
                        this.diagnostics.archive_error.fetch_add(1, Relaxed);
                    }
                    result
                });
                let epoch = if wait {
                    write.await.ok()?.unwrap_or(key.0)
                } else {
                    key.0
                };
                Some(Live {
                    entry,
                    cookies: Arc::new(Mutex::new(cookies)),
                    epoch,
                })
            })
            .await
            .clone();
        let mut cold = self.cold.lock();
        if cold
            .get(&key)
            .is_some_and(|cell| Arc::ptr_eq(cell, &shared))
        {
            cold.remove(&key);
        }
        let live = result.ok_or_else(|| anyhow::anyhow!("use browser"))?;
        ensure!(live.epoch == self.db.generation(), "invalidated");
        Ok(live)
    }
    pub async fn revalidate(self: &Arc<Self>, r: Request) {
        if r.route.tier == Tier::UiAsset
            || r.epoch != self.db.generation()
            || self.requires_browser(&r)
        {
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
                if r.route.tier == Tier::UiHtml {
                    // HTML can change on every visit due to nonces. Replace the
                    // complete body + CSP for next time, without reload events.
                    let result = tokio::task::spawn_blocking(move || -> Result<()> {
                        if let Some(expected) = this.db.account(&req.session) {
                            if crate::diff::account(&entry.body).as_ref() != Some(&expected) {
                                return Err(Rejected("identity_unverified", 200).into());
                            }
                        }
                        if let Some(next) = &entry.version {
                            if this
                                .db
                                .get(&req.key)?
                                .and_then(|e| e.version)
                                .is_some_and(|old| old != *next)
                            {
                                this.db.pending(req.epoch, next)?;
                                this.notify(&req, "ui-pending");
                            }
                        }
                        this.store_live(&req, &entry, &[])?;
                        Ok(())
                    })
                    .await;
                    match result {
                        Ok(Ok(())) => self.notify(&r, "synced"),
                        Ok(Err(e)) if e.is::<Rejected>() => {
                            self.refresh_issue(&r, "identity_unverified", Some(200))
                        }
                        _ => self.refresh_issue(&r, "archive", Some(200)),
                    }
                    return;
                }
                let result = tokio::task::spawn_blocking(move || this.archive(&req, &entry)).await;
                match result {
                    Ok(Ok(true)) => self.notify(&r, "data-updated"),
                    Ok(Ok(false)) => self.notify(&r, "synced"),
                    _ => self.refresh_issue(&r, "archive", Some(200)),
                }
            }
            Err(e) => {
                let offline = e
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(|x| x.is_connect() || x.is_timeout());
                if let Some(Rejected(reason, http)) = e.downcast_ref::<Rejected>() {
                    self.refresh_issue(&r, reason, Some(*http));
                } else {
                    self.refresh_issue(&r, if offline { "offline" } else { "request" }, None);
                }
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
