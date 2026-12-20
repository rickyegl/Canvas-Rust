//! In-process diagnostics. The IPC schema deliberately has no free-text fields.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

#[derive(Clone, Copy, Deserialize, Serialize)]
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
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Sample {
    tap: Option<u32>,
    first_byte: Option<u32>,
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
struct Record {
    id: u64,
    page: Page,
    sample: Sample,
    activity: Counts,
}
#[derive(Default)]
struct History {
    next: u64,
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
    cookie_response: u64,
    rejected_response: u64,
    offline: u64,
    session_stale: u64,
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
    pub cookie_response: AtomicU64,
    pub rejected_response: AtomicU64,
    pub offline: AtomicU64,
    pub session_stale: AtomicU64,
    pub archive_error: AtomicU64,
}
impl Diagnostics {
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
            cookie_response,
            rejected_response,
            offline,
            session_stale,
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
            &self.cookie_response,
            &self.rejected_response,
            &self.offline,
            &self.session_stale,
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
                h.records.push_back(Record {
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
