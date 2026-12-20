//! Only Canvas can issue a web session. Never place the API token in a URL.
use crate::{Engine, ORIGIN};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use url::Url;

fn session_url(value: &Value) -> Result<Url> {
    let url = Url::parse(
        value["session_url"]
            .as_str()
            .context("missing session URL")?,
    )?;
    ensure!(
        url.origin().ascii_serialization() == ORIGIN
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "untrusted login redirect"
    );
    Ok(url)
}
impl Engine {
    async fn authenticated(&self, path: &str, token: &str) -> Result<Value> {
        ensure!(
            (12..=2048).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic()),
            "invalid token"
        );
        let endpoint = format!("{ORIGIN}{path}");
        #[cfg(test)]
        let endpoint = self
            .mock
            .as_ref()
            .map(|url| url.join(path).unwrap().to_string())
            .unwrap_or(endpoint);
        let mut res = self
            .client
            .get(endpoint)
            .bearer_auth(token)
            .header("accept", "application/json")
            .send()
            .await?;
        ensure!(res.status() == 200, "request rejected");
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await? {
            ensure!(bytes.len() + chunk.len() <= 262144, "oversize");
            bytes.extend(chunk)
        }
        Ok(serde_json::from_slice(
            bytes.strip_prefix(b"while(1);").unwrap_or(&bytes),
        )?)
    }
    pub async fn profile(&self, token: &str) -> Result<(String, String)> {
        let p = self
            .authenticated("/api/v1/users/self/profile", token)
            .await?;
        let id = p["id"].as_u64().context("invalid profile")?.to_string();
        let name = p["name"]
            .as_str()
            .unwrap_or("Canvas")
            .chars()
            .take(100)
            .collect();
        Ok((id, name))
    }
    pub async fn web_session(&self, token: &str) -> Result<Url> {
        session_url(&self.authenticated("/login/session_token", token).await?)
    }
}
#[test]
fn trust_only_tec_session_urls() {
    for url in [
        "http://experiencia21.tec.mx/path",
        "https://experiencia21.tec.mx.evil.test/",
        "https://other@experiencia21.tec.mx/",
        "https://experiencia21.tec.mx:8443/",
        "javascript:alert(0)",
    ] {
        assert!(session_url(&serde_json::json!({"session_url":url})).is_err())
    }
    assert!(
        session_url(&serde_json::json!({"session_url":format!("{ORIGIN}/login/opaque")})).is_ok()
    )
}

#[tokio::test]
async fn token_login_is_native_and_never_archived() {
    use crate::{Archive, Limits};
    use axum::{http::HeaderMap, routing::get, Json, Router};
    use serde_json::json;
    let app = Router::new()
        .route(
            "/api/v1/users/self/profile",
            get(|h: HeaderMap| async move {
                assert_eq!(h["authorization"], "Bearer sample-test-value");
                assert!(!h.contains_key("cookie"));
                Json(json!({"id":71,"name":"Test account"}))
            }),
        )
        .route(
            "/login/session_token",
            get(|h: HeaderMap| async move {
                assert_eq!(h["authorization"], "Bearer sample-test-value");
                Json(json!({"session_url":format!("{ORIGIN}/login/test-session")}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let d = tempfile::tempdir().unwrap();
    let mut e =
        Engine::new(Archive::open(d.path().join("db"), Limits::default()).unwrap()).unwrap();
    e.client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    e.mock = Some(format!("http://{addr}/").parse().unwrap());
    assert_eq!(
        e.profile("sample-test-value").await.unwrap(),
        ("71".to_string(), "Test account".to_string())
    );
    assert_eq!(
        e.web_session("sample-test-value").await.unwrap().path(),
        "/login/test-session"
    );
    assert_eq!(e.db.stats().unwrap().api_bytes, 0);
    assert!(e.profile("bad\nkey").await.is_err());
    server.abort();
}
