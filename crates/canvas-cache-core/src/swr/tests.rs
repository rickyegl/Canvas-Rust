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
    e.db.clear_api().unwrap();
    assert!(e.fetch_and_cache(request()).await.is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    task.abort();
}
