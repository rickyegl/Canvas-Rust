//! In-process diagnostics. The IPC schema deliberately has no free-text fields.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
pub enum Page {
    Dashboard,
    Calendar,
    Courses,
    Course,
    Assignments,
    Other,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum Kind {
    Script,
    Style,
    Font,
    Image,
    Frame,
    REST,
    GraphQL,
    Tabs,
    Events,
    Canvas,
    External,
    Other,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    kind: Kind,
    ms: u32,
    status: u16,
    start: u32,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum ModuleLookup {
    Ready,
    Prepared,
    Pending,
    Unavailable,
    NoIndex,
    Expired,
    SessionChanged,
    Context,
    MetadataPending,
    MetadataDenied,
    MetadataFailed,
    InvalidMetadata,
    ItemMissing,
    Ambiguous,
    ModuleState,
    IncompleteModule,
    MissingDetails,
    Restricted,
    Requirement,
    NotReading,
    LinkMismatch,
    PageMismatch,
    Busy,
    NotArchived,
}
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Sample {
    tap: Option<u32>,
    release_to_click: Option<u32>,
    tap_feedback: Option<u32>,
    request_start: Option<u32>,
    redirects: Option<u16>,
    module_item: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    module_lookup: Option<ModuleLookup>,
    first_byte: Option<u32>,
    response_end: Option<u32>,
    transfer_bytes: Option<u32>,
    prefetched: Option<bool>,
    first_content: Option<u32>,
    loaded: Option<u32>,
    calendar: Option<u32>,
    menu: Option<u32>,
    frames: u16,
    frame_at: Option<u32>,
    resources: u32,
    http_errors: u32,
    errors: u32,
    warnings: u32,
    rejected: u32,
    load_errors: u32,
    slow: [Option<Resource>; 5],
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Begin { page: Page },
    Update { id: u64, sample: Sample },
    Arm,
    Cancel,
    Clear,
    Read,
}
#[derive(Clone, Copy, Serialize)]
struct Document {
    archive: bool,
    source: &'static str,
    scope: &'static str,
    #[serde(rename = "moduleCheckMs", skip_serializing_if = "Option::is_none")]
    module_check_ms: Option<u32>,
    #[serde(rename = "modulePrepared", skip_serializing_if = "Option::is_none")]
    module_prepared: Option<bool>,
}
#[derive(Clone, Copy, Serialize)]
struct Record {
    document: Option<Document>,
    id: u64,
    page: Page,
    sample: Sample,
    activity: Counts,
    #[serde(rename = "lastRefreshIssue", skip_serializing_if = "Option::is_none")]
    last_refresh_issue: Option<RefreshIssue>,
}
// Only native code can supply these bounded categories, never a URL or body.
#[derive(Clone, Copy, Serialize)]
pub(crate) struct RefreshIssue {
    pub tier: crate::Tier,
    pub reason: &'static str,
    pub http: Option<u16>,
}
#[derive(Default)]
struct History {
    next: u64,
    pending: Option<(Page, Document)>,
    records: VecDeque<Record>,
    armed: bool,
    pinned: Option<u64>,
    baseline: Option<Counts>,
}
#[derive(Clone, Copy, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Counts {
    hits: u64,
    misses: u64,
    policy: u64,
    headers: u64,
    no_session: u64,
    browser: u64,
    graphql_live: u64,
    cookie_response: u64,
    page_cookie: u64,
    api_cookie: u64,
    rejected_response: u64,
    offline: u64,
    session_stale: u64,
    refresh_failed: u64,
    archive_error: u64,
}
#[derive(Default)]
pub struct Diagnostics {
    history: Mutex<History>,
    pub hits: AtomicU64,
    pub misses: AtomicU64,
    pub policy: AtomicU64,
    pub headers: AtomicU64,
    pub no_session: AtomicU64,
    pub browser: AtomicU64,
    pub graphql_live: AtomicU64,
    pub cookie_response: AtomicU64,
    pub page_cookie: AtomicU64,
    pub api_cookie: AtomicU64,
    pub rejected_response: AtomicU64,
    pub offline: AtomicU64,
    pub session_stale: AtomicU64,
    pub refresh_failed: AtomicU64,
    pub archive_error: AtomicU64,
}
impl Diagnostics {
    // A main-frame decision precedes document_start. Consume it once and
    // discard it if the page changed (for example a redirect during login).
    pub fn page_decision(
        &self,
        path: &str,
        source: &'static str,
        account: bool,
        module_check: Option<i32>,
    ) {
        let page = match path.trim_end_matches('/') {
            "" => Page::Dashboard,
            "/calendar" => Page::Calendar,
            "/courses" => Page::Courses,
            s if s.contains("/assignments") => Page::Assignments,
            s if s.starts_with("/courses/") => Page::Course,
            _ => Page::Other,
        };
        self.history.lock().pending = Some((
            page,
            Document {
                archive: source == "SQLite",
                source,
                module_check_ms: module_check
                    .filter(|ms| (0..=30_000).contains(ms))
                    .map(|ms| ms as u32),
                module_prepared: (module_check == Some(-2)).then_some(true),
                scope: if account { "Account" } else { "Session" },
            },
        ));
    }
    pub(crate) fn issue(&self, issue: RefreshIssue) {
        let mut history = self.history.lock();
        if let Some(record) = history.records.back_mut() {
            record.last_refresh_issue = Some(issue);
        }
    }
    fn counts(&self, from: Counts) -> Counts {
        macro_rules! fields {
            ($($key:ident),*)=>{Counts{$($key:self.$key.load(Relaxed).saturating_sub(from.$key)),*}}
        }
        fields!(
            hits,
            misses,
            policy,
            headers,
            no_session,
            browser,
            graphql_live,
            cookie_response,
            page_cookie,
            api_cookie,
            rejected_response,
            offline,
            session_stale,
            refresh_failed,
            archive_error
        )
    }
    pub fn reset(&self) {
        let mut h = self.history.lock();
        *h = History {
            next: h.next,
            ..History::default()
        };
        for counter in [
            &self.hits,
            &self.misses,
            &self.policy,
            &self.headers,
            &self.no_session,
            &self.browser,
            &self.graphql_live,
            &self.cookie_response,
            &self.page_cookie,
            &self.api_cookie,
            &self.rejected_response,
            &self.offline,
            &self.session_stale,
            &self.refresh_failed,
            &self.archive_error,
        ] {
            counter.store(0, Relaxed);
        }
    }
    pub fn run(&self, action: Action) -> Value {
        if matches!(action, Action::Clear) {
            self.reset();
            return json!(true);
        }
        let mut h = self.history.lock();
        let total = self.counts(Counts::default());
        match action {
            Action::Begin { page } => {
                h.next += 1;
                let id = h.next;
                let recording = h.armed;
                if recording {
                    h.pinned = Some(id);
                    h.armed = false;
                } else {
                    h.baseline = Some(total);
                }
                if h.records.len() == 100 {
                    if h.records.front().map(|r| r.id) == h.pinned {
                        h.pinned = None;
                    }
                    h.records.pop_front();
                }
                let activity = self.counts(h.baseline.unwrap_or_default());
                let document = h
                    .pending
                    .take()
                    .filter(|(p, _)| *p == page)
                    .map(|(_, doc)| doc);
                h.records.push_back(Record {
                    document,
                    last_refresh_issue: None,
                    id,
                    page,
                    sample: Sample::default(),
                    activity,
                });
                json!({"id":id,"recording":recording})
            }
            Action::Update { id, sample } => {
                let activity = self.counts(h.baseline.unwrap_or_default());
                let armed = h.armed;
                if let Some(record) = h.records.back_mut().filter(|r| r.id == id) {
                    record.sample = sample;
                    if !armed {
                        record.activity = activity;
                    }
                }
                Value::Null
            }
            Action::Arm => {
                h.armed = true;
                h.baseline = Some(total);
                json!(true)
            }
            Action::Cancel => {
                h.armed = false;
                h.baseline = Some(total);
                json!(false)
            }
            Action::Read => {
                json!({"armed":h.armed,"pinned":h.pinned,"history":h.records,"total":total})
            }
            Action::Clear => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_navigation_recording_is_bounded_and_ignores_late_writes() {
        let d = Diagnostics::default();
        d.run(Action::Arm);
        d.misses.fetch_add(2, Relaxed);
        let page = || {
            d.run(Action::Begin {
                page: Page::Calendar,
            })
        };
        assert_eq!(page()["recording"], true);
        assert_eq!(page()["recording"], false);
        d.run(Action::Update {
            id: 1,
            sample: Sample {
                errors: 42,
                ..Default::default()
            },
        });
        let result = d.run(Action::Read);
        assert_eq!(result["pinned"], 1);
        assert_eq!(result["history"][0]["activity"]["misses"], 2);
        assert_eq!(result["history"][0]["sample"]["errors"], 0);
        for _ in 0..100 {
            page();
        }
        let result = d.run(Action::Read);
        assert_eq!(result["history"].as_array().unwrap().len(), 100);
        assert!(result["pinned"].is_null());
        d.run(Action::Clear);
        assert_eq!(d.run(Action::Read)["total"]["misses"], 0);
        assert_eq!(page()["id"], 103);
    }
    #[test]
    fn document_decisions_are_single_use_and_do_not_survive_redirects_or_reset() {
        let d = Diagnostics::default();
        let begin = |page| {
            d.run(Action::Begin { page });
            let report = d.run(Action::Read);
            report["history"].as_array().unwrap().last().unwrap()["document"].clone()
        };
        d.page_decision("/calendar", "Network", false, None);
        assert_eq!(
            begin(Page::Calendar),
            json!({"archive":false,"source":"Network","scope":"Session"})
        );
        assert!(begin(Page::Calendar).is_null());
        d.page_decision("/calendar", "Network", false, None);
        assert!(begin(Page::Dashboard).is_null());
        assert!(begin(Page::Calendar).is_null());
        d.page_decision("/", "SQLite", true, None);
        assert_eq!(
            begin(Page::Dashboard),
            json!({"archive":true,"source":"SQLite","scope":"Account"})
        );
        d.page_decision("/courses/9/pages/private", "SQLite", true, Some(185));
        assert_eq!(
            begin(Page::Course),
            json!({"archive":true,"source":"SQLite","scope":"Account","moduleCheckMs":185})
        );
        assert!(begin(Page::Course).is_null());
        d.page_decision("/courses/9/pages/private", "SQLite", true, Some(-2));
        assert_eq!(
            begin(Page::Course),
            json!({"archive":true,"source":"SQLite","scope":"Account","modulePrepared":true})
        );
        d.page_decision("/", "SQLite", false, None);
        d.reset();
        assert!(begin(Page::Dashboard).is_null());
    }
    #[test]
    fn rejects_arbitrary_text_and_unknown_fields() {
        for payload in [
            json!({"op":"begin","page":"password"}),
            json!({"op":"update","id":1,"sample":{"url":"secret"}}),
            json!({"op":"update","id":1,"sample":{"tap":"secret"}}),
            json!({"op":"update","id":1,"sample":{"slow":[{"kind":"secret","ms":0,"start":0,"status":0},null,null,null,null]}}),
        ] {
            assert!(serde_json::from_value::<Action>(payload).is_err());
        }
    }
}
