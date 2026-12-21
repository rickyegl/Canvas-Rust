#![cfg(any(windows, target_os = "android"))]
mod accounts;
mod platform;

use canvas_cache_core::{
    db::Stats, diagnostics::ModuleLookup, diff::Entry, swr::Request, Archive, Engine, Headers,
    Limits, Route, Tier, ORIGIN,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

struct Shared {
    engine: Arc<Engine>,
    accounts: tokio::sync::Mutex<()>,
    tickets: Mutex<HashMap<u64, (Instant, String, u64)>>,
    next: AtomicU64,
}

async fn prepare(window: WebviewWindow, s: &Shared, route: Route, h: Headers) -> Option<Request> {
    let url = route.url().parse().ok()?;
    let cookies = tauri::async_runtime::spawn_blocking(move || window.cookies_for_url(url))
        .await
        .ok()?
        .ok()?;
    let cookie = cookies
        .into_iter()
        .map(|c| format!("{}={}", c.name(), c.value()))
        .collect::<Vec<_>>()
        .join("; ");
    s.engine.prepare(route, cookie, h)
}
fn gql(body: &str) -> Option<Route> {
    Route::classify(
        "POST",
        "https://experiencia21.tec.mx/api/graphql",
        Some(body),
    )
}
// Look up an already archived target during a press. No speculative navigation,
// caller-selected cookie destination or trust in DOM-supplied course metadata.
#[tauri::command]
async fn resolve_reading(
    window: WebviewWindow,
    s: State<'_, Shared>,
    gate: String,
) -> Result<String, ModuleLookup> {
    if !cfg!(target_os = "android") || gate.len() > 180 {
        return Err(ModuleLookup::Context);
    }
    let page = window.url().map_err(|_| ModuleLookup::Context)?;
    let route = Route::classify("GET", page.as_str(), None)
        .filter(|r| r.tier() == Tier::UiHtml && r.local() && r.course().is_some())
        .ok_or(ModuleLookup::Context)?;
    let request = prepare(window, &s, route, Headers::new())
        .await
        .ok_or(ModuleLookup::SessionChanged)?;
    s.engine.reading_for_request(&request, &gate)
}

#[tauri::command]
async fn graphql_swr_lookup(
    window: WebviewWindow,
    s: State<'_, Shared>,
    body: String,
    csrf_token: String,
) -> Result<Option<Value>, String> {
    Ok(inner_graphql_swr_lookup(window, s, body, csrf_token).await)
}
async fn inner_graphql_swr_lookup(
    window: WebviewWindow,
    s: State<'_, Shared>,
    body: String,
    csrf_token: String,
) -> Option<Value> {
    let mut h = Headers::from([
        ("accept".into(), "application/json".into()),
        ("x-requested-with".into(), "XMLHttpRequest".into()),
    ]);
    if !csrf_token.is_empty() {
        h.insert("x-csrf-token".into(), csrf_token);
    }
    let r = prepare(window, &s, gql(&body)?, h).await?;
    let engine = s.engine.clone();
    if engine.requires_browser(&r) {
        engine
            .diagnostics
            .graphql_live
            .fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if let Some(entry) = engine.lookup(&r).ok()? {
        tauri::async_runtime::spawn(async move { engine.revalidate(r).await });
        return Some(
            json!({"text":std::str::from_utf8(&entry.body).ok()?,"headers":entry.headers}),
        );
    }
    let mut map = s.tickets.lock().ok()?;
    map.retain(|_, (t, _, _)| t.elapsed() < Duration::from_secs(60));
    if map.len() >= 128 {
        return None;
    }
    let id = s.next.fetch_add(1, Ordering::Relaxed);
    map.insert(id, (Instant::now(), r.storage_key().to_owned(), r.epoch));
    Some(json!({"ticket":id}))
}
#[tauri::command]
async fn graphql_cache_store(
    window: WebviewWindow,
    s: State<'_, Shared>,
    ticket: u64,
    body: String,
    text: String,
    headers: Headers,
) -> Result<Option<bool>, String> {
    Ok(inner_graphql_cache_store(window, s, ticket, body, text, headers).await)
}
async fn inner_graphql_cache_store(
    window: WebviewWindow,
    s: State<'_, Shared>,
    ticket: u64,
    body: String,
    text: String,
    headers: Headers,
) -> Option<bool> {
    let (t, key, epoch) = s.tickets.lock().ok()?.remove(&ticket)?;
    let r = prepare(window, &s, gql(&body)?, Headers::new()).await?;
    if r.storage_key() != key || epoch != r.epoch || t.elapsed() > Duration::from_secs(60) {
        return None;
    }
    let e = s.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let entry = Entry::validate(&r.route, 200, headers, text.into_bytes()).ok()?;
        e.archive(&r, &entry).ok()
    })
    .await
    .ok()
    .flatten()
}
#[tauri::command]
fn diagnostics(s: State<'_, Shared>, action: canvas_cache_core::diagnostics::Action) -> Value {
    let mut result = s.engine.diagnostics.run(action);
    if result.get("history").is_some() {
        result["version"] = json!(env!("CARGO_PKG_VERSION"));
        result["platform"] = json!(std::env::consts::OS);
    }
    result
}
#[tauri::command]
async fn get_cache_stats(s: State<'_, Shared>) -> Result<Stats, String> {
    s.engine
        .db
        .stats()
        .map_err(|_| "Could not read archive".into())
}
#[tauri::command]
async fn clear_cache(
    s: State<'_, Shared>,
    scope: String,
    course_id: Option<String>,
) -> Result<(), String> {
    let db = &s.engine.db;
    match scope.as_str() {
        "course" => db.clear_course(
            &course_id
                .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                .ok_or("Invalid course")?,
        ),
        "api" => db.clear_api(),
        "ui" => db.clear_ui(),
        "all" => db.clear_all(),
        _ => return Err("Invalid scope".into()),
    }
    .map_err(|_| "Could not clear archive".into())
}
#[tauri::command]
async fn update_settings(s: State<'_, Shared>, smart: bool) -> Result<(), String> {
    s.engine
        .db
        .set_smart(smart)
        .map_err(|_| "Could not update settings".into())
}
#[tauri::command]
async fn trigger_ui_update(
    window: WebviewWindow,
    s: State<'_, Shared>,
    apply: bool,
) -> Result<&'static str, String> {
    if apply {
        s.engine
            .db
            .activate_update()
            .map_err(|_| "No update available")?;
        return Ok("applied");
    }
    let url = window.url().map_err(|_| "Page unavailable")?;
    let route = Route::classify("GET", url.as_str(), None)
        .filter(|r| r.tier() == Tier::UiHtml)
        .ok_or("Open a course or the dashboard first")?;
    let r = prepare(
        window,
        &s,
        route,
        Headers::from([("accept".into(), "text/html".into())]),
    )
    .await
    .ok_or("Sign in first")?;
    match s.engine.check_ui(r).await {
        Ok(true) => Ok("pending"),
        Ok(false) => Ok("checked"),
        Err(_) => Err("Could not verify Canvas UI".into()),
    }
}

#[cfg_attr(target_os = "android", tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "android")]
    let builder = builder.plugin(platform::plugin());
    builder
        .setup(|app| {
            let dir = app.path().app_local_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let db = Archive::open(dir.join("archive.sqlite"), Limits::default())?;
            let engine = Arc::new(Engine::new(db)?);
            app.manage(Shared {
                engine: engine.clone(),
                accounts: Default::default(),
                tickets: Default::default(),
                next: AtomicU64::new(1),
            });
            let w = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Canvas Instant")
                .inner_size(1260., 860.)
                .use_https_scheme(true)
                .on_navigation(|u| u.scheme() == "https" || u.as_str() == "about:blank")
                .initialization_script(concat!(
                    "(()=>{\n",
                    include_str!("../assets/diagnostics.js"),
                    "\n",
                    include_str!("../assets/injected.js"),
                    "\n})();"
                ))
                .build()?;
            platform::attach(&w, engine.clone())?;
            let mut rx = engine.subscribe();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(event) => {
                            if w.url()
                                .is_ok_and(|u| u.origin().ascii_serialization() == ORIGIN)
                            {
                                let name = if event.status == "data-updated" {
                                    "swr:data-updated"
                                } else {
                                    "swr:status"
                                };
                                let _ = w.emit_to("main", name, &event);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            diagnostics,
            resolve_reading,
            graphql_swr_lookup,
            graphql_cache_store,
            get_cache_stats,
            clear_cache,
            update_settings,
            trigger_ui_update,
            accounts::list_accounts,
            accounts::add_account,
            accounts::use_account,
            accounts::remove_account,
            accounts::start_sso,
            accounts::open_accounts,
            accounts::resume_session
        ])
        .run(tauri::generate_context!())
        .expect("Canvas Instant could not start");
}
