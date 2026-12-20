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
}
