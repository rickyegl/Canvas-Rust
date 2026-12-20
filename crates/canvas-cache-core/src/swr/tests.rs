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
    for _ in 0..5 {
        e.revalidate(r.clone()).await;
        assert_eq!(events.try_recv().unwrap().status, "session_stale");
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
async fn course_menu_warmup_shares_one_get_and_remembers_browser_only_responses() {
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
    assert_eq!(a.unwrap().body, b.unwrap().body);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(e.lookup(&request()).unwrap().is_some());
    e.db.clear_api().unwrap();
    for _ in 0..2 {
        assert!(e.fetch_and_cache(request()).await.is_err());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(e.lookup(&request()).unwrap().is_none());
    assert_eq!(e.diagnostics.api_cookie.load(Ordering::Relaxed), 1);
    assert_eq!(e.diagnostics.page_cookie.load(Ordering::Relaxed), 0);
    e.db.clear_api().unwrap();
    assert!(e.fetch_and_cache(request()).await.is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    task.abort();
}

#[tokio::test]
async fn dashboard_and_calendar_never_wait_for_an_inflight_warmup() {
    use tokio::sync::Notify;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/",
        get({
            let started = started.clone();
            let release = release.clone();
            let calls = calls.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    started.notify_one();
                    release.notified().await;
                    (
                        [("content-type", "text/html")],
                        "<main class='ic-app'>Page</main>",
                    )
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut engine =
        Engine::new(Archive::open(dir.path().join("db"), Limits::default()).unwrap()).unwrap();
    engine.client = Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .build()
        .unwrap();
    engine.mock = Some(format!("http://{addr}/").parse().unwrap());
    let e = Arc::new(engine);
    for (from, to) in [("/", "/calendar"), ("/calendar", "/")] {
        let page = Route::classify("GET", &format!("{ORIGIN}{from}"), None).unwrap();
        let route = page.navigation_read(to).unwrap();
        let req = e
            .prepare(route.clone(), "canvas_session=one".into(), Headers::new())
            .unwrap();
        let runner = e.clone();
        let copy = req.clone();
        let background = tokio::spawn(async move { runner.fetch_and_cache(copy).await });
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        assert!(e.lookup(&req).unwrap().is_none());
        let result =
            tokio::time::timeout(Duration::from_millis(100), e.foreground_miss(req.clone())).await;
        assert!(result.expect("miss waited for the server").is_none());
        release.notify_one();
        let html = background.await.unwrap().unwrap();
        assert_eq!(e.lookup(&req).unwrap().unwrap().body, html.body);
        let other = e
            .prepare(route, "canvas_session=two".into(), Headers::new())
            .unwrap();
        assert!(e.lookup(&other).unwrap().is_none());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn calendar_cookie_handoff_applies_only_to_misses_in_the_same_session_and_epoch() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().route(
        "/",
        get(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async { ([("set-cookie", "example=1; HttpOnly")], "[]") }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut e =
        Engine::new(Archive::open(dir.path().join("db"), Limits::default()).unwrap()).unwrap();
    e.client = Client::builder().no_proxy().build().unwrap();
    e.mock = Some(format!("http://{addr}/").parse().unwrap());
    let e = Arc::new(e);
    let probe = |path: &str, session: &str| {
        let route = Route::classify("GET", &format!("{ORIGIN}{path}"), None).unwrap();
        let r = e
            .prepare(route, format!("canvas_session={session}"), Headers::new())
            .unwrap();
        e.fetch_and_cache(r)
    };
    assert!(probe("/api/v1/calendar_events?page=1", "one")
        .await
        .is_err());
    assert!(probe("/api/v1/calendar_events?page=2", "one")
        .await
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(probe("/api/v1/calendar_events?page=2", "two")
        .await
        .is_err());
    assert!(probe("/api/v1/courses", "one").await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    e.db.clear_api().unwrap();
    assert!(probe("/api/v1/calendar_events?page=2", "one")
        .await
        .is_err());
    assert!(probe("/calendar", "one").await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    assert_eq!(e.diagnostics.api_cookie.load(Ordering::Relaxed), 4);
    assert_eq!(e.diagnostics.page_cookie.load(Ordering::Relaxed), 1);
    task.abort();
}
