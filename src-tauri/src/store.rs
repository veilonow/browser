// Persistent storage layout under the user's config dir:
//   $CONFIG/veilo-browser/
//     account.json                ← signed-in account (device id, token, license)
//     active.json                 ← which account's data is active right now
//     proxies.json                ← saved proxy list (global)
//     settings.json               ← global app settings
//     accounts/<account>/         ← everything that belongs to one account:
//       profiles/                 ← fingerprint profile JSON files
//       user-data/<profile-id>/   ← per-profile user-data-dir for the engine
//       fingerprints/             ← premium fingerprint library
//       deleted.json              ← ids deleted locally, pending a cloud tombstone push
// Before an account is active (brand-new or signed out) the per-account folders fall
// back to the config root, which is also where pre-cloud installs kept them.

use anyhow::{Context, Result};
use std::path::PathBuf;
use std::sync::Mutex;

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

// ---------- active account ----------

// Cached active account: None = not loaded yet; Some(inner) = loaded, inner is the
// account id or None when signed out. Loaded lazily from active.json so the store
// works without a startup hook.
static ACTIVE: Mutex<Option<Option<String>>> = Mutex::new(None);

fn active_path() -> Result<PathBuf> {
    Ok(config_root()?.join("active.json"))
}

/// Keep ids to a safe folder name; account ids are numeric but stay defensive.
fn account_slug(account: &str) -> String {
    let s: String = account
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches('_').to_string();
    if s.is_empty() {
        "acct".to_string()
    } else {
        s
    }
}

/// The account whose data is currently active, or None when signed out.
pub fn active_account() -> Option<String> {
    let mut cache = ACTIVE.lock().unwrap();
    if cache.is_none() {
        let loaded = active_path()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("account").and_then(|a| a.as_str().map(String::from)));
        *cache = Some(loaded);
    }
    cache.clone().flatten()
}

/// Point the per-account folders at `account` (or None when signing out) and persist it.
pub fn set_active_account(account: Option<&str>) -> Result<()> {
    let value = account.map(|s| s.to_string());
    std::fs::write(
        active_path()?,
        serde_json::to_vec(&serde_json::json!({ "account": value }))?,
    )?;
    *ACTIVE.lock().unwrap() = Some(value);
    Ok(())
}

/// Root of the active account's data; the config root itself when no account is active.
pub fn account_root() -> Result<PathBuf> {
    match active_account() {
        Some(acct) => {
            let p = config_root()?.join("accounts").join(account_slug(&acct));
            std::fs::create_dir_all(&p)?;
            Ok(p)
        }
        None => config_root(),
    }
}

pub fn profiles_dir() -> Result<PathBuf> {
    let p = account_root()?.join("profiles");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

pub fn fingerprints_dir() -> Result<PathBuf> {
    let p = account_root()?.join("fingerprints");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

pub fn user_data_root() -> Result<PathBuf> {
    let p = account_root()?.join("user-data");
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

/// One-time move of pre-cloud profiles (and their user-data / fingerprints) from the
/// config root into the active account the first time it is used. Returns whether
/// anything moved. Does nothing when signed out or already migrated.
pub fn migrate_legacy_into_active() -> Result<bool> {
    if active_account().is_none() {
        return Ok(false);
    }
    let root = config_root()?;
    let acct = account_root()?;
    // account_root() can equal config_root() only when signed out, already handled.
    if acct == root || acct.join("profiles").exists() || !root.join("profiles").exists() {
        return Ok(false);
    }
    let mut moved = false;
    for name in ["profiles", "user-data", "fingerprints"] {
        let from = root.join(name);
        let to = acct.join(name);
        if from.exists() && !to.exists() {
            if std::fs::rename(&from, &to).is_ok() {
                moved = true;
            }
        }
    }
    Ok(moved)
}

// ---------- deletion tombstones (pending cloud push) ----------

fn tombstones_path() -> Result<PathBuf> {
    Ok(account_root()?.join("deleted.json"))
}

/// Ids permanently deleted locally that still need a tombstone pushed to the cloud.
pub fn tombstones() -> Result<Vec<String>> {
    let path = tombstones_path()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?).unwrap_or_default())
}

/// Record a permanently deleted profile so its deletion reaches the cloud.
pub fn add_tombstone(id: &str) -> Result<()> {
    if active_account().is_none() || id.is_empty() {
        return Ok(());
    }
    let mut ids = tombstones()?;
    if !ids.iter().any(|x| x == id) {
        ids.push(id.to_string());
        std::fs::write(tombstones_path()?, serde_json::to_vec(&ids)?)?;
    }
    Ok(())
}

/// Drop tombstones the cloud has accepted.
pub fn clear_tombstones(done: &[String]) -> Result<()> {
    let ids: Vec<String> = tombstones()?
        .into_iter()
        .filter(|x| !done.contains(x))
        .collect();
    std::fs::write(tombstones_path()?, serde_json::to_vec(&ids)?)?;
    Ok(())
}

#[cfg(all(test, debug_assertions))]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Reset the active-account cache so a test's active.json (or absence) is re-read.
    pub(crate) fn reset_active_cache() {
        *ACTIVE.lock().unwrap() = None;
    }

    #[test]
    fn debug_qa_config_root_override_is_used() {
        let _guard = ENV_LOCK.lock().unwrap();
        let previous = std::env::var_os("VEILO_QA_CONFIG_ROOT");
        let expected =
            std::env::temp_dir().join(format!("veilo-config-root-qa-{}", std::process::id()));
        std::env::set_var("VEILO_QA_CONFIG_ROOT", &expected);
        reset_active_cache();

        let actual = config_root().unwrap();

        if let Some(value) = previous {
            std::env::set_var("VEILO_QA_CONFIG_ROOT", value);
        } else {
            std::env::remove_var("VEILO_QA_CONFIG_ROOT");
        }
        assert_eq!(actual, expected);
        let _ = std::fs::remove_dir_all(expected);
    }

    #[test]
    fn profiles_dir_is_scoped_per_account_and_signed_out_uses_root() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("veilo-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("VEILO_QA_CONFIG_ROOT", &root);
        reset_active_cache();

        // Signed out: profiles live at the config root (pre-cloud location).
        set_active_account(None).unwrap();
        assert_eq!(profiles_dir().unwrap(), root.join("profiles"));

        // Two accounts get two distinct folders.
        set_active_account(Some("101")).unwrap();
        let a = profiles_dir().unwrap();
        set_active_account(Some("202")).unwrap();
        let b = profiles_dir().unwrap();
        assert_eq!(a, root.join("accounts").join("101").join("profiles"));
        assert_eq!(b, root.join("accounts").join("202").join("profiles"));
        assert_ne!(a, b);

        std::env::remove_var("VEILO_QA_CONFIG_ROOT");
        reset_active_cache();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_profiles_migrate_into_the_first_account() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("veilo-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("VEILO_QA_CONFIG_ROOT", &root);
        reset_active_cache();

        // A pre-cloud install: a profile sits at the config root while signed out.
        set_active_account(None).unwrap();
        std::fs::create_dir_all(root.join("profiles")).unwrap();
        std::fs::write(root.join("profiles").join("p1.json"), "{}").unwrap();

        // First sign-in migrates it into that account's folder.
        set_active_account(Some("101")).unwrap();
        assert!(migrate_legacy_into_active().unwrap());
        assert!(root
            .join("accounts")
            .join("101")
            .join("profiles")
            .join("p1.json")
            .exists());
        assert!(!root.join("profiles").exists());
        // Idempotent: a second run moves nothing.
        assert!(!migrate_legacy_into_active().unwrap());

        std::env::remove_var("VEILO_QA_CONFIG_ROOT");
        reset_active_cache();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tombstones_round_trip_and_clear() {
        let _guard = ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("veilo-tomb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::env::set_var("VEILO_QA_CONFIG_ROOT", &root);
        reset_active_cache();
        set_active_account(Some("101")).unwrap();

        assert!(tombstones().unwrap().is_empty());
        add_tombstone("a").unwrap();
        add_tombstone("a").unwrap(); // de-duplicates
        add_tombstone("b").unwrap();
        assert_eq!(
            tombstones().unwrap(),
            vec!["a".to_string(), "b".to_string()]
        );
        clear_tombstones(&["a".to_string()]).unwrap();
        assert_eq!(tombstones().unwrap(), vec!["b".to_string()]);

        std::env::remove_var("VEILO_QA_CONFIG_ROOT");
        reset_active_cache();
        let _ = std::fs::remove_dir_all(&root);
    }
}
