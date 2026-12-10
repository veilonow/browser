//! Experimental iPhone (beta) through vphone-windows (MIT, github.com/atomsprout/vphone-windows).
//! Veilo doesn't bundle it or any Apple software: the customer installs vphone-windows, makes
//! phone folders with its wizard, and Veilo starts, stops and drives them through its scripts.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::process::Command;

pub const RELEASES_URL: &str = "https://github.com/atomsprout/vphone-windows/releases/latest";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub folder: String,
}

#[derive(Debug, Serialize)]
pub struct Install {
    pub launcher: String,
    pub ctl: Option<String>,
}

/// vphone.cmd and vphone-ctl.ps1 under an install folder (they sit in app\ today).
pub fn locate_in(root: &Path) -> Option<Install> {
    fn find(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        if depth == 0 {
            return None;
        }
        let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        subdirs.sort();
        subdirs.iter().find_map(|d| find(d, name, depth - 1))
    }
    let launcher = find(root, "vphone.cmd", 3)?;
    let ctl = find(root, "vphone-ctl.ps1", 3);
    Some(Install { launcher: launcher.display().to_string(), ctl: ctl.map(|p| p.display().to_string()) })
}

pub fn locate() -> Option<Install> {
    if let Ok(dir) = std::env::var("VPHONE_HOME") {
        return locate_in(Path::new(&dir));
    }
    let local = std::env::var_os("LOCALAPPDATA")?;
    locate_in(&PathBuf::from(local).join("Programs").join("vphone-windows"))
}

/// Last `n` lines of a log, for showing why a phone didn't start.
pub fn tail_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn registry_path() -> anyhow::Result<PathBuf> {
    Ok(crate::store::config_root()?.join("vphone-phones.json"))
}

pub fn phones() -> Vec<Phone> {
    registry_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save(list: &[Phone]) -> anyhow::Result<()> {
    std::fs::write(registry_path()?, serde_json::to_vec_pretty(list)?)?;
    Ok(())
}

pub fn add(folder: &str, name: &str) -> anyhow::Result<Phone> {
    let dir = Path::new(folder);
    anyhow::ensure!(dir.is_dir(), "That folder doesn't exist.");
    let mut list = phones();
    anyhow::ensure!(!list.iter().any(|p| Path::new(&p.folder) == dir), "That phone folder is already in the list.");
    let name = if name.trim().is_empty() {
        dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "iPhone".into())
    } else {
        name.trim().to_string()
    };
    let phone = Phone { id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(), name, folder: folder.to_string() };
    list.push(phone.clone());
    save(&list)?;
    Ok(phone)
}

pub fn remove(id: &str) -> anyhow::Result<()> {
    let list: Vec<Phone> = phones().into_iter().filter(|p| p.id != id).collect();
    save(&list)
}

fn phone(id: &str) -> anyhow::Result<Phone> {
    phones().into_iter().find(|p| p.id == id).ok_or_else(|| anyhow::anyhow!("That iPhone is no longer in the list."))
}

/// What vphone.cmd printed on the phone's last start. Kept in Veilo's own folder: vphone
/// builds a phone only into an empty folder, so nothing of ours may sit in the phone's.
fn start_log_path(id: &str) -> anyhow::Result<std::path::PathBuf> {
    let dir = crate::store::config_root()?.join("vphone-logs");
    std::fs::create_dir_all(&dir)?;
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    Ok(dir.join(format!("{safe}-start.log")))
}

fn read_start_log(id: &str) -> String {
    start_log_path(id).and_then(|p| Ok(std::fs::read_to_string(p)?)).unwrap_or_default()
}

pub fn log_tail(id: &str) -> String {
    let Ok(p) = phone(id) else { return String::new() };
    let qemu = std::fs::read_to_string(Path::new(&p.folder).join("qemu.err.log")).unwrap_or_default();
    combined_log(&read_start_log(id), &qemu)
}

/// The launcher's own output first: when it fails before QEMU starts, qemu.err.log is empty.
pub fn combined_log(start: &str, qemu: &str) -> String {
    let parts: Vec<String> = [("vphone start-up", start, 15), ("QEMU", qemu, 12)]
        .iter()
        .map(|(title, text, n)| (title, strip_ansi_block(text), n))
        .filter(|(_, t, _)| !t.trim().is_empty())
        .map(|(title, t, n)| format!("[{title}]\n{}", tail_lines(&t, *n)))
        .collect();
    parts.join("\n\n")
}

fn strip_ansi_block(text: &str) -> String {
    text.lines().map(strip_ansi).collect::<Vec<_>>().join("\n")
}

/// vphone.ps1 refuses a folder without Disk.img: the phone hasn't been built there yet.
pub fn is_built(folder: &Path) -> bool {
    folder.join("Disk.img").is_file()
}

fn launcher() -> anyhow::Result<Install> {
    locate().ok_or_else(|| anyhow::anyhow!("vphone-windows isn't installed. Install it first from the iPhone (beta) page."))
}

/// `vphone.cmd -VM <folder>`; vphone opens its own window for the phone.
pub async fn start(id: &str) -> anyhow::Result<()> {
    let p = phone(id)?;
    anyhow::ensure!(
        is_built(Path::new(&p.folder)),
        "This iPhone isn't built yet. Open vphone, choose \"Make a phone folder…\", pick {} and click Start (about 2 hours).",
        p.folder
    );
    let inst = launcher()?;
    let mut cmd = Command::new("cmd");
    cmd.args(["/C", &inst.launcher, "-VM", &p.folder]);
    if let Some(dir) = Path::new(&inst.launcher).parent() {
        cmd.current_dir(dir);
    }
    // Keep the launcher's output: it is the only trace when it fails before QEMU starts.
    let log_path = start_log_path(id)?;
    let mut log = std::fs::File::create(&log_path)
        .map_err(|e| anyhow::anyhow!("Can't write the start log {}: {e}", log_path.display()))?;
    use std::io::Write;
    let _ = writeln!(log, "> {} -VM \"{}\"", inst.launcher, p.folder);
    cmd.stdout(std::process::Stdio::from(log.try_clone()?));
    cmd.stderr(std::process::Stdio::from(log));
    cmd.stdin(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    cmd.kill_on_drop(false).spawn()?;
    Ok(())
}

pub async fn stop() -> anyhow::Result<()> {
    let inst = launcher()?;
    let mut cmd = Command::new("cmd");
    cmd.args(["/C", &inst.launcher, "-Stop"]);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    let out = cmd.output().await?;
    anyhow::ensure!(out.status.success(), "vphone could not stop the phone: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(())
}

/// Home / Unlock / Screenshot through vphone-ctl.ps1; returns the screenshot path for "screenshot".
pub async fn control(action: &str) -> anyhow::Result<Option<String>> {
    let inst = launcher()?;
    let ctl = inst.ctl.ok_or_else(|| anyhow::anyhow!("This vphone-windows version has no control script."))?;
    let mut args = vec!["-NoProfile".to_string(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), ctl];
    let mut shot = None;
    match action {
        "home" => args.extend(["-Button".into(), "home".into()]),
        "unlock" => args.push("-Unlock".into()),
        "screenshot" => {
            let path = std::env::temp_dir().join(format!("veilo-iphone-{}.jpg", chrono_like_stamp()));
            args.extend(["-Screenshot".into(), path.display().to_string()]);
            shot = Some(path.display().to_string());
        }
        other => anyhow::bail!("Unknown iPhone action \"{other}\"."),
    }
    let mut cmd = Command::new("powershell");
    cmd.args(&args);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    let out = cmd.output().await?;
    anyhow::ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(shot)
}

fn chrono_like_stamp() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Free space on the drive holding `path`, in GiB; vphone needs about 150 GiB per phone.
pub fn free_gb(path: &Path) -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut free: u64 = 0;
        // SAFETY: wide is NUL-terminated; the other out-pointers may be null.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
        };
        return (ok != 0).then_some(free / (1024 * 1024 * 1024));
    }
    #[allow(unreachable_code)]
    {
        let _ = path;
        None
    }
}

/// WSL2 is required by vphone's phone-folder wizard. `wsl --version` answers once the WSL
/// package is installed, even with no Linux distribution (vphone needs none).
pub async fn wsl_ready() -> bool {
    for arg in ["--version", "--status"] {
        let mut cmd = Command::new("wsl");
        cmd.arg(arg);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(0x08000000);
        if matches!(cmd.output().await, Ok(o) if o.status.success()) {
            return true;
        }
    }
    false
}

/// Whether a QEMU process (vphone's engine) is running right now.
pub async fn qemu_running() -> bool {
    let mut cmd = Command::new("tasklist");
    cmd.args(["/FO", "CSV", "/NH"]);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    match cmd.output().await {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains("qemu"),
        Err(_) => false,
    }
}

/// Drops terminal colour codes (ESC [ ... letter) and other control characters.
fn strip_ansi(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out
}

/// The newest readable line of the phone's boot log, cleaned of control characters.
pub fn last_boot_line(text: &str) -> String {
    text.lines()
        .rev()
        .map(strip_ansi)
        .map(|l| l.trim().to_string())
        .find(|l| l.chars().filter(|c| c.is_alphanumeric()).count() >= 4)
        .map(|l| l.chars().take(140).collect())
        .unwrap_or_default()
}

#[derive(Debug, Serialize)]
pub struct Progress {
    pub running: bool,
    pub boot_line: String,
    pub boot_log_kb: u64,
    pub error: String,
}

/// What a starting phone is doing: is QEMU up, how far the boot log got, any error lines.
pub async fn progress(id: &str) -> anyhow::Result<Progress> {
    let p = phone(id)?;
    let dir = Path::new(&p.folder);
    let serial = std::fs::read(dir.join("serial.log")).unwrap_or_default();
    let tail_start = serial.len().saturating_sub(16 * 1024);
    let text = String::from_utf8_lossy(&serial[tail_start..]);
    let err = std::fs::read_to_string(dir.join("qemu.err.log")).unwrap_or_default();
    let start = read_start_log(id);
    let error = first_error(&err).or_else(|| first_error(&start));
    Ok(Progress {
        running: qemu_running().await,
        boot_line: last_boot_line(&text),
        boot_log_kb: serial.len() as u64 / 1024,
        error: error.unwrap_or_default(),
    })
}

fn first_error(log: &str) -> Option<String> {
    log.lines().rev().map(strip_ansi).find(|l| {
        let l = l.to_ascii_lowercase();
        l.contains("error") || l.contains("fatal") || l.contains("failed") || l.contains("not found")
    }).map(|l| l.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_launcher_and_control_script_in_the_app_folder() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("vphone.cmd"), "").unwrap();
        std::fs::write(app.join("vphone-ctl.ps1"), "").unwrap();
        let inst = locate_in(root.path()).unwrap();
        assert!(inst.launcher.ends_with("vphone.cmd"));
        assert!(inst.ctl.unwrap().ends_with("vphone-ctl.ps1"));
        assert!(locate_in(&root.path().join("missing")).is_none());
    }

    #[test]
    fn boot_line_skips_noise_and_control_characters() {
        assert_eq!(last_boot_line("iBoot start\r\n\u{1b}[0m\n--\n"), "iBoot start");
        assert_eq!(last_boot_line("\u{1b}[32mkernel ready\u{1b}[0m\n"), "kernel ready");
        assert_eq!(last_boot_line("launchd: booting\n...\n"), "launchd: booting");
        assert_eq!(last_boot_line(""), "");
    }

    #[test]
    fn launcher_output_shows_when_qemu_never_wrote_anything() {
        let start = "> vphone.cmd -VM \"C:\\x\"\n\u{1b}[31mERROR: no VM found in C:\\x\u{1b}[0m\n";
        assert_eq!(combined_log(start, ""), "[vphone start-up]\n> vphone.cmd -VM \"C:\\x\"\nERROR: no VM found in C:\\x");
        assert_eq!(combined_log("", ""), "");
        assert_eq!(combined_log("", "qemu: boom"), "[QEMU]\nqemu: boom");
    }

    #[test]
    fn a_folder_counts_as_built_only_with_its_disk_image() {
        let dir = std::env::temp_dir().join(format!("veilo-vphone-built-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_built(&dir));
        std::fs::write(dir.join("Disk.img"), b"x").unwrap();
        assert!(is_built(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_tail_keeps_the_last_non_empty_lines() {
        assert_eq!(tail_lines("a\n\nb\nc\n\n", 2), "b\nc");
        assert_eq!(tail_lines("only", 5), "only");
    }
}
