//! Short-lived, one-use Android navigation responses. Unlike a foreground miss,
//! these independent GETs cannot set cookies in the live WebView or on replay.
use super::*;
use reqwest::header::CACHE_CONTROL;

const TTL: Duration = Duration::from_secs(60);
const MAX_HTML: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Pages {
    // Exactly two destinations. Never keep a cookie or a request here.
    slots: [Option<Slot>; 2],
}
struct Slot {
    key: String,
    epoch: u64,
    started: Instant,
    token: Arc<()>,
    result: Result<Entry, &'static str>,
}
fn slot(r: &Request) -> Option<usize> {
    if !r.route.quick_navigation() {
        return None;
    }
    match r.route.url.path() {
        "/" => Some(0),
        "/calendar" => Some(1),
        _ => None,
    }
}

impl Engine {
    pub fn clear_prepared(&self) {
        *self.prepared.lock() = Pages::default();
    }

    pub(crate) async fn prepare_page(self: &Arc<Self>, r: Request) {
        let Some(index) = slot(&r) else { return };
        if self.db.generation() != r.epoch {
            return;
        }
        let token = Arc::new(());
        {
            let mut pages = self.prepared.lock();
            let current = &mut pages.slots[index];
            if current.as_ref().is_some_and(|s| {
                s.key == r.key
                    && s.epoch == r.epoch
                    && s.started.elapsed() < TTL
                    && (s.result.is_ok() || matches!(s.result, Err("Pending")))
            }) {
                return;
            }
            *current = Some(Slot {
                key: r.key.clone(),
                epoch: r.epoch,
                started: Instant::now(),
                token: token.clone(),
                result: Err("Pending"),
            });
        }
        let result = self.fetch_page(&r).await;
        let mut pages = self.prepared.lock();
        if let Some(s) = &mut pages.slots[index] {
            if Arc::ptr_eq(&s.token, &token) && self.db.generation() == r.epoch {
                s.result = result;
                if s.result.is_ok() {
                    // Drop private bytes even if the user never taps the link.
                    let remaining = TTL.saturating_sub(s.started.elapsed());
                    let weak = Arc::downgrade(self);
                    tokio::spawn(async move {
                        tokio::time::sleep(remaining).await;
                        if let Some(engine) = weak.upgrade() {
                            let mut pages = engine.prepared.lock();
                            if let Some(slot) = &mut pages.slots[index] {
                                if Arc::ptr_eq(&slot.token, &token) {
                                    slot.result = Err("Expired");
                                }
                            }
                        }
                    });
                }
            }
        }
    }

    async fn fetch_page(&self, r: &Request) -> Result<Entry, &'static str> {
        let res = self.send(r).await.map_err(|_| "Network error")?;
        if res.status().is_redirection() {
            return Err("Redirect");
        }
        if res.status() != 200 {
            return Err("HTTP error");
        }
        if deletes_session(res.headers()) {
            return Err("Session ended");
        }
        if res.headers().get_all(CACHE_CONTROL).iter().any(|h| {
            h.to_str()
                .map_or(true, |v| v.to_ascii_lowercase().contains("no-store"))
        }) {
            return Err("No-store");
        }
        // decode preserves CSP and all policy headers, strips Set-Cookie,
        // enforces HTML MIME and rejects sign-in/SSO and attachment bodies.
        let entry = self
            .decode(r, res, MAX_HTML)
            .await
            .map_err(|_| "Rejected")?;
        let body = std::str::from_utf8(&entry.body).map_err(|_| "Rejected")?;
        if !body.split("\"current_user_id\"").skip(1).any(|tail| {
            tail.trim_start().strip_prefix(':').is_some_and(|v| {
                v.trim_start()
                    .trim_start_matches('"')
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_digit)
            })
        }) {
            return Err("No user");
        }
        Ok(entry)
    }

    // The real top-level GET is never held up by this work. A tap that
    // outruns a request also invalidates its late completion.
    pub(crate) fn take_page(&self, r: &Request) -> Result<Entry, &'static str> {
        let index = slot(r).ok_or("Skipped")?;
        let s = self.prepared.lock().slots[index].take().ok_or("Cold")?;
        if s.epoch != r.epoch || self.db.generation() != r.epoch {
            return Err("Cleared");
        }
        if s.key != r.key {
            return Err("Session changed");
        }
        if s.started.elapsed() >= TTL {
            return Err("Expired");
        }
        s.result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::get,
        Router,
    };
    use std::sync::atomic::AtomicUsize;
    const SHELL: &str =
        r#"<div class="ic-app"></div><script>ENV={"current_user_id":"42"}</script>"#;

    async fn setup() -> (Arc<Engine>, Arc<AtomicUsize>, tempfile::TempDir) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let app = Router::new().route(
            "/",
            get(move |headers: HeaderMap| {
                count.fetch_add(1, Relaxed);
                async move {
                    let mut status = StatusCode::OK;
                    let mut cache = "private, max-age=0";
                    let mut cookie = "canvas_session=refreshed; HttpOnly; Secure";
                    let mut mime = "text/html";
                    let mut body = SHELL;
                    match headers["cookie"]
                        .to_str()
                        .unwrap()
                        .strip_prefix("canvas_session=")
                        .unwrap()
                    {
                        "redirect" => status = StatusCode::FOUND,
                        "denied" => status = StatusCode::FORBIDDEN,
                        "private" => cache = "private, NO-STORE",
                        "logout" => cookie = "canvas_session=gone; Max-Age=0",
                        "expired" => {
                            cookie = "canvas_session=ended; Expires=Fri, 01 Jan 2021 00:00:00 GMT"
                        }
                        "login" => body = r#"<div class="ic-app"><input type="password"></div>"#,
                        "anonymous" => body = r#"<div class="ic-app"></div>"#,
                        "pending" => tokio::time::sleep(Duration::from_millis(75)).await,
                        "events" => {
                            mime = "application/json";
                            body = r#"while(1);[{"id":1}]"#;
                        }
                        _ => {}
                    }
                    (
                        status,
                        [
                            ("set-cookie", cookie),
                            ("cache-control", cache),
                            ("content-type", mime),
                            ("content-security-policy", "script-src 'self'"),
                        ],
                        body,
                    )
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let mut engine =
            Engine::new(Archive::open(dir.path().join("db"), crate::Limits::default()).unwrap())
                .unwrap();
        engine.client = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .build()
            .unwrap();
        engine.mock = Some(format!("http://{addr}/").parse().unwrap());
        (Arc::new(engine), calls, dir)
    }
    fn request(e: &Engine, path: &str, session: &str) -> Request {
        e.prepare(
            Route::classify("GET", &format!("{ORIGIN}{path}"), None).unwrap(),
            format!("canvas_session={session}"),
            Headers::new(),
        )
        .unwrap()
    }
    #[tokio::test]
    async fn repeat_navigation_uses_one_get_per_page_and_cannot_replay_cookies() {
        let (e, calls, _tmp) = setup().await;
        for path in ["/", "/calendar"] {
            let r = request(&e, path, "one");
            tokio::join!(e.prepare_page(r.clone()), e.prepare_page(r.clone()));
            assert!(e.lookup(&r).unwrap().is_none());
            assert_eq!(e.db.stats().unwrap().ui_bytes, 0);
            let entry = e.take_page(&r).unwrap();
            assert_eq!(entry.body, SHELL);
            assert_eq!(
                entry.headers["content-security-policy"],
                "script-src 'self'"
            );
            assert!(!entry.headers.contains_key("set-cookie"));
            assert_eq!(e.take_page(&r).unwrap_err(), "Cold");
        }
        assert_eq!(calls.load(Relaxed), 2);
    }
    #[tokio::test]
    async fn unsafe_or_stale_documents_go_live() {
        let (e, calls, _tmp) = setup().await;
        for (session, reason) in [
            ("private", "No-store"),
            ("redirect", "Redirect"),
            ("denied", "HTTP error"),
            ("anonymous", "No user"),
            ("login", "Rejected"),
            ("logout", "Session ended"),
            ("expired", "Session ended"),
        ] {
            let r = request(&e, "/", session);
            e.prepare_page(r.clone()).await;
            assert_eq!(e.take_page(&r).unwrap_err(), reason);
        }
        let a = request(&e, "/calendar", "a");
        e.prepare_page(a.clone()).await;
        assert_eq!(
            e.take_page(&request(&e, "/calendar", "b")).unwrap_err(),
            "Session changed"
        );
        e.prepare_page(a.clone()).await;
        e.prepared.lock().slots[1].as_mut().unwrap().started -= TTL;
        assert_eq!(e.take_page(&a).unwrap_err(), "Expired");
        e.prepare_page(a.clone()).await;
        e.db.clear_all().unwrap();
        assert_eq!(e.take_page(&a).unwrap_err(), "Cleared");
        let n = calls.load(Relaxed);
        for path in ["/courses", "/?view=foo", "/api/v1/courses"] {
            e.prepare_page(request(&e, path, "a")).await;
        }
        assert_eq!(calls.load(Relaxed), n);
    }
    #[tokio::test]
    async fn tap_during_preparation_never_waits_or_resurrects_a_late_response() {
        let (e, calls, _tmp) = setup().await;
        for clear in [false, true] {
            let r = request(&e, "/", "pending");
            let start = calls.load(Relaxed);
            let ((), ()) = tokio::join!(e.prepare_page(r.clone()), async {
                tokio::time::timeout(Duration::from_secs(2), async {
                    while calls.load(Relaxed) == start {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                if clear {
                    e.clear_prepared()
                } else {
                    assert_eq!(e.take_page(&r).unwrap_err(), "Pending")
                }
            });
            assert_eq!(e.take_page(&r).unwrap_err(), "Cold");
        }
    }
    #[tokio::test]
    async fn event_cookie_handoff_validates_in_background_without_reissuing_a_get() {
        let (e, calls, _tmp) = setup().await;
        let r = request(&e, "/api/v1/calendar_events?page=1", "events");
        assert!(e.foreground_miss(r.clone()).await.is_none());
        let entry = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(entry) = e.lookup(&r).unwrap() {
                    return entry;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(entry.body, r#"while(1);[{"id":1}]"#);
        assert!(!entry.headers.contains_key("set-cookie"));
        assert!(e
            .lookup(&request(&e, "/api/v1/calendar_events?page=2", "events"))
            .unwrap()
            .is_none());
        assert_eq!(calls.load(Relaxed), 1);
    }
}
