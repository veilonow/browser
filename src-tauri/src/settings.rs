use crate::store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Settings {
    /// Optional override for the browser engine executable.
    pub browser_path: Option<String>,
    /// Theme: "dark" (default) or "light".
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Geo-IP checker provider used by the proxy "Test" button.
    /// One of "ip-api.com" | "ipapi.co" | "ipwho.is".
    #[serde(default)]
    pub geo_checker: Option<String>,
    /// "fingerprint" (use the screen from the bound fingerprint) or
    /// "real". Unused by the current engine; kept so old settings files load.
    #[serde(default)]
    pub screen_resolution_mode: Option<String>,

    // ---- Local automation HTTP API (axum + JWT bearer) ----
    /// Whether the local API server listens on 127.0.0.1:`api_port`.
    #[serde(default = "default_api_enabled")]
    pub api_enabled: bool,
    /// Port the API binds on 127.0.0.1.
    #[serde(default = "default_api_port")]
    pub api_port: u16,
    /// HS256 signing key for API JWTs.  Auto-generated on first run
    /// (see `ensure_secret`); rotating it invalidates issued tokens.
    #[serde(default)]
    pub api_secret: String,

    // ---- Android Manager sidecar/API ----
    #[serde(default = "default_android_manager_host")]
    pub android_manager_host: String,
    #[serde(default = "default_android_manager_port")]
    pub android_manager_port: u16,
    #[serde(default)]
    pub android_manager_token: String,
    #[serde(default = "default_android_manager_runtime")]
    pub android_manager_runtime: String,
    #[serde(default)]
    pub android_manager_fake_runtime: bool,
    #[serde(default = "default_android_auto_create_default_instance")]
    pub android_auto_create_default_instance: bool,
    /// Open the Veilo profile-check page when a profile launches.
    #[serde(default = "default_open_check_on_launch")]
    pub open_check_on_launch: bool,

    // ---- Curated extensions (Chromium profiles) ----
    /// Master switch for loading catalog extensions into profiles.
    #[serde(default = "default_extensions_enabled")]
    pub extensions_enabled: bool,
    /// Chrome Web Store ids to load; Cookie-Editor ships enabled by default.
    #[serde(default = "default_extension_ids")]
    pub extension_ids: Vec<String>,

    // ---- Profile warm-up ----
    /// Sites a warm-up visits; empty = the built-in default list.
    #[serde(default)]
    pub warmup_sites: Vec<String>,
    /// Seconds a warm-up dwells on each page (0 = default).
    #[serde(default)]
    pub warmup_dwell_secs: u64,
}

fn default_theme() -> String {
    "dark".into()
}

fn default_api_enabled() -> bool {
    true
}

fn default_api_port() -> u16 {
    40325
}

fn default_android_manager_host() -> String {
    "127.0.0.1".into()
}
fn default_android_manager_port() -> u16 {
    40327
}
fn default_android_manager_runtime() -> String {
    #[cfg(target_os = "windows")]
    {
        "windows_avd".into()
    }
    #[cfg(not(target_os = "windows"))]
    {
        "redroid".into()
    }
}
fn default_open_check_on_launch() -> bool {
    true
}

fn default_extensions_enabled() -> bool {
    true
}

fn default_extension_ids() -> Vec<String> {
    vec![crate::extensions::COOKIE_EDITOR_ID.to_string()]
}

fn default_android_auto_create_default_instance() -> bool {
    true
}

pub fn load() -> Result<Settings> {
    let path = store::settings_path()?;
    if !path.exists() {
        return Ok(Settings {
            browser_path: None,
            theme: default_theme(),
            geo_checker: Some("ip-api.com".into()),
            screen_resolution_mode: Some("fingerprint".into()),
            api_enabled: default_api_enabled(),
            api_port: default_api_port(),
            api_secret: String::new(),
            android_manager_host: default_android_manager_host(),
            android_manager_port: default_android_manager_port(),
            android_manager_token: String::new(),
            android_manager_runtime: default_android_manager_runtime(),
            android_manager_fake_runtime: false,
            android_auto_create_default_instance: default_android_auto_create_default_instance(),
            open_check_on_launch: default_open_check_on_launch(),
            extensions_enabled: default_extensions_enabled(),
            extension_ids: default_extension_ids(),
            warmup_sites: Vec::new(),
            warmup_dwell_secs: 0,
        });
    }
    let body = fs::read_to_string(&path)?;
    Ok(serde_json::from_str(&body).unwrap_or_default())
}

/// Load settings, generating + persisting the API JWT secret if it's
/// still empty.  Call once at startup before the server reads it.
pub fn ensure_secret() -> Result<Settings> {
    let mut s = load()?;
    if s.api_secret.is_empty() {
        s.api_secret = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        save(&s)?;
    }
    Ok(s)
}

pub fn save(s: &Settings) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    fs::write(store::settings_path()?, body)?;
    Ok(())
}
