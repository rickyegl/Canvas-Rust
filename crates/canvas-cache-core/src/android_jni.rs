//! JNI runs on Chromium IO workers. One crossing handles lookup + scheduling or miss.
use crate::{Engine, Route, Tier};
use jni::{
    objects::{JObject, JString},
    sys::{jboolean, jbyteArray, jint, jstring},
    JNIEnv,
};
use std::sync::{Arc, OnceLock};
use tokio::runtime::Handle;

static BACKEND: OnceLock<(Arc<Engine>, Handle)> = OnceLock::new();
pub fn install(engine: Arc<Engine>, handle: Handle) {
    let _ = BACKEND.set((engine, handle));
}
fn intercept(
    raw: &str,
    cookie: String,
    json: &str,
    main: bool,
    module_check: jint,
) -> Option<Vec<u8>> {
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
    let document = main && request.route.tier() == Tier::UiHtml;
    let report = |source| {
        if document {
            if (0..=30_000).contains(&module_check) {
                engine.after_module_visit(&request);
            }
            engine.diagnostics.page_decision(
                request.route.url.path(),
                source,
                request.storage_key().starts_with("user-"),
                Some(module_check),
            );
        }
    };
    let (entry, cookies) = if let Some(e) = engine.lookup(&request).ok()? {
        report("SQLite");
        if request.route.tier() != Tier::UiAsset {
            let engine = engine.clone();
            rt.spawn(async move { engine.revalidate(request).await });
        }
        (e, Vec::new())
    } else {
        match rt.block_on(engine.fetch_and_cache(request.clone())) {
            Ok(live) => {
                report("Network");
                let c = live.take_cookies();
                (live.entry, c)
            }
            Err(_) => {
                report("WebView");
                engine
                    .diagnostics
                    .browser
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return None;
            }
        }
    };
    let headers =
        serde_json::to_vec(&serde_json::json!({"headers":entry.headers,"cookies":cookies})).ok()?;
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
    module_check: jint,
) -> jbyteArray {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let url: String = env.get_string(&url).ok()?.into();
        let cookie: String = env.get_string(&cookie).ok()?.into();
        let headers: String = env.get_string(&headers).ok()?.into();
        let data = intercept(&url, cookie, &headers, main != 0, module_check)?;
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
        if matches!(engine.lookup(&request), Ok(None)) {
            let _ = engine.fetch_and_cache(request).await;
        }
    });
    Some(())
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
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativeLogout(
    _: JNIEnv<'_>,
    _: JObject<'_>,
) {
    if let Some((engine, _)) = BACKEND.get() {
        let _ = engine.db.clear_all();
        engine.diagnostics.reset();
    }
}

#[no_mangle]
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativeModulePage(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    source: JString<'_>,
    target: JString<'_>,
) -> jboolean {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Option<bool> {
        let source: String = env.get_string(&source).ok()?.into();
        let target: String = env.get_string(&target).ok()?.into();
        Some(crate::policy::module_page_redirect(&source, &target))
    }))
    .ok()
    .flatten()
    .unwrap_or(false) as jboolean
}

#[no_mangle]
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativePrepareReadings(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    page: JString<'_>,
    cookie: JString<'_>,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Option<()> {
        let (engine, rt) = BACKEND.get()?;
        let page: String = env.get_string(&page).ok()?.into();
        let cookie: String = env.get_string(&cookie).ok()?.into();
        rt.spawn(async move {
            engine.prepare_readings(&page, cookie).await;
        });
        Some(())
    }));
}

#[no_mangle]
pub extern "system" fn Java_mx_canvasinstant_app_CanvasClient_nativeReadingTarget(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    page: JString<'_>,
    gate: JString<'_>,
    cookie: JString<'_>,
) -> jstring {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Option<jstring> {
        let (engine, _) = BACKEND.get()?;
        let page: String = env.get_string(&page).ok()?.into();
        let gate: String = env.get_string(&gate).ok()?.into();
        let cookie: String = env.get_string(&cookie).ok()?.into();
        let target = engine.reading_target(&page, &gate, &cookie)?;
        Some(env.new_string(target).ok()?.into_raw())
    }))
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}
