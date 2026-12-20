use canvas_cache_core::{diff::*, *};
use std::sync::Arc;
fn get(path: &str) -> Option<Route> {
    Route::classify("GET", &format!("{ORIGIN}{path}"), None)
}
fn json(route: &Route, s: &str) -> Entry {
    Entry::validate(
        route,
        200,
        Headers::from([
            (
                "Content-Type".into(),
                "application/json; charset=utf-8".into(),
            ),
            (
                "Link".into(),
                "</next>; rel=\"next\", </prev>; rel=\"prev\"".into(),
            ),
            ("Set-Cookie".into(), "private".into()),
        ]),
        s.as_bytes().to_vec(),
    )
    .unwrap()
}
#[test]
fn normalize() {
    let a = get("/api/v1/courses/99/modules?z=3&_=12345&a=4#here").unwrap();
    let b = get("/api/v1/courses/99/modules?a=4&z=3").unwrap();
    assert_eq!(a.key(), b.key());
    assert_eq!(a.course(), Some("99"));
    assert_ne!(
        a.key(),
        get("/api/v1/courses/99/modules?_=value&a=4&z=3")
            .unwrap()
            .key()
    );
}
#[test]
fn policy() {
    for p in [
        "/",
        "/courses",
        "/calendar",
        "/courses/3",
        "/courses/3/modules",
        "/courses/3/assignments",
        "/courses/3/assignments/6",
        "/courses/5/grades",
        "/courses/1/pages/name",
        "/courses/5/syllabus",
        "/courses/1/files",
    ] {
        assert_eq!(get(p).unwrap().tier(), Tier::UiHtml)
    }
    for p in ["/api/v1/users/self", "/api/v1/courses/1/modules"] {
        assert_eq!(get(p).unwrap().tier(), Tier::ApiRest)
    }
    for host in [
        "experiencia21.tec.mx",
        "cdn.instructure.com",
        "du11hjcvx0uqb.cloudfront.net",
    ] {
        for ext in ["js", "css", "woff2", "svg", "png", "webp"] {
            assert_eq!(
                Route::classify("GET", &format!("https://{host}/app.{ext}?v=2"), None)
                    .unwrap()
                    .tier(),
                Tier::UiAsset
            );
        }
    }
    for host in [
        "sts.tec.mx",
        "login.microsoftonline.com",
        "tecinstructure.com",
        "experiencia21.tec.mx.evil.com",
        "sts.instructure.com",
        "experiencia21.tec.mx:444",
    ] {
        assert!(Route::classify("GET", &format!("https://{host}/a.js"), None).is_none())
    }
    for seg in [
        "quizzes",
        "quizzes/8/questions",
        "quiz_submissions/74/questions",
        "assignments/1/submissions/self",
        "submissions",
        "gradebook",
        "conversations",
        "unread_count",
        "notifications",
        "files/5/upload",
        "media_objects",
        "edit",
        "new",
        "external_tools/retrieve",
        "login",
        "logout",
        "oauth",
        "saml",
        "ping",
        "session",
        "session_token",
        "%71uizzes",
        "%2571uizzes",
    ] {
        assert!(get(&format!("/api/v1/courses/45/{seg}")).is_none(), "{seg}");
    }
    for method in ["PUT", "PATCH", "DELETE", "POST"] {
        assert!(Route::classify(method, &format!("{ORIGIN}/api/v1/courses"), None).is_none())
    }
    assert!(get("/api/v1/users?access_token=never").is_none());
}
#[test]
fn gql() {
    let g = |body: &str| Route::classify("POST", &format!("{ORIGIN}/api/graphql"), Some(body));
    for body in [
        r#"{"query":"mutation M { update }"}"#,
        r#"{"query":"subscription S { x }"}"#,
        r#"{"query":"query Q { me } mutation M { x }"}"#,
        r#"{"query":"{x: submissions { id }}"}"#,
        r#"{"query":"{ course { x: quizzes { id } } }"}"#,
        r#"{"query":"query Q { me { ...Hidden } } fragment Hidden on User { quizSubmissions { id } }"}"#,
        "{}",
        "[]",
        "bad",
    ] {
        assert!(g(body).is_none())
    }
    let a = g(r#"{"query":"query Me { me { name } }","variables":{"b":1,"a":2}}"#).unwrap();
    let b = g(r#"{"variables":{"a":2,"b":1},"query":"query Me { me { name } }"}"#).unwrap();
    assert_eq!(a.tier(), Tier::ApiGraphql);
    assert!(a.key().starts_with("GQL:"));
    assert_eq!(a.key(), b.key());
}
#[test]
fn xssi_headers_wal_and_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive");
    let route = get("/api/v1/courses/6").unwrap();
    let value = json(&route, r#"while(1);{"b":[1,2],"a":{"c":8,"d":0}}"#);
    assert_eq!(
        value.digest,
        json(&route, r#"{"a":{"d":0,"c":8},"b":[1,2]}"#).digest
    );
    let e = Engine::new(Archive::open(&path, Limits::default()).unwrap()).unwrap();
    assert_eq!(
        rusqlite::Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    let req = |s: &str| e.prepare(route.clone(), s.into(), Headers::new());
    assert!(req("").is_none());
    let r = req("canvas_session=one").unwrap();
    e.archive(&r, &value).unwrap();
    assert!(e
        .lookup(&req("canvas_session=two").unwrap())
        .unwrap()
        .is_none());
    let row = e.lookup(&r).unwrap().unwrap();
    assert_eq!(row.body, value.body);
    assert_eq!(row.headers["link"], value.headers["link"]);
    assert!(!row.headers.contains_key("set-cookie"));
    e.db.clear_course("6").unwrap();
    assert!(e.archive(&r, &value).is_err());
    assert!(e
        .lookup(&req("canvas_session=one").unwrap())
        .unwrap()
        .is_none());
}
#[test]
fn guards() {
    let r = get("/api/v1/users").unwrap();
    for (status, mime, body) in [
        (200, "text/html", "<form>"),
        (200, "application/json", "<html>"),
        (401, "application/json", "{}"),
        (500, "application/json", "[]"),
        (302, "application/json", "{}"),
        (200, "application/json", r#"{"errors":[]}"#),
    ] {
        assert!(Entry::validate(
            &r,
            status,
            Headers::from([("content-type".into(), mime.into())]),
            body.as_bytes().to_vec()
        )
        .is_err())
    }
    let a = "<script src='/app.js'></script><div id='content'>1</div>";
    assert_eq!(fingerprint(a), fingerprint(&a.replace('1', "2")));
    assert_ne!(fingerprint(a), fingerprint(&a.replace("app", "app2")));
}
#[test]
fn concurrent_wal() {
    let d = tempfile::tempdir().unwrap();
    let db = Arc::new(Archive::open(d.path().join("db"), Limits::default()).unwrap());
    let r = get("/api/v1/courses").unwrap();
    db.put(0, "a", &r, &json(&r, "{}")).unwrap();
    std::thread::scope(|scope| {
        let db = &db;
        let r = &r;
        scope.spawn(move || {
            for i in 0..100 {
                db.put(0, "a", r, &json(r, &format!("[{i}]"))).unwrap();
            }
        });
        for _ in 0..4 {
            scope.spawn(move || {
                for _ in 0..100 {
                    assert!(db.get("a").unwrap().is_some())
                }
            });
        }
    });
}
#[test]
fn lru_and_clear() {
    let d = tempfile::tempdir().unwrap();
    let db = Archive::open(d.path().join("db"), Limits { ui: 4, api: 4 }).unwrap();
    let r = get("/api/v1/courses").unwrap();
    let v = json(&r, "{}");
    for key in ["a", "b"] {
        db.put(0, key, &r, &v).unwrap();
    }
    db.get("a").unwrap();
    db.put(0, "c", &r, &v).unwrap();
    assert!(db.get("b").unwrap().is_none());
    assert!(db.get("a").unwrap().is_some());
    let a = get("/index.css").unwrap();
    let asset = Entry::validate(
        &a,
        200,
        Headers::from([("content-type".into(), "text/css".into())]),
        b"body".to_vec(),
    )
    .unwrap();
    db.put(0, "asset", &a, &asset).unwrap();
    assert_eq!(db.stats().unwrap().api_bytes, 4);
    db.clear_api().unwrap();
    assert_eq!(db.stats().unwrap().ui_bytes, 4);
    db.clear_ui().unwrap();
    assert_eq!(db.stats().unwrap().ui_bytes, 0);
}

#[test]
fn buffered_assets_observe_replacements_and_deletes() {
    let d = tempfile::tempdir().unwrap();
    let db = Archive::open(d.path().join("db"), Limits::default()).unwrap();
    let route = get("/bundle.js").unwrap();
    for value in [b'a', b'b'] {
        let e = Entry::validate(
            &route,
            200,
            Headers::from([("content-type".into(), "application/javascript".into())]),
            vec![value; 256 * 1024],
        )
        .unwrap();
        db.put(0, "asset", &route, &e).unwrap();
        for _ in 0..3 {
            assert_eq!(db.get("asset").unwrap().unwrap().body, e.body);
        }
    }
    db.clear_all().unwrap();
    assert!(db.get("asset").unwrap().is_none());
}
#[test]
fn manual_upgrade_requires_confirmation_and_keeps_api() {
    let d = tempfile::tempdir().unwrap();
    let db = Archive::open(d.path().join("db"), Limits::default()).unwrap();
    let route = get("/courses/11").unwrap();
    let e = Entry::validate(
        &route,
        200,
        Headers::from([
            ("content-type".into(), "text/html".into()),
            (
                "Content-Security-Policy".into(),
                "default-src 'self'".into(),
            ),
        ]),
        b"<div class='ic-app'></div><script src='/a.js'></script>".to_vec(),
    )
    .unwrap();
    db.put(0, "html", &route, &e).unwrap();
    let api = get("/api/v1/courses/11").unwrap();
    db.put(0, "api", &api, &json(&api, "{}")).unwrap();
    assert!(db.activate_update().is_err());
    db.pending(0, "next").unwrap();
    assert_eq!(db.stats().unwrap().active, e.version);
    assert_eq!(
        db.get("html").unwrap().unwrap().headers["content-security-policy"],
        "default-src 'self'"
    );
    db.activate_update().unwrap();
    assert_eq!(db.stats().unwrap().active.as_deref(), Some("next"));
    assert!(db.get("html").unwrap().is_none());
    assert!(db.get("api").unwrap().is_some());
}
#[test]
fn accounts_and_settings_survive_cache_clear_without_secrets() {
    let d = tempfile::tempdir().unwrap();
    let db = Archive::open(d.path().join("db"), Limits::default()).unwrap();
    db.account_label("42", Some("Sample")).unwrap();
    db.set_smart(true).unwrap();
    db.clear_all().unwrap();
    assert_eq!(db.accounts().unwrap()["42"], "Sample");
    assert!(db.stats().unwrap().smart);
    db.account_label("42", None).unwrap();
    assert!(db.accounts().unwrap().is_empty());
}
#[test]
fn privacy_and_response_fallbacks() {
    let route = get("/api/v1/users/self").unwrap();
    for (k, v) in [
        ("Authorization", "Bearer placeholder"),
        ("Range", "bytes=1-2"),
        ("Sec-Fetch-Site", "cross-site"),
        ("Origin", "https://untrusted.invalid"),
    ] {
        assert!(!route.accepts(&Headers::from([(k.into(), v.into())])));
    }
    for (k, v) in [
        ("Cache-Control", "private, no-store"),
        ("Link", "example\r\nbad"),
        ("Vary", "*"),
        ("Content-Disposition", "attachment"),
    ] {
        assert!(Entry::validate(
            &route,
            200,
            Headers::from([
                ("content-type".into(), "application/json".into()),
                (k.into(), v.into())
            ]),
            b"[]".to_vec()
        )
        .is_err());
    }
}

#[test]
fn menu_and_calendar_only_use_safe_gets() {
    for path in [
        "/",
        "/calendar",
        "/courses/42?view=foo",
        "/courses/42/assignments/3",
        "/courses/42/pages/name",
        "/api/v1/courses/42",
    ] {
        assert!(get(path).unwrap().menu_read().is_none());
    }
    for path in [
        "/calendar?edit=1",
        "/calendar/new",
        "/calendar/feeds/secret",
        "/courses/42/quizzes/1",
        "/courses/42/files/1/upload",
    ] {
        assert!(get(path).is_none());
    }
    assert!(Route::classify("POST", &format!("{ORIGIN}/calendar"), None).is_none());
}

#[test]
fn embedded_calendar_requires_same_origin_and_persists_across_restarts() {
    let calendar = get("/calendar").unwrap();
    let h = Headers::from([
        ("Sec-Fetch-Site".into(), "same-origin".into()),
        ("Sec-Fetch-Dest".into(), "iframe".into()),
        ("Referer".into(), format!("{ORIGIN}/courses/42")),
    ]);
    assert!(calendar.accepts_frame(&h));
    for key in h.keys() {
        let mut missing = h.clone();
        missing.remove(key);
        assert!(!calendar.accepts_frame(&missing));
    }
    for (key, val) in [
        ("Sec-Fetch-Site", "cross-site"),
        ("Referer", "https://experiencia21.tec.mx.example.org/"),
        ("Authorization", "Bearer test"),
    ] {
        let mut bad = h.clone();
        bad.insert(key.into(), val.into());
        assert!(!calendar.accepts_frame(&bad));
    }
    assert!(!get("/courses/42").unwrap().accepts_frame(&h));
    assert!(get("/%63alendar").is_none());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("calendar");
    let e = Engine::new(Archive::open(&path, Limits::default()).unwrap()).unwrap();
    let req = |user: &str| {
        e.prepare(
            calendar.clone(),
            format!("canvas_session={user}"),
            h.clone(),
        )
        .unwrap()
    };
    let r = req("one");
    let entry = Entry::validate(
        &calendar,
        200,
        Headers::from([("content-type".into(), "text/html".into())]),
        br#"<div class="ic-app"><input id="calendar-feed-url-input" value="private.ics"></div>"#
            .to_vec(),
    )
    .unwrap();
    e.archive(&r, &entry).unwrap();
    assert_eq!(e.lookup(&r).unwrap().unwrap().body, entry.body);
    assert_eq!(e.db.stats().unwrap().ui_bytes, entry.body.len() as u64);
    assert!(e.lookup(&req("two")).unwrap().is_none());
    drop(e);
    let e = Engine::new(Archive::open(&path, Limits::default()).unwrap()).unwrap();
    let request = || {
        e.prepare(calendar.clone(), "canvas_session=one".into(), h.clone())
            .unwrap()
    };
    for _ in 0..3 {
        assert_eq!(e.lookup(&request()).unwrap().unwrap().body, entry.body);
    }
    e.db.clear_all().unwrap();
    assert!(e.lookup(&request()).unwrap().is_none());
}

#[test]
fn only_reenter_a_matched_module_reading_page() {
    use canvas_cache_core::policy::module_page_redirect;
    let gate = format!("{ORIGIN}/courses/12/modules/items/47");
    let page = format!("{ORIGIN}/courses/12/pages/lesson?module_item_id=47");
    assert!(Route::classify("GET", &gate, None).is_none());
    assert!(module_page_redirect(&gate, &page));
    assert!(module_page_redirect(
        &gate,
        &page.replace("lesson", "lecci%C3%B3n")
    ));
    for invalid in [
        gate.replace("courses/12", "courses/13"),
        gate.replace("items/47", "items/48"),
        gate.replace(ORIGIN, "https://example.org"),
        format!("{gate}?token=secret"),
        gate.replace("modules/items", "quizzes"),
    ] {
        assert!(!module_page_redirect(&invalid, &page));
    }
    for dest in [
        "pages/lesson?module_item_id=48",
        "pages/lesson?module_item_id=47&token=secret",
        "pages/lesson?module_item_id=47#other",
        "pages/lesson?module_item_id=47&module_item_id=47",
        "pages/lesson",
        "pages/%65dit?module_item_id=47",
        "pages/lesson/edit?module_item_id=47",
        "pages/lesson%2Fedit?module_item_id=47",
        "quizzes/1?module_item_id=47",
        "assignments/2?module_item_id=47",
        "files/1?module_item_id=47",
        "external_tools/retrieve?module_item_id=47",
        "modules/items/47",
    ] {
        assert!(
            !module_page_redirect(&gate, &format!("{ORIGIN}/courses/12/{dest}")),
            "{dest}"
        );
    }
    assert!(!module_page_redirect(
        &gate,
        &page.replace(ORIGIN, "https://other.instructure.com")
    ));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let open = || Engine::new(Archive::open(&path, Limits::default()).unwrap()).unwrap();
    let engine = open();
    let route = Route::classify("GET", &page, None).unwrap();
    let req = |e: &Engine, session: &str| {
        e.prepare(
            route.clone(),
            format!("canvas_session={session}"),
            Headers::new(),
        )
        .unwrap()
    };
    let entry = Entry::validate(
        &route,
        200,
        Headers::from([("content-type".into(), "text/html".into())]),
        br#"<html><body class="ic-app">Lesson</body></html>"#.to_vec(),
    )
    .unwrap();
    engine.archive(&req(&engine, "a"), &entry).unwrap();
    drop(engine);
    let engine = open();
    assert_eq!(
        engine.lookup(&req(&engine, "a")).unwrap().unwrap().body,
        entry.body
    );
    assert!(engine.lookup(&req(&engine, "b")).unwrap().is_none());
    engine.db.clear_course("12").unwrap();
    assert!(engine.lookup(&req(&engine, "a")).unwrap().is_none());
}
