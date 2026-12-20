use crate::diff::{canonical, hash};
use graphql_parser::query::{
    parse_query, Definition, OperationDefinition, Selection, SelectionSet,
};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
pub const ORIGIN: &str = "https://experiencia21.tec.mx";
pub type Headers = std::collections::BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    UiHtml,
    UiAsset,
    ApiRest,
    ApiGraphql,
}
impl Tier {
    pub fn ui(self) -> bool {
        matches!(self, Self::UiAsset | Self::UiHtml)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::UiHtml => "ui_html",
            Self::UiAsset => "ui_asset",
            Self::ApiRest => "api_rest",
            Self::ApiGraphql => "api_graphql",
        }
    }
}
#[derive(Clone)]
pub struct Route {
    pub(crate) url: Url,
    pub(crate) tier: Tier,
    pub(crate) key: String,
    pub(crate) course: Option<String>,
    pub(crate) body: Option<String>,
}
fn id(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}
pub fn course_id(path: &str) -> Option<String> {
    let parts: Vec<_> = path.split('/').collect();
    parts
        .windows(2)
        .find(|a| a[0] == "courses" && id(a[1]))
        .map(|a| a[1].to_owned())
}
fn sensitive(s: &str) -> bool {
    matches!(
        s,
        "quizzes"
            | "quiz"
            | "quiz_submissions"
            | "submissions"
            | "submission"
            | "gradebook"
            | "gradebook_history"
            | "conversations"
            | "unread_count"
            | "notifications"
            | "media_objects"
            | "edit"
            | "new"
            | "external_tools"
            | "lti"
            | "login"
            | "logout"
            | "oauth"
            | "oauth2"
            | "saml"
            | "saml2"
            | "ping"
            | "session"
            | "sessions"
            | "session_token"
            | "session_url"
            | "oauth2_token"
            | "upload"
            | "uploads"
            | "auth"
            | "sso"
            | "access_tokens"
            | "tokens"
            | "impersonate"
            | "masquerade"
            | "files_upload"
            | "feeds"
            | "signed_url"
            | "public_url"
            | "access_token"
            | "api_keys"
            | "credentials"
            | "authentication_providers"
            | "password"
            | "passwords"
    )
}
fn html(p: &[&str]) -> bool {
    match p {
        [""] | ["courses"] | ["calendar"] => true,
        ["courses", c]
        | ["courses", c, "modules" | "assignments" | "grades" | "syllabus" | "files"] => id(c),
        ["courses", c, "assignments", a] => id(c) && id(a),
        ["courses", c, "pages", slug] => id(c) && !slug.is_empty(),
        _ => false,
    }
}
/// Only promote the page leg of an actual Canvas module redirect. Never
/// infer a destination from a module ID or cache the module gate itself.
pub fn module_page_redirect(source: &str, target: &str) -> bool {
    let Some(path) = source.strip_prefix(ORIGIN) else {
        return false;
    };
    let source_parts: Vec<_> = path.strip_suffix('/').unwrap_or(path).split('/').collect();
    let ["", "courses", course, "modules", "items", item] = source_parts.as_slice() else {
        return false;
    };
    if !id(course) || !id(item) {
        return false;
    }
    let Some(page) = Route::classify("GET", target, None) else {
        return false;
    };
    let Some(slug) = page
        .url
        .path()
        .strip_prefix(&format!("/courses/{course}/pages/"))
    else {
        return false;
    };
    page.tier == Tier::UiHtml
        && page.local()
        && !slug.is_empty()
        && !slug.contains('/')
        && page.url.as_str() == target
        && page.url.fragment().is_none()
        && page.url.query() == Some(format!("module_item_id={item}").as_str())
}

fn allowed_fields(set: &SelectionSet<'_, String>) -> bool {
    set.items.iter().all(|item| match item {
        Selection::Field(f) => {
            let n = f.name.to_ascii_lowercase().replace('_', "");
            ![
                "quiz",
                "submission",
                "gradebook",
                "conversation",
                "unreadcount",
                "notification",
                "mediaobject",
                "externaltool",
                "session",
                "accesstoken",
            ]
            .iter()
            .any(|x| n.contains(x))
                && allowed_fields(&f.selection_set)
        }
        Selection::InlineFragment(f) => allowed_fields(&f.selection_set),
        Selection::FragmentSpread(_) => true,
    })
}
fn graphql(raw: &str) -> Option<(String, Option<String>)> {
    if raw.len() > 262144 {
        return None;
    }
    let v: Value = serde_json::from_str(raw).ok()?;
    let obj = v.as_object()?;
    if obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "variables" | "operationName" | "query" | "extensions"
        )
    }) {
        return None;
    }
    let doc = parse_query::<String>(v["query"].as_str()?).ok()?;
    let mut count = 0;
    for d in &doc.definitions {
        let set = match d {
            Definition::Operation(OperationDefinition::Query(q)) => {
                count += 1;
                &q.selection_set
            }
            Definition::Operation(OperationDefinition::SelectionSet(s)) => {
                count += 1;
                s
            }
            Definition::Fragment(f) => &f.selection_set,
            _ => return None,
        };
        if !allowed_fields(set) {
            return None;
        }
    }
    if count == 0 {
        return None;
    }
    let course = ["courseId", "courseID", "course_id"]
        .iter()
        .filter_map(|k| {
            v["variables"][k]
                .as_str()
                .map(str::to_string)
                .or_else(|| v["variables"][k].as_u64().map(|v| v.to_string()))
        })
        .find(|s| id(s));
    Some((format!("GQL:{}", hash(&canonical(&v))), course))
}
impl Route {
    pub fn classify(method: &str, raw: &str, body: Option<&str>) -> Option<Self> {
        if raw.len() > 8192 || raw.contains('\\') {
            return None;
        }
        let mut url = Url::parse(raw).ok()?;
        if url.scheme() != "https"
            || url.port().is_some()
            || url.password().is_some()
            || !url.username().is_empty()
        {
            return None;
        }
        let host = url.host_str()?;
        let local = host == "experiencia21.tec.mx";
        if !(local || host.ends_with(".instructure.com") || host == "du11hjcvx0uqb.cloudfront.net")
            || host.starts_with("sts.")
        {
            return None;
        }
        let path = percent_decode_str(url.path())
            .decode_utf8()
            .ok()?
            .to_lowercase();
        if path.contains(['%', '\\', ';', '\0'])
            || path.matches('/').count() != url.path().matches('/').count()
            || path.contains("//")
        {
            return None;
        }
        let parts: Vec<_> = path.trim_matches('/').split('/').collect();
        if parts.iter().any(|s| sensitive(s)) {
            return None;
        }
        if method == "POST" && local && url.path() == "/api/graphql" && url.query().is_none() {
            let raw = body?;
            let (key, course) = graphql(raw)?;
            return Some(Self {
                url,
                tier: Tier::ApiGraphql,
                key,
                course,
                body: Some(raw.to_owned()),
            });
        }
        if method != "GET" {
            return None;
        }
        let tier = if path.starts_with("/api/") {
            if !local || !path.starts_with("/api/v1/") || parts.len() < 3 {
                return None;
            }
            Tier::ApiRest
        } else if local
            && html(&parts)
            && (parts != ["calendar"]
                || (url.path().trim_end_matches('/') == "/calendar" && url.query().is_none()))
        {
            Tier::UiHtml
        } else if [".js", ".css", ".woff2", ".svg", ".png", ".webp"]
            .iter()
            .any(|x| path.ends_with(x))
            && !parts.contains(&"files")
        {
            Tier::UiAsset
        } else {
            return None;
        };
        let mut pairs = vec![];
        for (k, v) in url.query_pairs() {
            if k == "_" && id(&v) {
                continue;
            }
            if matches!(
                k.to_lowercase().as_str(),
                "token"
                    | "access_token"
                    | "verifier"
                    | "signature"
                    | "code"
                    | "as_user_id"
                    | "login_success"
                    | "samlresponse"
                    | "preview"
                    | "download"
                    | "authenticity_token"
                    | "redirect_uri"
                    | "return_to"
            ) || k.to_lowercase().starts_with("x-amz-")
            {
                return None;
            }
            pairs.push((k.into_owned(), v.into_owned()));
        }
        // Stable sorting retains the semantics of arrays such as order_by[].
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        url.set_fragment(None);
        let course = course_id(url.path());
        let mut normalized = url.clone();
        normalized.set_query(None);
        if !pairs.is_empty() {
            normalized.query_pairs_mut().extend_pairs(pairs);
        }
        Some(Self {
            url,
            tier,
            key: format!("GET:{normalized}"),
            course,
            body: None,
        })
    }
    pub fn tier(&self) -> Tier {
        self.tier
    }
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn course(&self) -> Option<&str> {
        self.course.as_deref()
    }
    pub fn calendar(&self) -> bool {
        self.tier == Tier::UiHtml && self.url.path().trim_end_matches('/') == "/calendar"
    }
    pub fn private_read(&self) -> bool {
        match self.tier {
            Tier::UiHtml | Tier::ApiGraphql => true,
            Tier::ApiRest => {
                matches!(
                    self.url.path().split('/').nth(3),
                    Some(
                        "courses"
                            | "calendar_events"
                            | "planner"
                            | "dashboard"
                            | "groups"
                            | "announcements"
                            | "enrollments"
                            | "todo"
                            | "discussion_topics"
                    )
                ) || matches!(
                    self.url.path(),
                    "/api/v1/users/self/dashboard_cards" | "/api/v1/users/self/favorites/courses"
                )
            }
            _ => false,
        }
    }
    pub(crate) fn refreshed_scope(&self, cookie: &str, set: &[String]) -> Option<String> {
        let mut pairs: Vec<&str> = cookie.split(';').map(str::trim).collect();
        let mut changed = false;
        for line in set {
            let pair = line.split(';').next()?.trim();
            let (k, v) = pair.split_once('=')?;
            if !matches!(
                k,
                "canvas_session" | "_normandy_session" | "__Host-canvas_session"
            ) || v.is_empty()
            {
                continue;
            }
            pairs.retain(|p| p.split_once('=').is_none_or(|(name, _)| name != k));
            pairs.push(pair);
            changed = true;
        }
        if changed {
            self.scope(&pairs.join("; "))
        } else {
            None
        }
    }
    pub fn accepts_frame(&self, h: &Headers) -> bool {
        let header = |name: &str| {
            h.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        self.calendar()
            && header("sec-fetch-dest") == Some("iframe")
            && header("sec-fetch-site") == Some("same-origin")
            && header("referer")
                .is_some_and(|value| value.starts_with("https://experiencia21.tec.mx/"))
            && self.accepts(h)
    }
    // The mobile course menu fetches tabs lazily after its JS chunk arrives.
    // Limit speculative reads to a plain course landing page.
    pub fn menu_read(&self) -> Option<Self> {
        let course = self.course()?;
        if self.tier != Tier::UiHtml
            || self.url.query().is_some()
            || self.url.path().trim_end_matches('/') != format!("/courses/{course}")
        {
            return None;
        }
        Self::classify(
            "GET",
            &format!("{ORIGIN}/api/v1/courses/{course}/tabs"),
            None,
        )
    }
    pub fn url(&self) -> &str {
        self.url.as_str()
    }
    pub fn local(&self) -> bool {
        self.url.origin().ascii_serialization() == ORIGIN
    }
    pub fn scope(&self, cookie: &str) -> Option<String> {
        if !self.local() {
            return Some("cdn".into());
        }
        // Never use a route key alone for private responses. Fail closed on unknown cookies.
        let mut ids: Vec<_> = cookie
            .split(';')
            .map(str::trim)
            .filter(|p| {
                p.split_once('=').is_some_and(|(name, value)| {
                    matches!(
                        name,
                        "_normandy_session" | "canvas_session" | "__Host-canvas_session"
                    ) && !value.is_empty()
                })
            })
            .collect();
        ids.sort_unstable();
        (!ids.is_empty()).then(|| hash(ids.join(";").as_bytes()))
    }
    pub fn accepts(&self, h: &Headers) -> bool {
        !h.keys().any(|k| {
            matches!(
                k.to_lowercase().as_str(),
                "range" | "authorization" | "if-range" | "x-canvas-user-id"
            )
        }) && !h.iter().any(|(k, v)| {
            (k.eq_ignore_ascii_case("sec-fetch-site") && v == "cross-site" && self.local())
                || (k.eq_ignore_ascii_case("origin") && v != ORIGIN && self.local())
                || (k.eq_ignore_ascii_case("accept")
                    && match self.tier {
                        Tier::UiHtml => !v.contains("text/html"),
                        Tier::ApiRest => !v.contains("json") && !v.contains("*/*"),
                        _ => false,
                    })
        })
    }
}
