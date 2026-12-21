fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
    {
        // The desktop EXE links the rlib. Avoid MinGW auto-exporting Rust internals
        // in the companion cdylib, which can exceed the PE export limit.
        println!("cargo:rustc-link-arg-cdylib=-Wl,--exclude-all-symbols");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,max-page-size=16384");
    }
    if matches!(
        std::env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("windows" | "android")
    ) {
        let manifest = tauri_build::AppManifest::new().commands(&[
            "resolve_reading",
            "graphql_swr_lookup",
            "graphql_cache_store",
            "get_cache_stats",
            "diagnostics",
            "clear_cache",
            "update_settings",
            "trigger_ui_update",
            "open_accounts",
            "list_accounts",
            "add_account",
            "use_account",
            "remove_account",
            "start_sso",
            "resume_session",
        ]);
        tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
            .expect("Tauri build");
    }
}
