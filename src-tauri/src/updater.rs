//! App self-update from the latest GitHub release of veilonow/browser.
//! The installer is checked against the sha256 GitHub publishes for the asset,
//! then msiexec upgrades in place and the app restarts itself.

use anyhow::{bail, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::Emitter;
use tokio::io::AsyncWriteExt;

const RELEASES_API: &str = "https://api.github.com/repos/veilonow/browser/releases/latest";

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Installer {
    pub name: String,
    pub url: String,
    pub sha256: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct LauncherVersionInfo {
    pub current: String,
    pub latest: Option<String>,
    pub update_available: bool,
    pub release_url: Option<String>,
    /// True when this build can install the update by itself (Windows with a verified .msi).
    pub can_install: bool,
}

fn norm_ver(v: &str) -> &str {
    v.strip_prefix('v').unwrap_or(v)
}

/// Numeric dotted-version compare; non-numeric parts compare as text.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let a: Vec<_> = norm_ver(latest).split('.').collect();
    let b: Vec<_> = norm_ver(current).split('.').collect();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or("0");
        let y = b.get(i).copied().unwrap_or("0");
        match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(xn), Ok(yn)) if xn != yn => return xn > yn,
            (Ok(_), Ok(_)) => {}
            _ if x != y => return x > y,
            _ => {}
        }
    }
    false
}

/// The release's installer for `version`, only when GitHub lists its sha256 digest.
pub fn pick_installer(release: &serde_json::Value, version: &str) -> Option<Installer> {
    let want = format!("_{}_x64_en-US.msi", norm_ver(version));
    release["assets"].as_array()?.iter().find_map(|a| {
        let name = a["name"].as_str()?;
        if !name.ends_with(&want) {
            return None;
        }
        let sha = a["digest"].as_str()?.strip_prefix("sha256:")?;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Installer {
            name: name.to_string(),
            url: a["browser_download_url"].as_str()?.to_string(),
            sha256: sha.to_ascii_lowercase(),
        })
    })
}

fn client(current: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(format!("veilo-browser/{current}"))
        .build()
        .unwrap_or_default()
}

async fn latest_release(current: &str) -> Option<serde_json::Value> {
    let resp = client(current)
        .get(RELEASES_API)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json().await.ok()
}

#[tauri::command]
pub async fn launcher_update_check(app: tauri::AppHandle) -> Result<LauncherVersionInfo, String> {
    let current = app.package_info().version.to_string();
    let Some(body) = latest_release(&current).await else {
        return Ok(LauncherVersionInfo {
            current,
            latest: None,
            update_available: false,
            release_url: None,
            can_install: false,
        });
    };
    let latest = body["tag_name"].as_str().map(String::from);
    let update_available = latest.as_deref().is_some_and(|l| is_newer(l, &current));
    let can_install = cfg!(windows)
        && update_available
        && latest.as_deref().and_then(|l| pick_installer(&body, l)).is_some();
    Ok(LauncherVersionInfo {
        current,
        latest,
        update_available,
        release_url: body["html_url"].as_str().map(String::from),
        can_install,
    })
}

/// Downloads and verifies the latest installer, closes running profiles, starts
/// msiexec and exits; a helper relaunches the app once the upgrade has finished.
#[tauri::command]
pub async fn launcher_update_install(app: tauri::AppHandle) -> Result<(), String> {
    install(&app).await.map_err(|e| format!("{e:#}"))
}

async fn install(app: &tauri::AppHandle) -> Result<()> {
    if !cfg!(windows) {
        bail!("Automatic updates are only available on Windows");
    }
    let current = app.package_info().version.to_string();
    let body = latest_release(&current).await.context("Could not reach GitHub")?;
    let latest = body["tag_name"].as_str().context("No release found")?.to_string();
    if !is_newer(&latest, &current) {
        bail!("Already up to date");
    }
    let inst = pick_installer(&body, &latest).context("This release has no verified Windows installer")?;

    let dir = std::env::temp_dir().join("veilo-browser-update");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&inst.name);
    let mut resp = client(&current)
        .get(&inst.url)
        .send()
        .await?
        .error_for_status()
        .context("Download failed")?;
    let total = resp.content_length().unwrap_or(0);
    let mut file = tokio::fs::File::create(&path).await?;
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    while let Some(chunk) = resp.chunk().await? {
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        received += chunk.len() as u64;
        let _ = app.emit("update:progress", serde_json::json!({ "received": received, "total": total }));
    }
    file.flush().await?;
    drop(file);
    let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if digest != inst.sha256 {
        let _ = std::fs::remove_file(&path);
        bail!("The downloaded installer failed verification; nothing was installed");
    }

    // The installer replaces files the running browsers do not hold, but an
    // update mid-session would leave profiles on the old engine path; close them.
    let tracker = crate::process::Tracker::shared();
    for p in tracker.running() {
        let _ = tracker.kill(&p.profile_id).await;
    }

    run_installer_then_relaunch(&path)?;
    app.exit(0);
    Ok(())
}

/// Asks for elevation while the app still has the foreground (a UAC prompt raised by a
/// background helper only blinks in the taskbar), then leaves a helper that reopens the
/// app once msiexec has finished. msiexec writes its log next to the installer.
#[cfg(windows)]
fn run_installer_then_relaunch(msi: &std::path::Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::GetProcessId;
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let log = msi.with_extension("log");
    let params = format!("/i \"{}\" /passive /norestart /L*v \"{}\"", msi.display(), log.display());
    let verb = wide("runas".as_ref());
    let file = wide("msiexec.exe".as_ref());
    let args = wide(params.as_ref());

    let pid = unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            bail!("The update was cancelled or Windows did not allow it to install");
        }
        let pid = GetProcessId(info.hProcess);
        CloseHandle(info.hProcess);
        pid
    };

    let exe = std::env::current_exe()?;
    // Wait for msiexec to finish, let the replaced files settle, then relaunch with
    // retries — starting too early (while the exe is mid-replacement) was silently
    // leaving the app closed after an update.
    let script = format!(
        "while (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ Start-Sleep -Seconds 1 }}; \
         Start-Sleep -Seconds 2; \
         for ($i=0; $i -lt 15; $i++) {{ try {{ Start-Process -FilePath '{exe}'; break }} catch {{ Start-Sleep -Seconds 1 }} }}",
        exe = exe.display().to_string().replace('\'', "''")
    );
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(0x0000_0008 | 0x0800_0000) // DETACHED_PROCESS | CREATE_NO_WINDOW
        .spawn()
        .context("Could not schedule the restart after the update")?;
    Ok(())
}

#[cfg(not(windows))]
fn run_installer_then_relaunch(_msi: &std::path::Path) -> Result<()> {
    bail!("Automatic updates are only available on Windows")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn newer_versions_compare_numerically() {
        assert!(is_newer("v0.1.10", "0.1.9"));
        assert!(!is_newer("v0.1.5", "0.1.5"));
        assert!(!is_newer("v0.1.4", "0.1.5"));
    }

    #[test]
    fn installer_needs_matching_version_and_digest() {
        let digest = "a".repeat(64);
        let release = json!({ "assets": [
            { "name": "Veilo.Browser_0.1.4_x64_en-US.msi", "digest": format!("sha256:{digest}"),
              "browser_download_url": "https://x/old.msi" },
            { "name": "Veilo.Browser_0.1.5_x64_en-US.msi", "digest": format!("sha256:{digest}"),
              "browser_download_url": "https://x/new.msi" },
        ]});
        assert_eq!(
            pick_installer(&release, "v0.1.5"),
            Some(Installer { name: "Veilo.Browser_0.1.5_x64_en-US.msi".into(), url: "https://x/new.msi".into(), sha256: digest })
        );
        let no_digest = json!({ "assets": [
            { "name": "Veilo.Browser_0.1.5_x64_en-US.msi", "browser_download_url": "https://x/new.msi" } ]});
        assert_eq!(pick_installer(&no_digest, "v0.1.5"), None);
    }
}
