use super::*;
use crate::Limits;
use axum::{
    http::{HeaderMap, StatusCode},
    routing::get,
    Router,
};
use std::sync::atomic::{AtomicUsize, Ordering};
#[tokio::test]
async fn revalidation_is_single_flight_and_refuses_login_redirect() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/",
        get(move |h: HeaderMap| {
            let n = count.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(h["cookie"], "canvas_session=example");
                assert_eq!(h["x-csrf-token"], "test");
                assert!(!h.contains_key("x-custom"));
                tokio::time::sleep(Duration::from_millis(50)).await;
                match n {
                    0 => (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        r#"while(1);{"a":1}"#,
                    ),
                    1 => (
                        StatusCode::FOUND,
                        [("location", "https://login.microsoftonline.com/")],
                        "",
                    ),
                    2 => (
                        StatusCode::OK,
                        [("content-type", "text/html")],
                        "<form>SSO</form>",
                    ),
                    3 => (
                        StatusCode::UNAUTHORIZED,
                        [("content-type", "application/json")],
                        "{}",
                    ),
                    4 => (
                        StatusCode::FORBIDDEN,
                        [("content-type", "application/json")],
                        "{}",
                    ),
                    5 => (
                        StatusCode::BAD_GATEWAY,
                        [("content-type", "application/json")],
                        "{}",
                    ),
                    6 => (
                        StatusCode::FOUND,
                        [("location", "/courses/45/pages/secret")],
                        "",
                    ),
                    _ => (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        r#"{"a": 1}"#,
                    ),
                }
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut e =
        Engine::new(Archive::open(dir.path().join("db"), Limits::default()).unwrap()).unwrap();
    e.client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .build()
        .unwrap();
    e.mock = Some(format!("http://{addr}/").parse().unwrap());
    let e = Arc::new(e);
    let route = Route::classify("GET", &format!("{ORIGIN}/api/v1/courses/45"), None).unwrap();
    let r = e
        .prepare(
            route,
            "canvas_session=example".into(),
            Headers::from([
                ("X-CSRF-Token".into(), "test".into()),
                ("X-Custom".into(), "ignore".into()),
            ]),
        )
        .unwrap();
    let mut events = e.subscribe();
    e.archive(
        &r,
        &Entry::validate(
            &r.route,
            200,
            Headers::from([("Content-Type".into(), "application/json".into())]),
            b"{}".to_vec(),
        )
        .unwrap(),
    )
    .unwrap();
    tokio::join!(
        e.revalidate(r.clone()),
        e.revalidate(r.clone()),
        e.revalidate(r.clone())
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let event = events.try_recv().unwrap();
    assert_eq!(event.status, "data-updated");
    assert_eq!(event.course_id.as_deref(), Some("45"));
    use crate::diagnostics::{Action, Page};
    e.diagnostics.run(Action::Begin { page: Page::Course });
    for (expected, reason, http) in [
        ("session_stale", "login_redirect", 302),
        ("refresh-failed", "unexpected_html", 200),
        ("session_stale", "unauthorized", 401),
        ("refresh-failed", "forbidden", 403),
        ("refresh-failed", "server_error", 502),
        ("refresh-failed", "redirect", 302),
    ] {
        e.revalidate(r.clone()).await;
        assert_eq!(events.try_recv().unwrap().status, expected);
        let report = e.diagnostics.run(Action::Read);
        assert_eq!(
            report["history"][0]["lastRefreshIssue"],
            serde_json::json!({
                "tier":"api_rest","reason":reason,"http":http
            })
        );
        assert!(!report.to_string().contains("secret"));
        assert_eq!(
            e.lookup(&r).unwrap().unwrap().body.as_ref(),
            br#"while(1);{"a":1}"#
        );
    }
    e.revalidate(r).await;
    assert_eq!(events.try_recv().unwrap().status, "synced");
    task.abort();
}

#[tokio::test]
async fn course_menu_shares_one_get_and_consumes_live_cookies_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/",
        get(move |h: HeaderMap| {
            let n = count.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(h["cookie"], "canvas_session=one");
                tokio::time::sleep(Duration::from_millis(40)).await;
                let mut headers = HeaderMap::new();
                headers.insert("content-type", "application/json".parse().unwrap());
                if n == 1 {
                    headers.insert(
                        "set-cookie",
                        "canvas_session=two; HttpOnly".parse().unwrap(),
                    );
                }
                (headers, r#"while(1);[{"id":"modules"}]"#)
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut e =
        Engine::new(Archive::open(dir.path().join("db"), Limits::default()).unwrap()).unwrap();
    e.client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .build()
        .unwrap();
    e.mock = Some(format!("http://{addr}/").parse().unwrap());
    let e = Arc::new(e);
    let request = || {
        let page = Route::classify("GET", &format!("{ORIGIN}/courses/45"), None).unwrap();
        let tabs = page.menu_read().unwrap();
        assert_eq!(tabs.url(), format!("{ORIGIN}/api/v1/courses/45/tabs"));
        e.prepare(tabs, "canvas_session=one".into(), Headers::new())
            .unwrap()
    };
    let (a, b) = tokio::join!(e.fetch_and_cache(request()), e.fetch_and_cache(request()));
    assert_eq!(a.unwrap().entry.body, b.unwrap().entry.body);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(e.lookup(&request()).unwrap().is_some());
    e.db.clear_api().unwrap();
    let (a, b) = tokio::join!(e.fetch_and_cache(request()), e.fetch_and_cache(request()));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.take_cookies().len() + b.take_cookies().len(), 1);
    assert!(a.take_cookies().is_empty());
    assert!(e.lookup(&request()).unwrap().is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    task.abort();
}

fn page(user: u64, text: &str) -> String {
    format!(
        r#"<html><head><script>window.ENV = {{"current_user_id":"{user}"}};</script></head><body class="ic-app">{text}</body></html>"#
    )
}
fn request(e: &Engine, path: &str, session: &str) -> Request {
    let route = Route::classify("GET", &format!("{ORIGIN}{path}"), None).unwrap();
    e.prepare(route, format!("canvas_session={session}"), Headers::new())
        .unwrap()
}
fn html(r: &Request, id: u64, content: &str) -> Entry {
    Entry::validate(
        &r.route,
        200,
        Headers::from([
            ("content-type".into(), "text/html".into()),
            ("cache-control".into(), "private, no-store".into()),
        ]),
        page(id, content).into_bytes(),
    )
    .unwrap()
}
#[tokio::test]
async fn first_get_persists_once_and_html_swr_refreshes_without_cookie_or_reload_replay() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/",
        get(move || {
            let n = count.fetch_add(1, Ordering::SeqCst);
            async move {
                let mut headers = HeaderMap::new();
                for (key, value) in [
                    ("content-type", "text/html"),
                    ("content-security-policy", "script-src 'self'"),
                    ("cache-control", "no-store, private"),
                    (
                        "set-cookie",
                        "canvas_session=renewed; HttpOnly; Secure; Path=/",
                    ),
                    (
                        "set-cookie",
                        "custom=private; Expires=Wed, 09 Jun 2038 10:18:14 GMT",
                    ),
                ] {
                    headers.append(key, value.parse().unwrap());
                }
                let mut status = StatusCode::OK;
                let body = match n {
                    0 => page(42, "first"),
                    1 => page(42, "fresh"),
                    2 => page(99, "other"),
                    3 => {
                        status = StatusCode::UNAUTHORIZED;
                        page(42, "denied")
                    }
                    4 => {
                        headers.append(
                            "set-cookie",
                            "canvas_session=gone; Max-Age=0".parse().unwrap(),
                        );
                        page(42, "expired")
                    }
                    _ => "<form id=\"login_form\"></form>".into(),
                };
                (status, headers, body)
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive");
    let open = || {
        let mut e = Engine::new(Archive::open(&path, Limits::default()).unwrap()).unwrap();
        e.client = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .build()
            .unwrap();
        e.mock = Some(format!("http://{addr}/").parse().unwrap());
        Arc::new(e)
    };
    let e = open();
    let r = request(&e, "/calendar", "initial");
    let live = e.fetch_and_cache(r.clone()).await.unwrap();
    let cookies = live.take_cookies();
    assert_eq!(cookies.len(), 2);
    assert!(cookies[1].contains("Wed, 09"));
    assert!(live.take_cookies().is_empty());
    assert_eq!(
        live.entry.headers["content-security-policy"],
        "script-src 'self'"
    );
    assert!(!live.entry.headers.contains_key("set-cookie"));
    drop(e);
    let e = open();
    let r = request(&e, "/calendar", "renewed");
    assert!(r.key.starts_with("user-"));
    for _ in 0..10 {
        assert_eq!(e.lookup(&r).unwrap().unwrap().body, page(42, "first"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(e
        .lookup(&request(&e, "/calendar", "unseen"))
        .unwrap()
        .is_none());
    let mut rx = e.subscribe();
    tokio::join!(e.revalidate(r.clone()), e.revalidate(r.clone()));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(rx.try_recv().unwrap().status, "synced");
    for expected in [
        "refresh-failed",
        "session_stale",
        "session_stale",
        "refresh-failed",
    ] {
        e.revalidate(r.clone()).await;
        assert_eq!(rx.try_recv().unwrap().status, expected);
        assert_eq!(e.lookup(&r).unwrap().unwrap().body, page(42, "fresh"));
    }
    assert!(e.fetch_and_cache(r).await.is_err());
    task.abort();
}
#[test]
fn durable_archive_survives_120_views_cookie_rotation_and_tiny_asset_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive");
    let open = || Engine::new(Archive::open(&path, Limits { ui: 8, api: 10000 }).unwrap()).unwrap();
    let e = open();
    for i in 1..=120 {
        let r = request(&e, &format!("/courses/{i}/modules"), "old");
        e.observe_response(&r, &html(&r, 42, "original"), &[])
            .unwrap();
    }
    let rest = request(&e, "/api/v1/calendar_events", "old");
    let data = Entry::validate(
        &rest.route,
        200,
        Headers::from([
            ("content-type".into(), "application/json".into()),
            ("cache-control".into(), "no-store".into()),
        ]),
        b"while(1);[]".to_vec(),
    )
    .unwrap();
    e.observe_response(
        &rest,
        &data,
        &["canvas_session=new; Path=/; Secure; HttpOnly".to_string()],
    )
    .unwrap();
    drop(e);
    let e = open();
    assert_eq!(request(&e, "/", "new").key, request(&e, "/", "old").key);
    assert_eq!(
        e.lookup(&request(&e, "/api/v1/calendar_events", "new"))
            .unwrap()
            .unwrap()
            .body,
        data.body
    );
    for i in 1..=120 {
        let r = request(&e, &format!("/courses/{i}/modules"), "new");
        assert_eq!(e.lookup(&r).unwrap().unwrap().body, page(42, "original"));
    }
    let r = request(&e, "/courses/3/modules", "new");
    e.observe_response(&r, &html(&r, 42, "replaced"), &[])
        .unwrap();
    assert_eq!(e.lookup(&r).unwrap().unwrap().body, page(42, "replaced"));
    e.db.clear_course("3").unwrap();
    assert!(e
        .lookup(&request(&e, "/courses/3/modules", "new"))
        .unwrap()
        .is_none());
    assert!(e
        .lookup(&request(&e, "/courses/2/modules", "new"))
        .unwrap()
        .is_some());
}
#[test]
fn identity_requires_trusted_bootstrap_and_account_switch_invalidates_late_work() {
    let dir = tempfile::tempdir().unwrap();
    let e = Engine::new(Archive::open(dir.path().join("db"), Limits::default()).unwrap()).unwrap();
    let a = request(&e, "/", "first");
    e.observe_response(&a, &html(&a, 42, "user one"), &[])
        .unwrap();
    let pending = request(&e, "/calendar", "first");
    assert!(e
        .prepare(a.route.clone(), String::new(), Headers::new())
        .is_none());
    let b = request(&e, "/", "second");
    assert!(e.lookup(&b).unwrap().is_none());
    e.observe_response(&b, &html(&b, 84, "user two"), &[])
        .unwrap();
    assert!(e
        .observe_response(&pending, &html(&pending, 42, "late"), &[])
        .is_err());
    assert!(e.lookup(&request(&e, "/", "first")).unwrap().is_none());
    assert_eq!(
        e.lookup(&request(&e, "/", "second")).unwrap().unwrap().body,
        page(84, "user two")
    );
    assert!(
        crate::diff::account(br#"<body><script>ENV={"current_user_id":84}</script></body>"#)
            .is_none()
    );
    e.db.clear_all().unwrap();
    assert!(!request(&e, "/", "second").key.starts_with("user-"));
}
#[test]
fn session_rows_before_identity_are_promoted_only_for_the_verified_session() {
    let dir = tempfile::tempdir().unwrap();
    let e = Engine::new(Archive::open(dir.path().join("db"), Limits::default()).unwrap()).unwrap();
    let r = request(&e, "/api/v1/calendar_events", "one");
    let entry = Entry::validate(
        &r.route,
        200,
        Headers::from([("content-type".into(), "application/json".into())]),
        b"[]".to_vec(),
    )
    .unwrap();
    e.archive(&r, &entry).unwrap();
    let a = request(&e, "/", "one");
    let live = html(&a, 42, "valid");
    assert!(e
        .observe_response(&a, &live, &["canvas_session=x; Max-Age=0".into()])
        .is_err());
    e.observe_response(&a, &live, &["canvas_session=new; HttpOnly; Path=/".into()])
        .unwrap();
    assert!(e
        .lookup(&request(&e, "/api/v1/calendar_events", "new"))
        .unwrap()
        .is_some());
    assert!(e
        .lookup(&request(&e, "/api/v1/calendar_events", "other"))
        .unwrap()
        .is_none());
    assert_eq!(e.db.stats().unwrap().saved_pages, 1);
}

#[tokio::test]
async fn denied_graphql_defers_only_that_read_to_browser_without_a_retry() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route(
        "/",
        axum::routing::post(move || async move {
            count.fetch_add(1, Ordering::SeqCst);
            StatusCode::FORBIDDEN
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut e =
        Engine::new(Archive::open(dir.path().join("db"), Limits::default()).unwrap()).unwrap();
    e.client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .build()
        .unwrap();
    e.mock = Some(format!("http://{addr}/").parse().unwrap());
    let e = Arc::new(e);
    let make = |user: &str, course: u64| {
        let body = serde_json::json!({"query":"query Lesson($id: ID!) {course(id:$id){name}}","variables":{"id":course}});
        let route = Route::classify(
            "POST",
            &format!("{ORIGIN}/api/graphql"),
            Some(&body.to_string()),
        )
        .unwrap();
        e.prepare(route, format!("canvas_session={user}"), Headers::new())
            .unwrap()
    };
    let r = make("one", 1);
    let entry = Entry::validate(
        &r.route,
        200,
        Headers::from([("content-type".into(), "application/json".into())]),
        br#"{"data":{"course":{"name":"old"}}}"#.to_vec(),
    )
    .unwrap();
    e.archive(&r, &entry).unwrap();
    assert!(!e.requires_browser(&r));
    e.revalidate(r.clone()).await;
    assert!(e.requires_browser(&make("one", 1)));
    assert!(!e.requires_browser(&make("two", 1)));
    assert!(!e.requires_browser(&make("one", 2)));
    assert!(!e.requires_browser(&request(&e, "/calendar", "one")));
    e.revalidate(r.clone()).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(e.lookup(&r).unwrap().unwrap().body, entry.body);
    assert_eq!(e.diagnostics.session_stale.load(Relaxed), 0);
    e.db.clear_api().unwrap();
    assert!(!e.requires_browser(&make("one", 1)));
    task.abort();
}
