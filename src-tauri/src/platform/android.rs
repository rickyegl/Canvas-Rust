use canvas_cache_core::{android_jni, Engine};
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{
    plugin::{Builder, PluginHandle, TauriPlugin},
    AppHandle, Manager, WebviewWindow, Wry,
};
struct Mobile(PluginHandle<Wry>);
pub fn plugin() -> TauriPlugin<Wry> {
    Builder::new("canvas-intercept")
        .setup(|app, api| {
            let handle =
                api.register_android_plugin("mx.canvasinstant.app", "CanvasInterceptPlugin")?;
            app.manage(Mobile(handle));
            Ok(())
        })
        .build()
}
pub fn attach(_: &WebviewWindow, e: Arc<Engine>) -> tauri::Result<()> {
    android_jni::install(e, tauri::async_runtime::handle().inner().clone());
    Ok(())
}
pub async fn vault(
    app: &AppHandle,
    op: &str,
    id: &str,
    value: Option<&str>,
) -> Result<String, String> {
    let result: Value = app
        .state::<Mobile>()
        .0
        .run_mobile_plugin_async("vault", json!({"op":op,"id":id,"value":value}))
        .await
        .map_err(|_| "Android Keystore unavailable")?;
    Ok(result["value"].as_str().unwrap_or_default().to_string())
}
pub async fn reset(w: &WebviewWindow) -> Result<(), String> {
    w.state::<Mobile>()
        .0
        .run_mobile_plugin_async::<Value>("resetSession", json!({}))
        .await
        .map(|_| ())
        .map_err(|_| "Reset failed".into())
}
