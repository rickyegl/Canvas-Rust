fn main() {
    if matches!(
        std::env::var("CARGO_CFG_TARGET_OS").as_deref(),
        Ok("windows" | "android")
    ) {
        let manifest = tauri_build::AppManifest::new().commands(&[
            "graphql_swr_lookup",
            "graphql_cache_store",
            "get_cache_stats",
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
