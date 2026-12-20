use crate::{platform, Shared};
use canvas_cache_core::ORIGIN;
use std::collections::BTreeMap;
use tauri::{Manager, State, WebviewWindow};

pub const HOME: &str = "https://tauri.localhost/#manage";
fn local(w: &WebviewWindow) -> Result<(), String> {
    let url = w.url().map_err(|_| "Cannot verify page")?;
    if url.origin().ascii_serialization() != "https://tauri.localhost" || w.label() != "main" {
        return Err("Local page required".into());
    }
    Ok(())
}
fn known(w: &WebviewWindow, s: &Shared, id: &str) -> Result<(), String> {
    local(w)?;
    if !id.bytes().all(|v| v.is_ascii_digit())
        || !s
            .engine
            .db
            .accounts()
            .map_err(|_| "Archive unavailable")?
            .contains_key(id)
    {
        return Err("Unknown account".into());
    }
    Ok(())
}
#[tauri::command]
pub async fn open_accounts(window: WebviewWindow) -> Result<(), String> {
    window
        .navigate(HOME.parse().unwrap())
        .map_err(|_| "Could not open accounts".into())
}
#[tauri::command]
pub async fn list_accounts(
    window: WebviewWindow,
    s: State<'_, Shared>,
) -> Result<BTreeMap<String, String>, String> {
    local(&window)?;
    s.engine
        .db
        .accounts()
        .map_err(|_| "Accounts unavailable".into())
}
#[tauri::command]
pub async fn add_account(
    window: WebviewWindow,
    s: State<'_, Shared>,
    token: String,
) -> Result<(), String> {
    let _lock = s.accounts.lock().await;
    local(&window)?;
    let token = token.trim();
    let (id, name) = s.engine.profile(token).await.map_err(|_| {
        "Tec could not verify this token. Check your connection and profile permission."
    })?;
    local(&window)?;
    platform::vault(window.app_handle(), "save", &id, Some(token)).await?;
    s.engine
        .db
        .account_label(&id, Some(&name))
        .map_err(|_| "Failed to save account".into())
}
#[tauri::command]
pub async fn remove_account(
    window: WebviewWindow,
    s: State<'_, Shared>,
    id: String,
) -> Result<(), String> {
    let _lock = s.accounts.lock().await;
    known(&window, &s, &id)?;
    platform::vault(window.app_handle(), "delete", &id, None).await?;
    s.engine
        .db
        .account_label(&id, None)
        .map_err(|_| "Account list unavailable")?;
    reset(&window, &s).await
}
async fn reset(window: &WebviewWindow, s: &Shared) -> Result<(), String> {
    platform::reset(window).await?;
    s.engine
        .db
        .clear_all()
        .map_err(|_| "Could not clear previous session")?;
    s.tickets.lock().unwrap().clear();
    s.engine.diagnostics.reset();
    Ok(())
}
#[tauri::command]
pub async fn use_account(
    window: WebviewWindow,
    s: State<'_, Shared>,
    id: String,
) -> Result<(), String> {
    let _lock = s.accounts.lock().await;
    known(&window, &s, &id)?;
    let token = platform::vault(window.app_handle(), "read", &id, None).await?;
    let url = s
        .engine
        .web_session(&token)
        .await
        .map_err(|_| "Tec did not issue a web session. Try Tec SSO or replace the token.")?;
    local(&window)?;
    reset(&window, &s).await?;
    window
        .navigate(url)
        .map_err(|_| "Could not open session".into())
}
#[tauri::command]
pub async fn start_sso(
    window: WebviewWindow,
    s: State<'_, Shared>,
    fresh: bool,
) -> Result<(), String> {
    let _lock = s.accounts.lock().await;
    local(&window)?;
    if fresh {
        reset(&window, &s).await?
    }
    window
        .navigate(ORIGIN.parse().unwrap())
        .map_err(|_| "Unable to navigate".into())
}

#[tauri::command]
pub async fn resume_session(window: WebviewWindow) -> Result<bool, String> {
    local(&window)?;
    let w = window.clone();
    let cookies =
        tauri::async_runtime::spawn_blocking(move || w.cookies_for_url(ORIGIN.parse().unwrap()))
            .await
            .map_err(|_| "Cookie store unavailable")?
            .map_err(|_| "Cookie store unavailable")?;
    let raw = cookies
        .iter()
        .map(|c| format!("{}={}", c.name(), c.value()))
        .collect::<Vec<_>>()
        .join("; ");
    if canvas_cache_core::Route::classify("GET", ORIGIN, None)
        .and_then(|r| r.scope(&raw))
        .is_some()
    {
        local(&window)?;
        window
            .navigate(ORIGIN.parse().unwrap())
            .map_err(|_| "Unable to resume")?;
        return Ok(true);
    }
    Ok(false)
}
