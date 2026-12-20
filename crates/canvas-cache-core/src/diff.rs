use crate::{Headers, Route, Tier};
use anyhow::{ensure, Result};
use scraper::{Html, Selector};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const MAX_BODY: usize = 16 * 1024 * 1024;
pub const RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "link",
    "x-request-context-id",
    "cache-control",
    "content-language",
    "content-security-policy",
    "content-security-policy-report-only",
    "x-frame-options",
    "x-content-type-options",
    "referrer-policy",
    "permissions-policy",
    "cross-origin-opener-policy",
    "cross-origin-resource-policy",
    "cross-origin-embedder-policy",
    "access-control-allow-origin",
    "access-control-allow-credentials",
    "access-control-expose-headers",
    "vary",
    "content-disposition",
];
pub fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
pub fn canonical(value: &Value) -> Vec<u8> {
    // Do not rely on serde_json's map order. Tauri can enable preserve_order transitively.
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(map) => {
                let mut keys: Vec<_> = map.keys().collect();
                keys.sort_unstable();
                Value::Object(
                    keys.into_iter()
                        .map(|k| (k.clone(), sorted(&map[k])))
                        .collect(),
                )
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            _ => v.clone(),
        }
    }
    serde_json::to_vec(&sorted(value)).expect("serializable JSON")
}
pub fn json_hash(body: &[u8], gql: bool) -> Result<String> {
    let bytes = body.trim_ascii_start();
    let v: Value = serde_json::from_slice(bytes.strip_prefix(b"while(1);").unwrap_or(bytes))?;
    ensure!(v.is_object() || v.is_array(), "expected API object or list");
    ensure!(
        v.get("errors").is_none()
            && v.get("error").is_none()
            && (!gql || v.get("data").is_some_and(|d| !d.is_null())),
        "API error"
    );
    Ok(hash(&canonical(&v)))
}
// The trusted Canvas bootstrap must be in the head. Never accept a
// caller-supplied ID or parse arbitrary course content for identity.
pub fn account(body: &[u8]) -> Option<String> {
    let doc = Html::parse_document(std::str::from_utf8(body).ok()?);
    let sel = Selector::parse("head script:not([src])").ok()?;
    for script in doc.select(&sel) {
        for part in script.text() {
            for (at, _) in part.match_indices("ENV") {
                let prefix = part[..at].trim_end();
                if !(prefix.is_empty()
                    || prefix.ends_with(';')
                    || prefix.ends_with("window.")
                    || matches!(prefix, "var" | "const" | "let"))
                {
                    continue;
                }
                let Some(raw) = part[at + 3..].trim_start().strip_prefix('=') else {
                    continue;
                };
                let Some(Ok(v)) = serde_json::Deserializer::from_str(raw.trim_start())
                    .into_iter::<Value>()
                    .next()
                else {
                    continue;
                };
                let Some(user) = v.get("current_user_id") else {
                    continue;
                };
                let id = match user {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    _ => return None,
                };
                if id.parse::<u64>().is_ok_and(|v| v > 0) && id.bytes().all(|v| v.is_ascii_digit())
                {
                    return Some(format!("user-{}", hash(id.as_bytes())));
                }
            }
        }
    }
    None
}
pub fn fingerprint(html: &str) -> Option<String> {
    let doc = Html::parse_document(html);
    let sel = Selector::parse("script[src],link[rel~=stylesheet][href]").unwrap();
    let mut urls: Vec<_> = doc
        .select(&sel)
        .filter_map(|n| n.attr("src").or_else(|| n.attr("href")))
        .filter(|s| {
            s.split(['?', '#'])
                .next()
                .is_some_and(|p| p.ends_with(".js") || p.ends_with(".css"))
        })
        .collect();
    urls.sort_unstable();
    urls.dedup();
    (!urls.is_empty()).then(|| hash(urls.join("\n").as_bytes()))
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub headers: Headers,
    pub body: bytes::Bytes,
    pub digest: String,
    pub version: Option<String>,
}
impl Entry {
    pub fn validate(route: &Route, status: u16, headers: Headers, body: Vec<u8>) -> Result<Self> {
        ensure!(
            status == 200 && !body.is_empty() && body.len() <= MAX_BODY,
            "invalid status or length"
        );
        let headers: Headers = headers
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .filter(|(k, _)| RESPONSE_HEADERS.contains(&k.as_str()))
            .collect();
        ensure!(
            headers.values().all(|s| !s.contains(['\r', '\n', '\0'])),
            "unsafe header"
        );
        for (name, deny) in [("content-disposition", "attachment"), ("vary", "*")] {
            ensure!(
                !headers
                    .get(name)
                    .is_some_and(|v| v.to_ascii_lowercase().contains(deny)),
                "not archivable"
            );
        }
        if headers
            .get("cache-control")
            .is_some_and(|v| v.to_ascii_lowercase().contains("no-store"))
        {
            ensure!(route.private_read(), "private archive not allowed");
        }
        let mime = headers
            .get("content-type")
            .and_then(|v| v.split(';').next())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mut version = None;
        let digest = match route.tier {
            Tier::ApiRest | Tier::ApiGraphql => {
                ensure!(
                    mime == "application/json" || mime.ends_with("+json"),
                    "expected JSON"
                );
                json_hash(&body, route.tier == Tier::ApiGraphql)?
            }
            Tier::UiHtml => {
                ensure!(mime == "text/html", "expected HTML");
                let html = std::str::from_utf8(&body)?;
                let lower = html.to_ascii_lowercase();
                ensure!(
                    (lower.contains("current_user_id")
                        || lower.contains("ic-app")
                        || lower.contains("global_nav_dashboard_link"))
                        && ![
                            "name=\"samlrequest\"",
                            "name=\"samlresponse\"",
                            "type=\"password\"",
                            "id=\"login_form\"",
                            "http-equiv=\"refresh\""
                        ]
                        .iter()
                        .any(|m| lower.contains(m)),
                    "not a Canvas shell"
                );
                version = fingerprint(html);
                hash(&body)
            }
            Tier::UiAsset => {
                let ext = route
                    .url
                    .path()
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                ensure!(
                    match ext.as_str() {
                        "js" => matches!(
                            mime.as_str(),
                            "application/javascript"
                                | "text/javascript"
                                | "application/x-javascript"
                        ),
                        "css" => mime == "text/css",
                        "woff2" => matches!(
                            mime.as_str(),
                            "font/woff2" | "application/font-woff2" | "application/octet-stream"
                        ),
                        "svg" => mime == "image/svg+xml",
                        "png" => mime == "image/png",
                        "webp" => mime == "image/webp",
                        _ => false,
                    },
                    "asset type mismatch"
                );
                hash(&body)
            }
        };
        Ok(Self {
            headers,
            body: body.into(),
            digest,
            version,
        })
    }
}
