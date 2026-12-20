use canvas_cache_core::{
    diff::{Entry, MAX_BODY, RESPONSE_HEADERS},
    Engine, Headers, Route, Tier,
};
use std::sync::Arc;
use tauri::{AppHandle, WebviewWindow};
use webview2_com::{
    CoTaskMemPWSTR, GetCookiesCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    WebResourceRequestedEventHandler, WebResourceResponseReceivedEventHandler,
    WebResourceResponseViewGetContentCompletedHandler,
};
use windows::{
    core::{Interface, Result as WinResult, HSTRING, PWSTR},
    Win32::{Security::Credentials::*, UI::Shell::SHCreateMemStream},
};

fn string(call: impl FnOnce(*mut PWSTR) -> WinResult<()>) -> Option<String> {
    let mut p = PWSTR::null();
    call(&mut p).ok()?;
    if p.is_null() {
        return None;
    }
    Some(CoTaskMemPWSTR::from(p).to_string())
}
unsafe fn inspect(req: &ICoreWebView2WebResourceRequest) -> Option<(Route, Headers, String)> {
    let method = string(|p| req.Method(p))?;
    if method != "GET" {
        return None;
    }
    let route = Route::classify(&method, &string(|p| req.Uri(p))?, None)?;
    let h = req.Headers().ok()?;
    let read = |k: &str| string(|p| h.GetHeader(&HSTRING::from(k), p)).filter(|v| !v.is_empty());
    let headers = [
        "accept",
        "accept-language",
        "user-agent",
        "x-csrf-token",
        "x-requested-with",
        "range",
        "authorization",
        "origin",
        "sec-fetch-site",
        "sec-fetch-dest",
        "referer",
        "if-range",
        "x-canvas-user-id",
    ]
    .iter()
    .filter_map(|&k| read(k).map(|v| (k.to_owned(), v)))
    .collect();
    if !route.accepts(&headers)
        || (route.calendar()
            && headers.get("sec-fetch-dest").is_some_and(|v| v == "iframe")
            && !route.accepts_frame(&headers))
    {
        return None;
    }
    let cookie = read("cookie").unwrap_or_default();
    Some((route, headers, cookie))
}
unsafe fn serve(
    engine: Arc<Engine>,
    env: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    route: Route,
    h: Headers,
    cookie: String,
) -> WinResult<()> {
    let Some(r) = engine.prepare(route, cookie, h) else {
        return Ok(());
    };
    let Ok(Some(e)) = engine.lookup(&r) else {
        return Ok(());
    };
    let Some(stream) = SHCreateMemStream(Some(&e.body)) else {
        return Ok(());
    };
    let mut headers = String::from("X-Canvas-Instant: hit\r\n");
    for (k, v) in e.headers {
        headers.push_str(&format!("{k}: {v}\r\n"));
    }
    let response =
        env.CreateWebResourceResponse(&stream, 200, &HSTRING::from("OK"), &HSTRING::from(headers))?;
    args.SetResponse(&response)?;
    if r.route.tier() != Tier::UiAsset {
        tauri::async_runtime::spawn(async move {
            engine.revalidate(r).await;
        });
    }
    Ok(())
}
unsafe fn request(
    engine: Arc<Engine>,
    env: &ICoreWebView2Environment,
    manager: &ICoreWebView2CookieManager,
    args: ICoreWebView2WebResourceRequestedEventArgs,
) -> WinResult<()> {
    let req = args.Request()?;
    if string(|p| req.Uri(p))
        .and_then(|raw| url::Url::parse(&raw).ok())
        .is_some_and(|url| {
            url.origin().ascii_serialization() == canvas_cache_core::ORIGIN
                && url
                    .path_segments()
                    .is_some_and(|mut parts| parts.any(|s| s.eq_ignore_ascii_case("logout")))
        })
    {
        let _ = engine.db.clear_all();
        engine.diagnostics.reset();
        return Ok(());
    }
    let Some((route, headers, cookie)) = inspect(&req) else {
        engine
            .diagnostics
            .policy
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Ok(());
    };
    if !route.local() || !cookie.is_empty() {
        return serve(engine, env, &args, route, headers, cookie);
    }
    // WebView2 can omit Cookie at WebResourceRequested. Use the exact URL (path-scoped
    // cookies) and a deferral instead of pumping the STA or reusing a signed-out jar.
    let deferral = args.GetDeferral()?;
    let finish = deferral.clone();
    let env = env.clone();
    let url = HSTRING::from(route.url());
    let handler = GetCookiesCompletedHandler::create(Box::new(move |status, list| {
        if let (Ok(()), Some(list)) = (status, list) {
            let mut count = 0;
            let mut pairs = Vec::new();
            if list.Count(&mut count).is_ok() {
                for i in 0..count {
                    if let Ok(c) = list.GetValueAtIndex(i) {
                        if let (Some(k), Some(v)) = (string(|p| c.Name(p)), string(|p| c.Value(p)))
                        {
                            pairs.push(format!("{k}={v}"));
                        }
                    }
                }
                let _ = serve(engine, &env, &args, route, headers, pairs.join("; "));
            }
        }
        finish.Complete()
    }));
    if manager.GetCookies(&url, &handler).is_err() {
        deferral.Complete()?;
    }
    Ok(())
}
unsafe fn received(
    engine: Arc<Engine>,
    args: ICoreWebView2WebResourceResponseReceivedEventArgs,
) -> WinResult<()> {
    let Some((route, h, cookie)) = inspect(&args.Request()?) else {
        return Ok(());
    };
    let Some(r) = engine.prepare(route, cookie, h) else {
        return Ok(());
    };
    let res = args.Response()?;
    let mut status = 0;
    res.StatusCode(&mut status)?;
    if status != 200 {
        return Ok(());
    }
    let h = res.Headers()?;
    let read = |k: &str| string(|p| h.GetHeader(&HSTRING::from(k), p)).filter(|v| !v.is_empty());
    if read("x-canvas-instant").is_some()
        || read("content-length")
            .and_then(|s| s.parse::<usize>().ok())
            .is_some_and(|n| n > MAX_BODY)
    {
        return Ok(());
    }
    let headers: Headers = RESPONSE_HEADERS
        .iter()
        .filter_map(|&k| read(k).map(|v| (k.to_owned(), v)))
        .collect();
    if !headers.contains_key("content-type") {
        return Ok(());
    }
    // WebView2 applies live cookies. Observe separate lines to recognize
    // session refreshes without persisting any cookie headers.
    let mut cookies = Vec::new();
    if r.route.local() {
        if let Ok(iter) = h.GetHeaders(&HSTRING::from("Set-Cookie")) {
            let mut more = windows::core::BOOL::default();
            iter.HasCurrentHeader(&mut more)?;
            while more.as_bool() {
                let (mut name, mut value) = (PWSTR::null(), PWSTR::null());
                iter.GetCurrentHeader(&mut name, &mut value)?;
                let _name = CoTaskMemPWSTR::from(name);
                if !value.is_null() {
                    cookies.push(CoTaskMemPWSTR::from(value).to_string());
                }
                iter.MoveNext(&mut more)?;
            }
        }
    }
    res.GetContent(&WebResourceResponseViewGetContentCompletedHandler::create(
        Box::new(move |status, stream| {
            if status.is_err() {
                return Ok(());
            }
            let Some(stream) = stream else { return Ok(()) };
            let mut buf = vec![0u8; 65536];
            let mut bytes = Vec::new();
            loop {
                let mut n = 0;
                let result = stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut n));
                if result.is_err() || bytes.len() + n as usize > MAX_BODY {
                    return Ok(());
                }
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n as usize]);
            }
            tauri::async_runtime::spawn_blocking(move || {
                if let Ok(entry) = Entry::validate(&r.route, 200, headers, bytes) {
                    let _ = engine.observe_response(&r, &entry, &cookies);
                }
            });
            Ok(())
        }),
    ))
}
unsafe fn register(
    core: ICoreWebView2,
    env: ICoreWebView2Environment,
    engine: Arc<Engine>,
) -> WinResult<()> {
    let v2 = core.cast::<ICoreWebView2_2>()?;
    for filter in [
        "https://experiencia21.tec.mx/*",
        "https://*.instructure.com/*",
        "https://du11hjcvx0uqb.cloudfront.net/*",
    ] {
        core.AddWebResourceRequestedFilter(
            &HSTRING::from(filter),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        )?;
    }
    let manager = v2.CookieManager()?;
    let mut token = 0;
    let e = engine.clone();
    core.add_WebResourceRequested(
        &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let _ = request(e.clone(), &env, &manager, args);
            }
            Ok(())
        })),
        &mut token,
    )?;
    v2.add_WebResourceResponseReceived(
        &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let _ = received(engine.clone(), args);
            }
            Ok(())
        })),
        &mut token,
    )?;
    Ok(())
}
pub fn attach(w: &WebviewWindow, e: Arc<Engine>) -> tauri::Result<()> {
    w.with_webview(move |wv| unsafe {
        if let Err(err) = wv
            .controller()
            .CoreWebView2()
            .and_then(|core| register(core, wv.environment(), e))
        {
            eprintln!("WebView2 interception unavailable: {:?}", err.code());
        }
    })
}
pub async fn vault(
    _app: &AppHandle,
    op: &str,
    id: &str,
    value: Option<&str>,
) -> Result<String, String> {
    let target = HSTRING::from(format!("CanvasInstant/Tec/{id}"));
    let fail = |_: windows::core::Error| "Windows Credential Manager unavailable".to_string();
    unsafe {
        match op {
            "save" => {
                let value = value.ok_or("No key")?;
                let credential = CREDENTIALW {
                    Type: CRED_TYPE_GENERIC,
                    TargetName: PWSTR(target.as_ptr() as *mut _),
                    CredentialBlobSize: value.len() as u32,
                    CredentialBlob: value.as_ptr() as *mut _,
                    Persist: CRED_PERSIST_LOCAL_MACHINE,
                    ..Default::default()
                };
                CredWriteW(&credential, 0).map_err(fail)?;
            }
            "read" => {
                let mut p = std::ptr::null_mut();
                CredReadW(&target, CRED_TYPE_GENERIC, None, &mut p).map_err(fail)?;
                let data = if (*p).CredentialBlobSize == 0 {
                    vec![]
                } else {
                    std::slice::from_raw_parts(
                        (*p).CredentialBlob,
                        (*p).CredentialBlobSize as usize,
                    )
                    .to_vec()
                };
                CredFree(p.cast());
                return String::from_utf8(data).map_err(|_| "Invalid credential".into());
            }
            "delete" => {
                if let Err(err) = CredDeleteW(&target, CRED_TYPE_GENERIC, None) {
                    if err.code().0 as u32 != 0x80070490 {
                        return Err(fail(err));
                    }
                }
            }
            _ => return Err("Unknown operation".into()),
        }
    }
    Ok(String::new())
}

// Wry returns as soon as cleanup is scheduled. Wait for completion before navigating
// to a one-use session URL so the previous cleanup cannot erase the next login.
pub async fn reset(w: &WebviewWindow) -> Result<(), String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    w.with_webview(move |wv| unsafe {
        let begin = || -> WinResult<()> {
            let profile = wv
                .controller()
                .CoreWebView2()?
                .cast::<ICoreWebView2_13>()?
                .Profile()?
                .cast::<ICoreWebView2Profile2>()?;
            profile.ClearBrowsingDataAll(&webview2_com::ClearBrowsingDataCompletedHandler::create(
                Box::new(move |result| {
                    let _ = tx.send(result.is_ok());
                    Ok(())
                }),
            ))
        };
        let _ = begin();
    })
    .map_err(|_| "WebView2 unavailable")?;
    match tokio::time::timeout(std::time::Duration::from_secs(20), rx).await {
        Ok(Ok(true)) => Ok(()),
        _ => Err("Could not clear previous WebView2 session".into()),
    }
}
