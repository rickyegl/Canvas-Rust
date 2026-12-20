use canvas_cache_core::{diff::Entry, *};
use std::time::Instant;
fn main() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let route = Route::classify("GET", &format!("{ORIGIN}/bundle.js"), None).unwrap();
    for size in [4096, 65536, 1048576] {
        let entry = Entry::validate(
            &route,
            200,
            Headers::from([("content-type".into(), "text/javascript".into())]),
            vec![32; size],
        )
        .unwrap();
        Archive::open(&path, Limits::default())
            .unwrap()
            .put(0, "key", &route, &entry)
            .unwrap();
        let start = Instant::now();
        let db = Archive::open(&path, Limits::default()).unwrap();
        let open = start.elapsed();
        let mut times: Vec<_> = (0..1001)
            .map(|_| {
                let t = Instant::now();
                let e = db.get("key").unwrap().unwrap();
                assert_eq!(e.body.len(), size);
                t.elapsed()
            })
            .collect();
        let first = times.remove(0);
        times.sort();
        println!(
            "{size} bytes: open {open:?}, first {first:?}, warm p50 {:?} p95 {:?} p99 {:?}",
            times[499], times[949], times[989]
        );
    }
    // Native request preparation and database lookup only, excluding rendering.
    let path = dir.path().join("views.sqlite");
    let open = || Engine::new(Archive::open(&path, Limits::default()).unwrap()).unwrap();
    let e = open();
    let routes: Vec<_> = (1..=120)
        .map(|id| Route::classify("GET", &format!("{ORIGIN}/courses/{id}/modules"), None).unwrap())
        .collect();
    let read = |e: &Engine, route: &Route, token: &str| {
        e.prepare(
            route.clone(),
            format!("canvas_session={token}"),
            Headers::new(),
        )
        .unwrap()
    };
    for (i, route) in routes.iter().enumerate() {
        let r = read(&e, route, "initial");
        let body = format!(
            r#"<head><script>ENV={{"current_user_id":42}};</script></head><div class="ic-app">{i} {}</div>"#,
            "x".repeat(64 * 1024)
        );
        let entry = Entry::validate(
            route,
            200,
            Headers::from([("content-type".into(), "text/html".into())]),
            body.into_bytes(),
        )
        .unwrap();
        e.observe_response(
            &r,
            &entry,
            &["canvas_session=renewed; Path=/; Secure".to_owned()],
        )
        .unwrap();
    }
    drop(e);
    let e = open();
    assert_eq!(e.db.stats().unwrap().saved_pages, 120);
    for pass in 1..=2 {
        let mut times = Vec::new();
        for route in &routes {
            let start = Instant::now();
            let r = read(&e, route, "renewed");
            let hit = e.lookup(&r).unwrap().unwrap();
            assert!(hit.body.len() > 65536);
            times.push(start.elapsed());
        }
        times.sort();
        println!("120 HTML views after restart and cookie rotation, pass {pass}: p50 {:?} p95 {:?} max {:?}", times[59],times[113],times[119]);
    }
}
