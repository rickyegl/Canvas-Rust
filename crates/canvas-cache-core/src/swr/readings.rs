//! Resolve repeat reading links from live Canvas module metadata. No module
//! item is opened by the warmup, even if it has a must_view requirement.
use super::*;
use crate::policy::module_page_redirect;
use serde_json::Value;
use std::time::Instant;

pub(super) struct Index {
    epoch: u64,
    session: String,
    account: String,
    course: String,
    started: Instant,
    links: HashMap<String, String>,
}

impl Index {
    fn matches(&self, epoch: u64, session: &str, account: &str, course: &str) -> bool {
        self.epoch == epoch
            && self.session == session
            && self.account == account
            && self.course == course
            && self.started.elapsed() < Duration::from_secs(120)
    }
}

// Restrict both the source of a gesture and the warmup to course navigation.
fn context(page: &Route) -> Option<&str> {
    let course = page.course()?;
    let suffix = page
        .url
        .path()
        .strip_prefix(&format!("/courses/{course}"))?;
    let valid = match (suffix.trim_end_matches('/'), page.url.query()) {
        ("" | "/modules", None) => true,
        (path, query) if path.starts_with("/pages/") => query.is_none_or(|q| {
            q.strip_prefix("module_item_id=")
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        }),
        _ => false,
    };
    (page.tier == Tier::UiHtml && valid).then_some(course)
}

fn reading(course: &str, module: u64, item: &Value) -> Option<(String, String)> {
    let details = &item["content_details"];
    if item["type"] != "Page"
        || item["module_id"].as_u64()? != module
        || item["published"] == false
        || details["locked_for_user"] != false
        || details["hidden"] == true
        || details["locked"] == true
        || !details["lock_at"].is_null()
        || !details["lock_info"].is_null()
        || !item["mastery_paths"].is_null()
        || (!item["completion_requirement"].is_null()
            && item["completion_requirement"]["completed"] != true)
    {
        return None;
    }
    let id = item["id"].as_u64()?;
    let gate = format!("{ORIGIN}/courses/{course}/modules/items/{id}");
    let slug = item["page_url"].as_str()?;
    if id == 0
        || item["html_url"] != gate
        || slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    let target = format!("{ORIGIN}/courses/{course}/pages/{slug}?module_item_id={id}");
    module_page_redirect(&gate, &target).then_some((gate, target))
}

fn links(course: &str, bytes: &[u8]) -> Option<HashMap<String, String>> {
    let bytes = bytes.trim_ascii_start();
    let modules: Vec<Value> =
        serde_json::from_slice(bytes.strip_prefix(b"while(1);").unwrap_or(bytes)).ok()?;
    let mut links = HashMap::new();
    let mut seen = HashSet::new();
    for m in modules {
        let Some(items) = m["items"].as_array() else {
            continue;
        };
        let open = matches!(
            m["state"].as_str(),
            Some("unlocked" | "started" | "completed")
        ) && m["published"] != false
            && m["items_count"].as_u64() == Some(items.len() as u64);
        for item in items {
            if !seen.insert(item["id"].as_u64()?) {
                return None;
            }
            if open {
                if let Some((gate, target)) = reading(course, m["id"].as_u64()?, item) {
                    links.insert(gate, target);
                }
            }
        }
    }
    Some(links)
}

impl Engine {
    // Bypass SWR for permission information. One short-lived snapshot covers
    // many taps. Discard late replies after a course change or invalidation.
    pub async fn prepare_readings(&self, page: &str, cookie: String) -> Option<()> {
        let page = Route::classify("GET", page, None)?;
        let course = context(&page)?;
        let url = format!("{ORIGIN}/api/v1/courses/{course}/modules?include%5B%5D=items&include%5B%5D=content_details&per_page=100");
        let r = self.prepare(
            Route::classify("GET", &url, None)?,
            cookie,
            Headers::from([
                ("accept".into(), "application/json".into()),
                ("x-requested-with".into(), "XMLHttpRequest".into()),
            ]),
        )?;
        let account = self.db.account(&r.session)?;
        let started = Instant::now();
        {
            let mut current = self.readings.lock();
            if current
                .as_ref()
                .is_some_and(|i| i.matches(r.epoch, &r.session, &account, course))
            {
                return Some(());
            }
            *current = Some(Index {
                epoch: r.epoch,
                session: r.session.clone(),
                account: account.clone(),
                course: course.into(),
                started,
                links: HashMap::new(),
            });
        }
        let result = async {
            let response = self.send(&r).await.ok()?;
            if response.status() != 200 || deletes_session(response.headers()) {
                return None;
            }
            let data = self.decode(&r, response, 2 * 1024 * 1024).await.ok()?;
            links(course, &data.body)
        }
        .await;
        let mut current = self.readings.lock();
        if current.as_ref()?.started != started {
            return None;
        }
        if let Some(links) = result {
            let index = current.as_mut()?;
            if !index.matches(self.db.generation(), &r.session, &account, course) {
                return None;
            }
            index.links = links;
            Some(())
        } else {
            *current = None;
            None
        }
    }

    pub fn reading_target(&self, page: &str, gate: &str, cookie: &str) -> Option<String> {
        let page = Route::classify("GET", page, None)?;
        let course = context(&page)?;
        let session = page.scope(cookie)?;
        let account = self.db.account(&session)?;
        let epoch = self.db.generation();
        let target = {
            let current = self.readings.try_lock()?;
            let index = current.as_ref()?;
            if !index.matches(epoch, &session, &account, course) {
                return None;
            }
            index
                .links
                .get(gate.strip_suffix('/').unwrap_or(gate))?
                .clone()
        };
        // Only an exact previous visit qualifies. A bare page with the
        // same slug has different navigation context and cannot stand in.
        let key = format!("{account}:GET:{target}");
        (self.db.has_reading(&key) && self.db.generation() == epoch).then_some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Router};
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    const PAGE: &str = "https://experiencia21.tec.mx/courses/12/pages/welcome?module_item_id=47";
    const FROM: &str = "https://experiencia21.tec.mx/courses/12/pages/second?module_item_id=48";
    const GATE: &str = "https://experiencia21.tec.mx/courses/12/modules/items/47";
    const COOKIE: &str = "canvas_session=example";
    fn fixture() -> Value {
        json!([{"id":3,"state":"started","items_count":1,"items":[
            {"type":"Page","id":47,"module_id":3,"html_url":GATE,"page_url":"welcome","content_details":{"locked_for_user":false}}
        ]}])
    }

    #[test]
    fn only_available_readings_with_no_outstanding_requirement() {
        let parse = |v: &Value| links("12", &serde_json::to_vec(v).unwrap()).unwrap_or_default();
        let mut v = fixture();
        assert_eq!(parse(&v)[GATE], PAGE);
        v[0]["items"][0]["completion_requirement"] = json!({"type":"must_view","completed":true});
        assert_eq!(parse(&v)[GATE], PAGE);
        for (field, value) in [
            ("type", json!("Quiz")),
            ("type", json!("Assignment")),
            ("type", json!("ExternalTool")),
            ("type", json!("File")),
            (
                "completion_requirement",
                json!({"type":"must_view","completed":false}),
            ),
            ("completion_requirement", json!({"type":"must_mark_done"})),
            ("content_details", json!({"locked_for_user":true})),
            ("content_details", json!({})),
            ("html_url", json!(GATE.replace("/12/", "/13/"))),
            ("published", json!(false)),
            ("module_id", json!(4)),
            ("page_url", json!("../quizzes/1")),
            ("page_url", json!("edit")),
        ] {
            let mut bad = fixture();
            bad[0]["items"][0][field] = value;
            assert!(parse(&bad).is_empty(), "{field}");
        }
        v[0]["state"] = json!("locked");
        assert!(parse(&v).is_empty());
        assert!(parse(&json!([fixture()[0], fixture()[0]])).is_empty());
    }

    #[tokio::test]
    async fn repeat_reading_needs_live_metadata_same_session_and_exact_archived_page() {
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let router = Router::new().route(
            "/",
            get(move |headers: HeaderMap| {
                assert_eq!(headers["cookie"], COOKIE);
                let n = calls.fetch_add(1, Relaxed);
                async move {
                    if n == 0 {
                        (
                            axum::http::StatusCode::OK,
                            [("content-type", "application/json")],
                            format!("while(1);{}", fixture()),
                        )
                    } else {
                        (
                            axum::http::StatusCode::FORBIDDEN,
                            [("content-type", "application/json")],
                            fixture().to_string(),
                        )
                    }
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let mut e =
            Engine::new(Archive::open(dir.path().join("db"), crate::Limits::default()).unwrap())
                .unwrap();
        e.client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .build()
            .unwrap();
        e.mock = Some(format!("http://{addr}/").parse().unwrap());
        let archive = |url: &str| {
            let r = e
                .prepare(
                    Route::classify("GET", url, None).unwrap(),
                    COOKIE.into(),
                    Headers::new(),
                )
                .unwrap();
            let entry=Entry::validate(&r.route,200,Headers::from([("content-type".into(),"text/html".into())]),
                br#"<html><head><script>ENV={"current_user_id":"1"}</script></head><body>Lesson</body></html>"#.to_vec()).unwrap();
            e.observe_response(&r, &entry, &[]).unwrap();
        };
        archive(PAGE.split('?').next().unwrap());
        let target = || e.reading_target(FROM, GATE, COOKIE);
        assert!(target().is_none());
        let (a, b) = tokio::join!(
            e.prepare_readings(FROM, COOKIE.into()),
            e.prepare_readings(PAGE, COOKIE.into())
        );
        assert!(a.is_some() && b.is_some());
        assert!(target().is_none());
        archive(PAGE);
        for _ in 0..10 {
            assert_eq!(target().as_deref(), Some(PAGE));
        }
        assert_eq!(count.load(Relaxed), 1);
        assert!(e
            .reading_target(FROM, GATE, "canvas_session=changed")
            .is_none());
        assert!(e
            .reading_target(FROM, &format!("{GATE}?preview=1"), COOKIE)
            .is_none());
        assert!(e
            .reading_target(&FROM.replace("/12/", "/13/"), GATE, COOKIE)
            .is_none());
        assert!(e
            .reading_target(&format!("{ORIGIN}/courses/12/quizzes/5"), GATE, COOKIE)
            .is_none());
        e.readings.lock().as_mut().unwrap().started -= Duration::from_secs(130);
        assert!(target().is_none());
        assert!(e.prepare_readings(FROM, COOKIE.into()).await.is_none());
        assert!(target().is_none());
        assert_eq!(count.load(Relaxed), 2);
        server.abort();
    }
}
