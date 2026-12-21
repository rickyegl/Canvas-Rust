//! A malformed item must not disable navigation in unrelated modules.
//! Store only approved URLs and bounded reasons for declining other items.
use super::*;
use crate::{diagnostics::ModuleLookup as Reason, policy::module_page_redirect};
use serde_json::Value;
use std::time::Instant;

type Decision = Result<String, Reason>;
type Links = HashMap<String, Decision>;
pub(super) struct Index {
    epoch: u64,
    session: String,
    account: String,
    course: String,
    started: Instant,
    links: Result<Links, Reason>,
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

fn number(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        let s = v.as_str()?;
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    })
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

fn reading(course: &str, m: &Value, item: &Value, id: u64, count: usize, gate: &str) -> Decision {
    if item["type"] != "Page" {
        return Err(Reason::NotReading);
    }
    let details = &item["content_details"];
    if !matches!(
        m["state"].as_str(),
        Some("unlocked" | "started" | "completed")
    ) || m["published"] == false
    {
        return Err(Reason::ModuleState);
    }
    if number(&m["items_count"]) != Some(count as u64)
        || number(&m["id"]).is_none()
        || number(&item["module_id"]) != number(&m["id"])
    {
        return Err(Reason::IncompleteModule);
    }
    if details["locked_for_user"].as_bool().is_none() {
        return Err(Reason::MissingDetails);
    }
    if item["published"] == false
        || details["locked_for_user"] != false
        || details["hidden"] == true
        || details["locked"] == true
        || !details["lock_at"].is_null()
        || !details["lock_info"].is_null()
        || !item["mastery_paths"].is_null()
    {
        return Err(Reason::Restricted);
    }
    if !item["completion_requirement"].is_null()
        && item["completion_requirement"]["completed"] != true
    {
        return Err(Reason::Requirement);
    }
    let link = item["html_url"].as_str().ok_or(Reason::LinkMismatch)?;
    let link = link.strip_suffix('/').unwrap_or(link);
    if link != gate && Some(link) != gate.strip_prefix(ORIGIN) {
        return Err(Reason::LinkMismatch);
    }
    let slug = item["page_url"].as_str().ok_or(Reason::PageMismatch)?;
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(Reason::PageMismatch);
    }
    let target = format!("{ORIGIN}/courses/{course}/pages/{slug}?module_item_id={id}");
    module_page_redirect(gate, &target)
        .then_some(target)
        .ok_or(Reason::PageMismatch)
}

fn links(course: &str, bytes: &[u8]) -> Result<Links, Reason> {
    let bytes = bytes.trim_ascii_start();
    let modules: Vec<Value> =
        serde_json::from_slice(bytes.strip_prefix(b"while(1);").unwrap_or(bytes))
            .map_err(|_| Reason::InvalidMetadata)?;
    let mut links = HashMap::new();
    for m in modules {
        let Some(items) = m["items"].as_array() else {
            continue;
        };
        for item in items {
            let Some(id) = number(&item["id"]).filter(|id| *id > 0) else {
                continue;
            };
            let gate = format!("{ORIGIN}/courses/{course}/modules/items/{id}");
            let decision = reading(course, &m, item, id, items.len(), &gate);
            links
                .entry(gate)
                .and_modify(|v| *v = Err(Reason::Ambiguous))
                .or_insert(decision);
        }
    }
    Ok(links)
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
            if current.as_ref().is_some_and(|i| {
                i.matches(r.epoch, &r.session, &account, course)
                    && (i.links.is_ok()
                        || i.links == Err(Reason::MetadataPending)
                        || i.started.elapsed() < Duration::from_secs(5))
            }) {
                return Some(());
            }
            *current = Some(Index {
                epoch: r.epoch,
                session: r.session.clone(),
                account: account.clone(),
                course: course.into(),
                started,
                links: Err(Reason::MetadataPending),
            });
        }
        let result = async {
            let response = self.send(&r).await.map_err(|_| Reason::MetadataFailed)?;
            if matches!(response.status().as_u16(), 401 | 403)
                || deletes_session(response.headers())
            {
                return Err(Reason::MetadataDenied);
            }
            if response.status() != 200 {
                return Err(Reason::MetadataFailed);
            }
            let data = self
                .decode(&r, response, 2 * 1024 * 1024)
                .await
                .map_err(|_| Reason::InvalidMetadata)?;
            links(course, &data.body)
        }
        .await;
        let mut current = self.readings.lock();
        let index = current.as_mut()?;
        if index.started != started
            || !index.matches(self.db.generation(), &r.session, &account, course)
        {
            return None;
        }
        index.links = result;
        index.links.is_ok().then_some(())
    }

    // A live module visit may have just satisfied a must_view requirement.
    // Discard that snapshot so the next warmup gets the server's decision.
    pub fn after_module_visit(&self, r: &Request) {
        let Some(course) = context(&r.route) else {
            return;
        };
        let Some(item) = r
            .route
            .url
            .query()
            .and_then(|q| q.strip_prefix("module_item_id="))
        else {
            return;
        };
        let gate = format!("{ORIGIN}/courses/{course}/modules/items/{item}");
        let mut current = self.readings.lock();
        if current.as_ref().is_some_and(|i| {
            i.epoch == r.epoch
                && i.course == course
                && i.session == r.session
                && matches!(
                    i.links.as_ref().ok().and_then(|links| links.get(&gate)),
                    Some(Err(Reason::Requirement))
                )
        }) {
            *current = None;
        }
    }
    pub fn reading_target(&self, page: &str, gate: &str, cookie: &str) -> Option<String> {
        let page = Route::classify("GET", page, None)?;
        let session = page.scope(cookie)?;
        self.resolve(&page, gate, &session).ok()
    }

    // This lookup never sends a request or returns cookies to the web layer.
    pub fn reading_for_request(&self, r: &Request, gate: &str) -> Decision {
        if self.db.generation() != r.epoch {
            return Err(Reason::SessionChanged);
        }
        self.resolve(&r.route, gate, &r.session)
    }

    fn resolve(&self, page: &Route, gate: &str, session: &str) -> Decision {
        let course = context(page).ok_or(Reason::Context)?;
        let account = self.db.account(session).ok_or(Reason::SessionChanged)?;
        let epoch = self.db.generation();
        let target = {
            let current = self.readings.try_lock().ok_or(Reason::Busy)?;
            let i = current.as_ref().ok_or(Reason::NoIndex)?;
            if i.course != course {
                return Err(Reason::Context);
            }
            if i.session != session || i.account != account || i.epoch != epoch {
                return Err(Reason::SessionChanged);
            }
            if i.started.elapsed() >= Duration::from_secs(120) {
                return Err(Reason::Expired);
            }
            i.links
                .as_ref()
                .map_err(|r| *r)?
                .get(gate.strip_suffix('/').unwrap_or(gate))
                .ok_or(Reason::ItemMissing)?
                .clone()?
        };
        let key = format!("{account}:GET:{target}");
        if !self.db.has_reading(&key).ok_or(Reason::Busy)? {
            return Err(Reason::NotArchived);
        }
        (self.db.generation() == epoch)
            .then_some(target)
            .ok_or(Reason::SessionChanged)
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
        assert_eq!(parse(&v)[GATE].as_deref(), Ok(PAGE));
        v[0]["items"][0]["completion_requirement"] = json!({"type":"must_view","completed":true});
        assert_eq!(parse(&v)[GATE].as_deref(), Ok(PAGE));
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
            assert!(parse(&bad)[GATE].is_err(), "{field}");
        }
        v[0]["state"] = json!("locked");
        assert_eq!(parse(&v)[GATE], Err(Reason::ModuleState));
        assert_eq!(
            parse(&json!([fixture()[0], fixture()[0]]))[GATE],
            Err(Reason::Ambiguous)
        );
    }

    #[test]
    fn mixed_ids_and_unrelated_bad_rows_preserve_verified_links() {
        let mut fixture = fixture();
        fixture[0]["id"] = json!("3");
        fixture[0]["items_count"] = json!("2");
        let items = fixture[0]["items"].as_array_mut().unwrap();
        items[0]["id"] = json!("47");
        items[0]["module_id"] = json!("3");
        items[0]["html_url"] = json!("/courses/12/modules/items/47/");
        items.push(json!({"id":"invalid"}));
        let parsed = links("12", &serde_json::to_vec(&fixture).unwrap()).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[GATE].as_deref(), Ok(PAGE));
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
                    if n < 2 {
                        let mut data = fixture();
                        data[0]["items"][0]["completion_requirement"] =
                            json!({"type":"must_view","completed":n==1});
                        (
                            axum::http::StatusCode::OK,
                            [("content-type", "application/json")],
                            format!("while(1);{data}"),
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
        let page = e
            .prepare(
                Route::classify("GET", PAGE, None).unwrap(),
                COOKIE.into(),
                Headers::new(),
            )
            .unwrap();
        let from = e
            .prepare(
                Route::classify("GET", FROM, None).unwrap(),
                COOKIE.into(),
                Headers::new(),
            )
            .unwrap();
        assert_eq!(e.reading_for_request(&from, GATE), Err(Reason::Requirement));
        e.after_module_visit(&from);
        assert_eq!(e.reading_for_request(&from, GATE), Err(Reason::Requirement));
        e.after_module_visit(&page);
        assert_eq!(e.reading_for_request(&from, GATE), Err(Reason::NoIndex));
        assert_eq!(count.load(Relaxed), 1);
        e.prepare_readings(PAGE, COOKIE.into()).await.unwrap();
        assert_eq!(e.reading_for_request(&from, GATE), Err(Reason::NotArchived));
        archive(PAGE);
        assert_eq!(e.reading_for_request(&from, GATE).as_deref(), Ok(PAGE));
        for _ in 0..10 {
            assert_eq!(target().as_deref(), Some(PAGE));
        }
        assert_eq!(count.load(Relaxed), 2);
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
        assert_eq!(count.load(Relaxed), 3);
        assert_eq!(
            e.reading_for_request(&from, GATE),
            Err(Reason::MetadataDenied)
        );
        server.abort();
    }
}
