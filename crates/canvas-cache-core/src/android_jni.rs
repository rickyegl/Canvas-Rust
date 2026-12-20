//! JNI runs on Chromium IO workers. One crossing handles lookup + scheduling or miss.
use crate::{Engine, Route, Tier};
use jni::{
    objects::{JObject, JString},
    sys::{jboolean, jbyteArray, jint},
    JNIEnv,
};
use std::sync::{Arc, OnceLock};
use tokio::runtime::Handle;

static BACKEND: OnceLock<(Arc<Engine>, Handle)> = OnceLock::new();
pub fn install(engine: Arc<Engine>, handle: Handle) {
    let _ = BACKEND.set((engine, handle));
}
fn intercept(raw: &str, cookie: String, json: &str, main: bool, prefetch: i32) -> Option<Vec<u8>> {
    let (engine, rt) = BACKEND.get()?;
    let Some(route) = Route::classify("GET", raw, None) else {
        engine
            .diagnostics
            .policy
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return None;
    };
    let headers = serde_json::from_str(json).ok()?;
    if main != (route.tier() == Tier::UiHtml) && !route.accepts_frame(&headers) {
        engine
            .diagnostics
            .policy
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return None;
    }
    let request = engine.prepare(route, cookie, headers)?;
    let entry = if main && request.route.quick_navigation() {
        // Only the authenticated main-frame GET can consume a prepared page.
        let prepared = engine.take_page(&request);
        let reason = prepared.as_ref().err().copied().unwrap_or("Served");
        let archived = prepared
            .ok()
            .or_else(|| engine.lookup(&request).ok().flatten());
        engine.diagnostics.page_decision(
            request.route.calendar(),
            archived.is_some(),
            prefetch,
            reason,
        );
        archived.or_else(|| rt.block_on(engine.foreground_miss(request)))?
    } else if let Some(e) = engine.lookup(&request).ok()? {
        if !request.route.tier().ui() {
            let engine = engine.clone();
            rt.spawn(async move { engine.revalidate(request).await });
        }
        e
    } else {
        rt.block_on(engine.foreground_miss(request))?
    };
    let headers = serde_json::to_vec(&entry.headers).ok()?;
    let mut reply = Vec::with_capacity(4 + headers.len() + entry.body.len());
    reply.extend_from_slice(&(headers.len() as u32).to_be_bytes());
    reply.extend(headers);
    reply.extend_from_slice(&entry.body);
    Some(reply)
}

#[no_mangle]
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativeIntercept(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    url: JString<'_>,
    cookie: JString<'_>,
    headers: JString<'_>,
    main: jboolean,
    prefetch: jint,
) -> jbyteArray {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let url: String = env.get_string(&url).ok()?.into();
        let cookie: String = env.get_string(&cookie).ok()?.into();
        let headers: String = env.get_string(&headers).ok()?.into();
        let data = intercept(&url, cookie, &headers, main != 0, prefetch)?;
        Some(env.byte_array_from_slice(&data).ok()?.into_raw())
    }))
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

// Only the native client can start a warmup. Reconstruct the read in Rust, use
// cookies scoped to the destination, and never share data across cache epochs.
fn warm(read: Route, cookie: String, headers: crate::Headers) -> Option<()> {
    let (engine, rt) = BACKEND.get()?;
    let request = engine.prepare(read, cookie, headers)?;
    let engine = engine.clone();
    rt.spawn(async move {
        if request.route.quick_navigation() {
            engine.prepare_page(request).await;
        } else if matches!(engine.lookup(&request), Ok(None)) {
            let _ = engine.fetch_and_cache(request).await;
        }
    });
    Some(())
}

#[no_mangle]
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativeWarmNavigation(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    page: JString<'_>,
    target: JString<'_>,
    cookie: JString<'_>,
    user_agent: JString<'_>,
    language: JString<'_>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Option<()> {
        let page: String = env.get_string(&page).ok()?.into();
        let target: String = env.get_string(&target).ok()?.into();
        let read = Route::classify("GET", &page, None)?.navigation_read(&target)?;
        let cookie: String = env.get_string(&cookie).ok()?.into();
        warm(
            read,
            cookie,
            crate::Headers::from([
                ("accept".into(), "text/html,application/xhtml+xml".into()),
                (
                    "user-agent".into(),
                    env.get_string(&user_agent).ok()?.into(),
                ),
                (
                    "accept-language".into(),
                    env.get_string(&language).ok()?.into(),
                ),
            ]),
        )
    }));
}

#[no_mangle]
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativeWarmMenu(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    page: JString<'_>,
    cookie: JString<'_>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Option<()> {
        let page: String = env.get_string(&page).ok()?.into();
        let read = Route::classify("GET", &page, None)?.menu_read()?;
        let cookie: String = env.get_string(&cookie).ok()?.into();
        warm(
            read,
            cookie,
            crate::Headers::from([
                ("accept".into(), "application/json".into()),
                ("x-requested-with".into(), "XMLHttpRequest".into()),
            ]),
        )
    }));
}

#[no_mangle]
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativeClearPrepared(
    _: JNIEnv<'_>,
    _: JObject<'_>,
) {
    if let Some((engine, _)) = BACKEND.get() {
        engine.clear_prepared();
    }
}
