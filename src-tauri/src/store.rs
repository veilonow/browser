// Persistent storage layout under the user's config dir:
//   $CONFIG/veilo-browser/
//     profiles/                   ← fingerprint profile JSON files
//     proxies.json                ← saved proxy list
//     user-data/<profile-id>/     ← per-profile user-data-dir for the engine
//     settings.json               ← global app settings

use anyhow::{Context, Result};
use std::path::PathBuf;

/// Folder name under the OS config and data dirs.
pub const APP_DIR: &str = "veilo-browser";

pub fn config_root() -> Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("VEILO_QA_CONFIG_ROOT") {
        let root = PathBuf::from(value);
        if !root.is_absolute() {
            return Err(anyhow::anyhow!(
                "VEILO_QA_CONFIG_ROOT must be an absolute path"
            ));
        }
        std::fs::create_dir_all(&root)?;
        return Ok(root);
    }

    let base = dirs::config_dir().context("OS config dir unavailable")?;
    let root = base.join(APP_DIR);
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
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn debug_qa_config_root_override_is_used() {
        let _guard = ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("VEILO_QA_CONFIG_ROOT");
        let expected =
            std::env::temp_dir().join(format!("veilo-config-root-qa-{}", std::process::id()));
        std::env::set_var("VEILO_QA_CONFIG_ROOT", &expected);

        let actual = config_root().unwrap();

        if let Some(value) = previous {
            std::env::set_var("VEILO_QA_CONFIG_ROOT", value);
        } else {
            std::env::remove_var("VEILO_QA_CONFIG_ROOT");
        }
        assert_eq!(actual, expected);
        let _ = std::fs::remove_dir_all(expected);
    }
}
