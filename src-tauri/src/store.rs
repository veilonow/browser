// Persistent storage layout under the user's config dir:
//   $CONFIG/brproxies-launcher/
//     profiles/                   ← fingerprint profile JSON files
//     proxies.json                ← saved proxy list
//     user-data/<profile-id>/     ← per-profile user-data-dir for BrProxies
//     settings.json               ← global app settings

use anyhow::{Context, Result};
use std::path::PathBuf;

pub fn config_root() -> Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("BRPROXIES_QA_CONFIG_ROOT") {
        let root = PathBuf::from(value);
        if !root.is_absolute() {
            return Err(anyhow::anyhow!(
                "BRPROXIES_QA_CONFIG_ROOT must be an absolute path"
            ));
        }
        std::fs::create_dir_all(&root)?;
        return Ok(root);
    }

    let base = dirs::config_dir().context("OS config dir unavailable")?;
    let root = base.join("brproxies-launcher");
    let legacy = base.join("shardx-launcher");
    if !root.exists() && legacy.exists() {
        std::fs::rename(&legacy, &root).or_else(|_| {
            std::fs::create_dir_all(&root)?;
            Ok::<(), std::io::Error>(())
        })?;
    }
    std::fs::create_dir_all(&root)?;
    Ok(root)
}

pub fn profiles_dir() -> Result<PathBuf> {
    let p = config_root()?.join("profiles");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

pub fn fingerprints_dir() -> Result<PathBuf> {
    let p = config_root()?.join("fingerprints");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

/// Cached Widevine CDM, seeded from a host Chrome install (or
/// downloaded from the project's git LFS bucket for end users).  When
/// present, every freshly-created profile's user-data-dir gets a
/// pre-warmed `WidevineCdm/` copy so the browser doesn't sit waiting
/// on the component updater the first time a DRM page (Netflix /
/// Spotify / etc.) loads.
pub fn widevine_cache_dir() -> Result<PathBuf> {
    Ok(config_root()?.join("widevine-cdm"))
}

pub fn user_data_root() -> Result<PathBuf> {
    let p = config_root()?.join("user-data");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

pub fn proxies_path() -> Result<PathBuf> {
    Ok(config_root()?.join("proxies.json"))
}

pub fn settings_path() -> Result<PathBuf> {
    Ok(config_root()?.join("settings.json"))
}

pub fn android_manager_dir() -> Result<PathBuf> {
    let p = config_root()?.join("android-manager");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

pub fn android_manager_config_path() -> Result<PathBuf> {
    Ok(android_manager_dir()?.join("config.json"))
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn debug_qa_config_root_override_is_used() {
        let _guard = ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("BRPROXIES_QA_CONFIG_ROOT");
        let expected =
            std::env::temp_dir().join(format!("brproxies-config-root-qa-{}", std::process::id()));
        std::env::set_var("BRPROXIES_QA_CONFIG_ROOT", &expected);

        let actual = config_root().unwrap();

        if let Some(value) = previous {
            std::env::set_var("BRPROXIES_QA_CONFIG_ROOT", value);
        } else {
            std::env::remove_var("BRPROXIES_QA_CONFIG_ROOT");
        }
        assert_eq!(actual, expected);
        let _ = std::fs::remove_dir_all(expected);
    }
}
