// Veilo Browser Tauri backend.

mod actions;
mod android;
mod api;
mod cookies;
#[cfg(windows)]
mod dpapi;
mod engine;
mod extensions;
mod fingerprints;
mod firefox;
mod gpu_override;
mod launch;
mod license;
mod machine_id;
mod mcp_setup;
mod mitm;
mod mobile;
mod process;
mod profile;
mod proxy;
mod relay;
mod runtime;
mod settings;
mod store;
mod traffic;
mod tunnel;
mod updater;
mod vphone;
mod warmup;
mod xray;

use serde_json::Value;

/// App handle set in `run()` setup; lets the axum API reach a webview window.
static APP_HANDLE: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub fn app_handle() -> Option<&'static tauri::AppHandle> {
    APP_HANDLE.get()
}

/// Launcher's own webview window (for monitor queries); None when headless.
pub fn main_window() -> Option<tauri::WebviewWindow> {
    use tauri::Manager;
    let app = APP_HANDLE.get()?;
    app.get_webview_window("main")
        .or_else(|| app.webview_windows().into_values().next())
}

// ---- MCP server download ----

/// Download MCP server source into `<dir>/mcp`; user manages registration.
#[tauri::command]
async fn mcp_download(dir: String) -> Result<String, String> {
    mcp_setup::download_mcp(std::path::Path::new(&dir))
        .await
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

// ---- Profile actions/plugins ----

#[tauri::command]
fn actions_list(profile_id: String) -> Result<Vec<actions::ProfileActionCommand>, String> {
    actions::list_for_profile(&profile_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn actions_run(
    profile_id: String,
    action_id: String,
    command_id: String,
) -> Result<actions::ActionRunResult, String> {
    actions::run(&profile_id, &action_id, &command_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn actions_config_path() -> Result<String, String> {
    actions::config_path_string().map_err(|e| e.to_string())
}

// ---- Profiles ----

#[tauri::command]
fn profile_list() -> Result<Vec<profile::ProfileMeta>, String> {
    profile::list_all().map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_get(id: String) -> Result<Value, String> {
    let mut stored = profile::load_raw(&id).map_err(|e| e.to_string())?;
    // Backfill gpu_preset_id for legacy profiles by matching webgl.renderer.
    if stored.meta.gpu_preset_id.is_none() {
        if let Some(gid) = infer_gpu_preset_id(&stored.config) {
            stored.meta.gpu_preset_id = Some(gid);
            let _ = profile::save_raw(&mut stored);
        }
    }
    serde_json::to_value(stored).map_err(|e| e.to_string())
}

/// Recover library fingerprint id by matching webgl.renderer (+ screen if ambiguous).
fn infer_gpu_preset_id(config: &serde_json::Map<String, Value>) -> Option<String> {
    let renderer = config.get("webgl")?.get("renderer")?.as_str()?;
    let scr = config.get("screen");
    let sw = scr.and_then(|s| s.get("width")).and_then(|v| v.as_i64());
    let sh = scr.and_then(|s| s.get("height")).and_then(|v| v.as_i64());

    let entries = fingerprints::list_all().ok()?;
    let mut renderer_match: Option<String> = None;
    for e in &entries {
        let er = e
            .payload
            .get("webgl")
            .and_then(|w| w.get("renderer"))
            .and_then(|v| v.as_str());
        if er != Some(renderer) {
            continue;
        }
        let es = e.payload.get("screen");
        let ew = es.and_then(|s| s.get("width")).and_then(|v| v.as_i64());
        let eh = es.and_then(|s| s.get("height")).and_then(|v| v.as_i64());
        if sw.is_some() && ew == sw && eh == sh {
            return Some(e.id.clone());
        }
        renderer_match.get_or_insert_with(|| e.id.clone());
    }
    renderer_match
}

// ---- Realistic Sec-CH-UA-Platform-Version pools (spread per profile) ----

// macOS Sonoma 14.x, Sequoia 15.x, Tahoe 26.x.
const MACOS_PLATFORM_VERSIONS: &[&str] = &[
    "14.6.1", "14.7", "14.7.1", "14.7.2", "15.4", "15.4.1", "15.5", "15.6", "15.6.1", "15.7",
    "26.0", "26.0.1", "26.1",
];

// Win 10 21H1+ ("10.0.0"), Win 11 21H2..25H2 ("13"–"17"); weighted to 22H2/23H2/24H2.
const WINDOWS_PLATFORM_VERSIONS: &[&str] = &[
    "10.0.0", "13.0.0", "14.0.0", "14.0.0", "14.0.0", "15.0.0", "15.0.0", "15.0.0", "15.0.0",
    "16.0.0", "16.0.0", "16.0.0", "17.0.0",
];

// LTS kernels + current mainline.
const LINUX_PLATFORM_VERSIONS: &[&str] = &[
    "5.15.0", "6.1.0", "6.5.0", "6.6.0", "6.8.0", "6.10.0", "6.11.0", "6.12.0", "6.14.0", "6.15.0",
    "6.16.0",
];

/// Write a random platform_version into navigator + client_hints; unknown platforms left alone.
pub(crate) fn randomize_platform_version(payload: &mut serde_json::Map<String, Value>) {
    let platform = payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pin = payload.get("pin").cloned().unwrap_or(Value::Null);
    let pool: &[&str] = match platform {
        "macOS" => MACOS_PLATFORM_VERSIONS,
        // "win11" presets must not draw Windows 10's "10.0.0".
        "Windows" if pin["os"] == "win11" => &WINDOWS_PLATFORM_VERSIONS[1..],
        "Windows" => WINDOWS_PLATFORM_VERSIONS,
        "Linux" => LINUX_PLATFORM_VERSIONS,
        _ => return,
    };
    let version = match pin["platform_version"].as_str() {
        Some(v) => v.to_string(),
        None => pool[(uuid::Uuid::new_v4().as_bytes()[0] as usize) % pool.len()].to_string(),
    };

    if let Some(nav) = payload.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("platform_version".into(), Value::String(version.clone()));
    }
    if let Some(ch) = payload
        .get_mut("client_hints")
        .and_then(|v| v.as_object_mut())
    {
        ch.insert("platform_version".into(), Value::String(version));
    }
}

/// Realistic (hardware_concurrency, deviceMemory) combos per Mac model id.
fn mac_hw_configs(model: &str) -> Option<&'static [(u32, u32)]> {
    Some(match model {
        "mac-m1-air13" | "mac-m1-mbp13" | "mac-m1-imac24" => &[(8, 8), (8, 16)],
        "mac-m1-pro-mbp14" | "mac-m1-pro-mbp16" => &[(8, 16), (10, 16), (10, 32)],
        "mac-m1-max-mbp14" | "mac-m1-max-mbp16" => &[(10, 32)],
        "mac-m2-air13" | "mac-m2-air15" | "mac-m2-mbp13" => &[(8, 8), (8, 16)],
        "mac-m2-pro-mbp14" | "mac-m2-pro-mbp16" => &[(10, 16), (12, 16), (12, 32)],
        "mac-m2-max-mbp14" | "mac-m2-max-mbp16" => &[(12, 32)],
        "mac-m3-air13" | "mac-m3-air15" | "mac-m3-mbp14" | "mac-m3-imac24" => &[(8, 8), (8, 16)],
        "mac-m3-pro-mbp14" | "mac-m3-pro-mbp16" => &[(11, 16), (12, 16), (12, 32)],
        "mac-m3-max-mbp14" | "mac-m3-max-mbp16" => &[(14, 32), (16, 32)],
        "mac-m4-air13" | "mac-m4-air15" | "mac-m4-mbp14" | "mac-m4-imac24" => &[(10, 16), (10, 32)],
        "mac-m4-pro-mbp14" | "mac-m4-pro-mbp16" => &[(12, 16), (14, 16), (14, 32)],
        "mac-m4-max-mbp14" | "mac-m4-max-mbp16" => &[(14, 32), (16, 32)],
        "mac-m5-mbp14" => &[(10, 16), (10, 32)],
        _ => return None,
    })
}

/// Host logical CPU count (counts SMT threads); fallback 8.
fn host_logical_cores() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(8)
}

/// Host physical RAM in GiB, best-effort per OS.
pub(crate) fn host_ram_gb() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        let bytes: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        return Some((bytes / (1024 * 1024 * 1024)) as u32);
    }
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = s
            .lines()
            .find(|l| l.starts_with("MemTotal:"))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        return Some((kb / (1024 * 1024)) as u32);
    }
    #[cfg(target_os = "windows")]
    {
        // wmic, used before, is removed from Windows 11 24H2, so RAM read as unknown there.
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: m is a properly sized MEMORYSTATUSEX with dwLength set.
        let ok = unsafe { GlobalMemoryStatusEx(&mut m) };
        // Round, not floor: a "16 GB" PC reports about 15.8 GiB usable.
        return (ok != 0).then(|| ((m.ullTotalPhys as f64) / 1_073_741_824.0).round() as u32);
    }
    #[allow(unreachable_code)]
    None
}

/// Physical RAM rounded to Chrome's {8,16,32} deviceMemory bucket; unknown → 16.
fn host_ram_bucket_gb() -> u32 {
    match host_ram_gb() {
        Some(gb) if gb >= 32 => 32,
        Some(gb) if gb >= 16 => 16,
        Some(_) => 8,
        None => 16,
    }
}

/// Pick (hardware_concurrency, device_memory): Mac → curated table, Win/Linux → host-bracketed.
pub(crate) fn randomize_hardware(payload: &mut serde_json::Map<String, Value>) {
    // A preset can pin exact hardware (premium devices) or the Mac model it describes.
    if let (Some(c), Some(m)) = (
        payload
            .get("pin")
            .and_then(|p| p["hardware_concurrency"].as_u64()),
        payload.get("pin").and_then(|p| p["device_memory"].as_u64()),
    ) {
        if let Some(nav) = payload.get_mut("navigator").and_then(|v| v.as_object_mut()) {
            nav.insert("hardware_concurrency".into(), Value::from(c));
            nav.insert("device_memory".into(), Value::from(m));
        }
        return;
    }
    let pinned_model = payload
        .get("pin")
        .and_then(|p| p["model"].as_str())
        .map(String::from);
    let model_id = pinned_model
        .or_else(|| {
            payload
                .get("_meta")
                .and_then(|m| m.get("gpu_preset_id"))
                .and_then(|v| v.as_str())
                .map(String::from)
        })
        .unwrap_or_default();
    let model = model_id.as_str();
    let platform = payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pick8 = || uuid::Uuid::new_v4().as_bytes()[0] as usize;

    let (cores, mem): (u32, u32) = if let Some(pool) = mac_hw_configs(model) {
        pool[pick8() % pool.len()]
    } else if platform == "Windows" || platform == "Linux" {
        let c = host_logical_cores();
        // Real x86 logical-core counts (SMT + Intel hybrid); bracket host within [C-4, C+2].
        const X86_CORES: [u32; 9] = [4, 6, 8, 12, 16, 20, 24, 28, 32];
        let lo = c.saturating_sub(4);
        let hi = c + 2;
        let cand: Vec<u32> = X86_CORES
            .into_iter()
            .filter(|&n| n >= lo && n <= hi)
            .collect();
        let cores = if cand.is_empty() {
            X86_CORES
                .into_iter()
                .min_by_key(|&n| (n as i64 - c as i64).abs())
                .unwrap()
        } else {
            cand[pick8() % cand.len()]
        };
        // deviceMemory: core-tied floor and host-RAM ceiling.
        let real = host_ram_bucket_gb();
        let floor = if cores >= 12 { 16 } else { 8 };
        let mem_cand: Vec<u32> = [8u32, 16, 32]
            .into_iter()
            .filter(|&m| m >= floor && m <= real)
            .collect();
        let mem = if mem_cand.is_empty() {
            real
        } else {
            mem_cand[pick8() % mem_cand.len()]
        };
        (cores, mem)
    } else {
        return;
    };

    if let Some(nav) = payload.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("hardware_concurrency".into(), Value::from(cores));
        nav.insert("device_memory".into(), Value::from(mem));
    }
}

/// Clamp profile.screen to the real display when it's smaller than the FP claim.
/// On Win/Linux always use the real display (presets rarely match user monitors).
fn clamp_screen_to_real_display(
    window: &tauri::WebviewWindow,
    payload: &mut serde_json::Map<String, Value>,
) {
    let Some(monitor) = window
        .primary_monitor()
        .ok()
        .flatten()
        .or_else(|| window.current_monitor().ok().flatten())
    else {
        eprintln!("[launcher] display: no monitor info — screen clamp skipped");
        return;
    };
    let scale = monitor.scale_factor();
    if scale <= 0.0 {
        eprintln!("[launcher] display: bad scale_factor {scale} — screen clamp skipped");
        return;
    }
    let phys = monitor.size();
    let real_w = (phys.width as f64 / scale).round() as i64;
    let real_h = (phys.height as f64 / scale).round() as i64;
    eprintln!(
        "[launcher] display: name={:?} physical={}x{} scale={} -> logical={}x{}",
        monitor.name(),
        phys.width,
        phys.height,
        scale,
        real_w,
        real_h
    );
    if real_w <= 0 || real_h <= 0 {
        return;
    }

    let Some(scr) = payload.get("screen").and_then(|v| v.as_object()) else {
        eprintln!("[launcher] display: profile has no `screen` block — clamp skipped");
        return;
    };
    let fp_w = scr.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
    let fp_h = scr.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
    eprintln!("[launcher] display: fingerprint screen={fp_w}x{fp_h}");
    if fp_w <= 0 || fp_h <= 0 {
        return;
    }
    // macOS keeps curated FP unless real display smaller; Win/Linux always uses real.
    if cfg!(target_os = "macos") {
        if real_w >= fp_w && real_h >= fp_h {
            eprintln!(
                "[launcher] display: real {real_w}x{real_h} >= fp {fp_w}x{fp_h} — keeping FP screen (macOS)"
            );
            return;
        }
    }

    // Preserve FP menubar/dock insets for avail_*.
    let fp_avail_w = scr
        .get("avail_width")
        .and_then(|v| v.as_i64())
        .unwrap_or(fp_w);
    let fp_avail_h = scr
        .get("avail_height")
        .and_then(|v| v.as_i64())
        .unwrap_or(fp_h);
    let chrome_w = (fp_w - fp_avail_w).max(0);
    let chrome_h = (fp_h - fp_avail_h).max(0);
    let avail_w = (real_w - chrome_w).max(1);
    let avail_h = (real_h - chrome_h).max(1);

    if let Some(scr_mut) = payload.get_mut("screen").and_then(|v| v.as_object_mut()) {
        scr_mut.insert("width".into(), Value::from(real_w));
        scr_mut.insert("height".into(), Value::from(real_h));
        scr_mut.insert("avail_width".into(), Value::from(avail_w));
        scr_mut.insert("avail_height".into(), Value::from(avail_h));
        scr_mut.insert("device_pixel_ratio".into(), Value::from(scale));
    }
    // Keep window inside the avail area.
    if let Some(win) = payload.get_mut("window").and_then(|v| v.as_object_mut()) {
        win.insert("outer_width".into(), Value::from(avail_w));
        win.insert("inner_width".into(), Value::from(avail_w));
        let outer_h = (avail_h - 1).max(1);
        win.insert("outer_height".into(), Value::from(outer_h));
        win.insert("inner_height".into(), Value::from((outer_h - 87).max(1)));
    }
    eprintln!(
        "[launcher] display: CLAMPED screen to real {real_w}x{real_h} \
         (avail {avail_w}x{avail_h}, dpr {scale}) — FP claimed {fp_w}x{fp_h}"
    );
}

#[tauri::command]
fn profile_save(
    window: tauri::WebviewWindow,
    payload: Value,
) -> Result<profile::ProfileMeta, String> {
    // UI saves enrich new profiles; the API persists verbatim.
    save_profile_core(Some(&window), payload, true)
}

/// Enrich a new profile in place: platform_version, hardware, screen clamp.
pub fn enrich_new_config(
    window: Option<&tauri::WebviewWindow>,
    obj: &mut serde_json::Map<String, Value>,
) {
    randomize_platform_version(obj);
    randomize_hardware(obj);
    if let Some(w) = window {
        clamp_screen_to_real_display(w, obj);
    }
}

/// "Profile N" with the lowest N no existing profile uses.
pub fn next_profile_name(taken: &[String]) -> String {
    (1..)
        .map(|n| format!("Profile {n}"))
        .find(|c| !taken.iter().any(|t| t.eq_ignore_ascii_case(c)))
        .unwrap_or_default()
}

/// Core of `profile_save` callable without Tauri context; `enrich=false` stores verbatim.
pub fn save_profile_core(
    window: Option<&tauri::WebviewWindow>,
    payload: Value,
    enrich: bool,
) -> Result<profile::ProfileMeta, String> {
    let mut payload = payload;
    if let Some(obj) = payload.as_object_mut() {
        let blank = obj
            .get("name")
            .and_then(|v| v.as_str())
            .is_none_or(|s| s.trim().is_empty());
        if blank {
            let taken: Vec<String> = profile::list_all()
                .map(|l| l.into_iter().map(|p| p.name).collect())
                .unwrap_or_default();
            obj.insert("name".into(), Value::String(next_profile_name(&taken)));
        }
    }

    let is_new = payload
        .get("_meta")
        .and_then(|m| m.get("id"))
        .and_then(|v| v.as_str())
        .map(|s| s.is_empty())
        .unwrap_or(true);
    if is_new && enrich {
        if let Some(obj) = payload.as_object_mut() {
            enrich_new_config(window, obj);
        }
    }

    let mut stored: profile::StoredProfile =
        serde_json::from_value(payload).map_err(|e| e.to_string())?;
    profile::save_raw(&mut stored).map_err(|e| e.to_string())?;
    schedule_profile_push();
    let name = stored
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("(unnamed)")
        .to_string();
    let notes = stored
        .config
        .get("notes")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(profile::ProfileMeta {
        id: stored.meta.id,
        name,
        notes,
        proxy_id: stored.meta.proxy_id,
        last_launched_at: stored.meta.last_launched_at,
        created_at: stored.meta.created_at,
        pinned: stored.meta.pinned,
        folder: stored.meta.folder,
        total_runtime_ms: stored.meta.total_runtime_ms,
        deleted_at: stored.meta.deleted_at,
    })
}

/// Push the account's profiles (and queued deletions) to the cloud in the background,
/// so a change made on this machine reaches the account's other machines. Best-effort:
/// failures are retried by the next pull-and-push on refresh or sign-in.
fn schedule_profile_push() {
    tauri::async_runtime::spawn(async {
        let _ = license::push_local_profiles().await;
    });
}

#[tauri::command]
fn profile_delete(id: String) -> Result<(), String> {
    // Soft-delete to the Trash so it can be restored; permanent wipe is a separate command.
    profile::soft_delete(&id).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(())
}

#[tauri::command]
fn profile_list_trash() -> Result<Vec<profile::ProfileMeta>, String> {
    profile::list_trash().map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_restore(id: String) -> Result<(), String> {
    profile::restore(&id).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(())
}

#[tauri::command]
fn profile_delete_permanent(id: String) -> Result<(), String> {
    profile::delete(&id).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(())
}

#[tauri::command]
fn profile_empty_trash() -> Result<usize, String> {
    let n = profile::empty_trash().map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(n)
}

/// The hardware-bound device id (a non-reversible salted hash) shown to the user.
/// Same value the shop uses to bind free trials to one machine.
#[tauri::command]
fn device_id() -> String {
    machine_id::collect().composite
}

#[tauri::command]
fn profile_bind_proxy(profile_id: String, proxy_id: Option<String>) -> Result<(), String> {
    let mut p = profile::load_raw(&profile_id).map_err(|e| e.to_string())?;
    p.meta.proxy_id = proxy_id;
    profile::save_raw(&mut p).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(())
}

#[tauri::command]
fn profile_clone(id: String) -> Result<profile::ProfileMeta, String> {
    let meta = profile::clone_profile(&id).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(meta)
}

/// Import profiles verbatim under fresh ids; returns the count.
#[tauri::command]
fn profile_import(payloads: Vec<Value>) -> Result<usize, String> {
    let mut n = 0;
    for mut payload in payloads {
        if let Some(obj) = payload.as_object_mut() {
            match obj.get_mut("_meta").and_then(|m| m.as_object_mut()) {
                Some(meta) => {
                    meta.insert("id".into(), Value::String(String::new()));
                }
                None => {
                    obj.insert("_meta".into(), serde_json::json!({ "id": "" }));
                }
            }
        }
        save_profile_core(None, payload, false)?;
        n += 1;
    }
    Ok(n)
}

// ---- Clipboard (via tauri-plugin-clipboard-manager; webview navigator.clipboard throws) ----

/// Firefox versions a profile can pick, newest first; empty where Firefox profiles don't run.
#[tauri::command]
fn firefox_builds() -> Vec<serde_json::Value> {
    if !firefox::supported() {
        return vec![];
    }
    firefox::BUILDS
        .iter()
        .enumerate()
        .map(|(i, b)| serde_json::json!({ "major": b.major, "version": b.tag, "default": i == 0, "installed": firefox::installed(b) }))
        .collect()
}

#[tauri::command]
fn clipboard_write(app: tauri::AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
fn clipboard_read(app: tauri::AppHandle) -> Result<String, String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().read_text().map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_set_pin(id: String, pinned: bool) -> Result<(), String> {
    profile::set_pin(&id, pinned).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(())
}

#[tauri::command]
fn profile_set_folder(id: String, folder: String) -> Result<(), String> {
    profile::set_folder(&id, &folder).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(())
}

/// Rename folder (retag profiles); returns count.
#[tauri::command]
fn folder_rename(old: String, new: String) -> Result<usize, String> {
    let n = profile::rename_folder(&old, &new).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(n)
}

/// Delete folder; `delete_profiles` true → remove, false → unfile.
#[tauri::command]
fn folder_delete(folder: String, delete_profiles: bool) -> Result<usize, String> {
    let n = profile::delete_folder(&folder, delete_profiles).map_err(|e| e.to_string())?;
    schedule_profile_push();
    Ok(n)
}

/// Host OS in fingerprint-library vocabulary (macOS/Windows/Linux).
#[tauri::command]
fn host_platform() -> String {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
    .to_string()
}

#[tauri::command]
fn profile_create_from_template(
    window: tauri::WebviewWindow,
    template_id: String,
) -> Result<profile::ProfileMeta, String> {
    create_from_fingerprint_core(Some(&window), &template_id)
}

/// Merge library fingerprint into fresh profile map; tz/lang/geo set to "auto" sentinel.
pub fn merge_library_fingerprint(
    template_id: &str,
) -> Result<serde_json::Map<String, Value>, String> {
    let entry = fingerprints::get(template_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint id: {template_id}"))?;

    let mut merged = serde_json::Map::new();
    merged.insert(
        "_meta".into(),
        serde_json::json!({
            "id": "",
            "proxy_id": null,
            "last_launched_at": null,
            "gpu_preset_id": entry.id,
        }),
    );
    if let Some(o) = entry.payload.as_object() {
        for (k, v) in o {
            if k == "_meta" {
                continue;
            }
            merged.insert(k.clone(), v.clone());
        }
    }

    // launch-time resolver fills tz/lang/geo from the bound proxy
    merged.insert("timezone".into(), Value::String("auto".into()));
    if let Some(nav) = merged.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("language".into(), Value::String("auto".into()));
        nav.remove("accept_language");
        nav.remove("languages");
    }
    merged.insert("geolocation".into(), serde_json::json!({ "mode": "auto" }));
    Ok(merged)
}

/// Build + persist a profile from a library fingerprint id (UI template path).
pub fn create_from_fingerprint_core(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
) -> Result<profile::ProfileMeta, String> {
    let merged = merge_library_fingerprint(template_id)?;
    save_profile_core(window, Value::Object(merged), true)
}

/// Produce uniquified fingerprint config WITHOUT persisting (API get-new-fingerprint).
pub fn build_fingerprint_config(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
) -> Result<serde_json::Map<String, Value>, String> {
    let mut merged = merge_library_fingerprint(template_id)?;
    enrich_new_config(window, &mut merged);
    Ok(merged)
}

#[derive(serde::Serialize)]
pub struct PresetEnrichPicks {
    pub hardware_concurrency: u32,
    pub device_memory: u32,
    pub platform_version: Option<String>,
}

/// Editor preview: draw a fresh hw + platform_version triple from the same tables save uses.
#[tauri::command]
fn enrich_picks_for_preset(preset_id: String) -> Result<PresetEnrichPicks, String> {
    let entry = fingerprints::get(&preset_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint id: {preset_id}"))?;
    let platform = entry
        .payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("macOS")
        .to_string();
    let mut payload = serde_json::Map::new();
    payload.insert(
        "_meta".into(),
        serde_json::json!({ "gpu_preset_id": preset_id }),
    );
    payload.insert(
        "navigator".into(),
        serde_json::json!({ "platform": platform }),
    );
    // Mirror enrich_new_config order: platform_version first, then hardware.
    randomize_platform_version(&mut payload);
    randomize_hardware(&mut payload);
    let nav = payload
        .get("navigator")
        .and_then(|v| v.as_object())
        .ok_or("internal: navigator missing after randomize")?;
    let cores = nav
        .get("hardware_concurrency")
        .and_then(|v| v.as_u64())
        .ok_or("internal: hardware_concurrency missing")? as u32;
    let mem = nav
        .get("device_memory")
        .and_then(|v| v.as_u64())
        .ok_or("internal: device_memory missing")? as u32;
    let pv = nav
        .get("platform_version")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    Ok(PresetEnrichPicks {
        hardware_concurrency: cores,
        device_memory: mem,
        platform_version: pv,
    })
}

// ---- Fingerprint library ----

#[tauri::command]
fn fingerprint_list() -> Result<Vec<fingerprints::LibraryEntry>, String> {
    fingerprints::list_all().map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_get(id: String) -> Result<Option<fingerprints::LibraryEntry>, String> {
    fingerprints::get(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_import(
    json_text: String,
    id_hint: Option<String>,
) -> Result<fingerprints::LibraryEntry, String> {
    fingerprints::import(&json_text, id_hint).map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_delete(id: String) -> Result<(), String> {
    fingerprints::delete(&id).map_err(|e| e.to_string())
}

/// Path to fingerprint library dir (UI "Open library folder").
#[tauri::command]
fn fingerprint_dir() -> Result<String, String> {
    store::fingerprints_dir()
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn read_text_file(path: String) -> Result<String, String> {
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

// ---- Process tracker ----

#[tauri::command]
fn process_list() -> Vec<process::RunningProfile> {
    process::Tracker::shared().running()
}

#[tauri::command]
async fn process_kill(profile_id: String) -> Result<bool, String> {
    process::Tracker::shared()
        .kill(&profile_id)
        .await
        .map_err(|e| e.to_string())
}

// ---- Proxies ----

#[tauri::command]
fn proxy_list() -> Result<Vec<proxy::ProxyEntry>, String> {
    // Newest-first display order; internal paths still read raw on-disk order.
    let mut list = proxy::list().map_err(|e| e.to_string())?;
    list.reverse();
    Ok(list)
}

#[tauri::command]
fn proxy_save(entry: proxy::ProxyEntry) -> Result<proxy::ProxyEntry, String> {
    proxy::upsert(entry).map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_delete(id: String) -> Result<(), String> {
    proxy::delete(&id).map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_check(entry: proxy::ProxyEntry) -> Result<u128, String> {
    proxy::probe(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_check_udp(entry: proxy::ProxyEntry) -> Result<u128, String> {
    proxy::probe_udp(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_geo(
    entry: proxy::ProxyEntry,
    provider: Option<String>,
) -> Result<proxy::GeoInfo, String> {
    proxy::geo_check(&entry, provider)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_full_test(entry: proxy::ProxyEntry) -> Result<proxy::TestSnapshot, String> {
    proxy::full_test(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_history(id: String) -> Result<Vec<proxy::TestSnapshot>, String> {
    proxy::history(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_last_test(id: String) -> Option<proxy::TestSnapshot> {
    proxy::latest_test(&id)
}

#[tauri::command]
fn proxy_bulk_import(text: String, kind: String) -> Result<usize, String> {
    let default_kind = match kind.as_str() {
        "http" => proxy::ProxyKind::Http,
        "https" => proxy::ProxyKind::Https,
        _ => proxy::ProxyKind::Socks5,
    };
    let parsed = proxy::parse_bulk(&text, default_kind);
    proxy::bulk_save(parsed).map_err(|e| e.to_string())
}

/// Parse bulk-import text without saving (preview list with per-row test).
#[tauri::command]
fn proxy_bulk_parse(text: String, kind: String) -> Vec<proxy::ProxyEntry> {
    let default_kind = match kind.as_str() {
        "http" => proxy::ProxyKind::Http,
        "https" => proxy::ProxyKind::Https,
        _ => proxy::ProxyKind::Socks5,
    };
    proxy::parse_bulk(&text, default_kind)
}

/// Persist pre-tested proxies (bulk dialog).
#[tauri::command]
fn proxy_bulk_save(entries: Vec<proxy::ProxyEntry>) -> Result<usize, String> {
    proxy::bulk_save(entries).map_err(|e| e.to_string())
}

// ---- Launcher ----

#[tauri::command]
async fn launch(profile_id: String) -> Result<u32, String> {
    // Trial daily cap: a free preset counts the first time its profile runs. Premium
    // presets never count. fp_gate fails open, so a blip never blocks a launch.
    if let Ok(stored) = profile::load_raw(&profile_id) {
        let fp = stored.meta.gpu_preset_id.unwrap_or_default();
        if !fp.is_empty() && !fp.starts_with("premium-") {
            let gate = license::fp_gate(&fp).await;
            if gate.trial && !gate.allowed {
                return Err(format!("TRIAL_FP_LIMIT:{}", gate.limit));
            }
        }
    }
    // UI launches: no CDP, headed.
    launch::launch_profile(&profile_id, false, false)
        .await
        .map(|o| o.pid)
        .map_err(|e| e.to_string())
}

// ---- Curated extensions ----

/// Download + unpack any enabled catalog extensions not already cached. Called
/// from Settings after the extension list changes; a launch only uses cached ones.
#[tauri::command]
async fn extensions_install() -> Result<serde_json::Value, String> {
    let (ok, fail) = extensions::install_enabled().await;
    Ok(serde_json::json!({ "installed": ok, "failed": fail }))
}

// ---- Profile warm-up ----

/// Run a short headless warm-up of the profile through everyday sites so it
/// carries real history and cookies before first use.
#[tauri::command]
async fn profile_warmup(app: tauri::AppHandle, profile_id: String) -> Result<warmup::WarmupReport, String> {
    warmup::warm_up(&app, &profile_id)
        .await
        .map_err(|e| format!("{e:#}"))
}

// ---- Traffic inspector (beta) ----

/// Opens the profile with the inspector attached, or attaches to its inspector-enabled run.
#[tauri::command]
async fn traffic_open(profile_id: String) -> Result<(), String> {
    let cdp = match process::Tracker::shared().cdp(&profile_id) {
        Some(c) => c,
        None if is_profile_running(&profile_id) => {
            return Err("This profile is already open without the inspector. Close its window, then open it from Traffic.".into())
        }
        None => launch::launch_profile(&profile_id, true, false)
            .await
            .map_err(|e| format!("{e:#}"))?
            .cdp
            .ok_or("The browser started but didn't open its inspector port. Try again.")?,
    };
    traffic::attach(&profile_id, &cdp.web_socket_debugger_url)
        .await
        .map(|_| ())
        .map_err(|e| format!("{e:#}"))
}

fn inspector(profile_id: &str) -> Result<std::sync::Arc<traffic::Inspector>, String> {
    traffic::get(profile_id).ok_or_else(|| {
        "The inspector isn't attached to this profile. Open it from Traffic.".to_string()
    })
}

#[tauri::command]
async fn traffic_close(profile_id: String) {
    traffic::detach(&profile_id).await;
}

#[tauri::command]
fn traffic_rows(profile_id: String, since_rev: u64, generation: u64) -> Value {
    match traffic::get(&profile_id) {
        Some(i) => i.rows(since_rev, generation),
        None => {
            serde_json::json!({ "alive": false, "rows": [], "paused": [], "rev": 0, "generation": 0, "reset": false })
        }
    }
}

#[tauri::command]
fn traffic_entry(profile_id: String, id: u64) -> Result<traffic::Entry, String> {
    inspector(&profile_id)?
        .entry(id)
        .ok_or_else(|| "That request is no longer in the list.".to_string())
}

#[tauri::command]
async fn traffic_body(profile_id: String, id: u64) -> Result<Value, String> {
    let (body, base64) = inspector(&profile_id)?
        .body(id)
        .await
        .map_err(|e| format!("{e:#}"))?;
    Ok(serde_json::json!({ "body": body, "base64": base64 }))
}

#[tauri::command]
fn traffic_clear(profile_id: String) -> Result<(), String> {
    inspector(&profile_id)?.clear();
    Ok(())
}

#[tauri::command]
async fn traffic_set_intercept(
    profile_id: String,
    cfg: traffic::InterceptCfg,
) -> Result<(), String> {
    inspector(&profile_id)?
        .set_intercept(cfg)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn traffic_forward(
    profile_id: String,
    id: u64,
    edit: Option<traffic::Edit>,
) -> Result<(), String> {
    inspector(&profile_id)?
        .forward(id, edit)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn traffic_drop(profile_id: String, id: u64) -> Result<(), String> {
    inspector(&profile_id)?
        .drop_request(id)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn traffic_forward_all(profile_id: String) -> Result<(), String> {
    inspector(&profile_id)?.forward_all().await;
    Ok(())
}

#[tauri::command]
fn traffic_export_har(profile_id: String, path: String) -> Result<usize, String> {
    let har = inspector(&profile_id)?.har();
    let n = har["log"]["entries"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&har).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("Can't save {path}: {e}"))?;
    Ok(n)
}

// ---- Cookies ----

/// True if profile has a running browser process.
pub fn is_profile_running(profile_id: &str) -> bool {
    process::Tracker::shared()
        .running()
        .iter()
        .any(|r| r.profile_id == profile_id)
}

#[tauri::command]
fn cookies_export(profile_id: String) -> Result<Vec<cookies::Cookie>, String> {
    cookies::export(&profile_id).map_err(|e| e.to_string())
}

/// Export cookies to a user-picked path; returns count written.
#[tauri::command]
fn cookies_export_to_file(profile_id: String, path: String) -> Result<usize, String> {
    let cookies = cookies::export(&profile_id).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&cookies).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(cookies.len())
}

#[tauri::command]
fn cookies_import(profile_id: String, cookies: Vec<cookies::Cookie>) -> Result<usize, String> {
    // Running browser would clobber the import on exit.
    if is_profile_running(&profile_id) {
        return Err("stop the profile before importing cookies".into());
    }
    cookies::import(&profile_id, &cookies).map_err(|e| e.to_string())
}

// ---- Settings ----

#[tauri::command]
fn settings_get() -> Result<settings::Settings, String> {
    settings::load().map_err(|e| e.to_string())
}

#[tauri::command]
fn settings_save(value: settings::Settings) -> Result<(), String> {
    settings::save(&value).map_err(|e| e.to_string())
}

// ---- Automation API ----

/// API connection info: base URL + permanent Bearer JWT (no raw key exposed).
#[tauri::command]
fn api_info() -> Result<Value, String> {
    let s = settings::ensure_secret().map_err(|e| e.to_string())?;
    let token = api::long_lived_token(&s.api_secret)?;
    Ok(serde_json::json!({
        "enabled": s.api_enabled,
        "port": s.api_port,
        "base_url": format!("http://127.0.0.1:{}", s.api_port),
        "token": token,
    }))
}

/// Rotate API secret; live-swap on running server invalidates prior tokens.
#[tauri::command]
fn api_regenerate_token() -> Result<Value, String> {
    let mut s = settings::load().map_err(|e| e.to_string())?;
    s.api_secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    settings::save(&s).map_err(|e| e.to_string())?;
    api::set_secret(&s.api_secret);
    let token = api::long_lived_token(&s.api_secret)?;
    Ok(serde_json::json!({
        "enabled": s.api_enabled,
        "port": s.api_port,
        "base_url": format!("http://127.0.0.1:{}", s.api_port),
        "token": token,
    }))
}

#[tauri::command]
fn account_status() -> license::AccountStatus {
    license::status()
}

#[tauri::command]
async fn account_login(email: String, password: String) -> Result<license::AccountStatus, String> {
    let status = license::login(email.trim(), &password)
        .await
        .map_err(|e| format!("{e:#}"))?;
    sync_veilo_quietly().await;
    Ok(status)
}

/// Keeps the account's Veilo connections in the proxy list without a click; a
/// failure only means the list stays as it was.
async fn sync_veilo_quietly() {
    match license::sync_veilo_proxies().await {
        // Veilo sync may have healed profile proxy bindings; push so other PCs get them.
        Ok(_) => schedule_profile_push(),
        Err(e) => eprintln!("[account] veilo proxy sync skipped: {e:#}"),
    }
}

#[tauri::command]
async fn account_refresh() -> Result<license::AccountStatus, String> {
    license::refresh().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn account_resend_verification() -> Result<(), String> {
    license::resend_verification()
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn account_veilo_proxies() -> Result<license::VeiloSync, String> {
    license::sync_veilo_proxies()
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn account_premium_fingerprints() -> Result<license::PremiumSync, String> {
    license::sync_premium().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn account_overview() -> Result<serde_json::Value, String> {
    license::overview().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn account_fp_catalog() -> Result<license::FpCatalogSync, String> {
    license::sync_fp_catalog().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn account_report_version() -> Result<(), String> {
    license::report_version().await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn account_buy_premium(codes: Vec<String>) -> Result<license::PremiumPurchase, String> {
    license::buy_premium(codes)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Everything the iPhone (beta) page shows: install, requirements, the phone list.
#[tauri::command]
async fn vphone_status() -> Value {
    let install = vphone::locate();
    let phones: Vec<Value> = vphone::phones()
        .into_iter()
        .map(|p| {
            let free = vphone::free_gb(std::path::Path::new(&p.folder));
            let built = vphone::is_built(std::path::Path::new(&p.folder));
            serde_json::json!({ "id": p.id, "name": p.name, "folder": p.folder, "free_gb": free, "built": built })
        })
        .collect();
    serde_json::json!({
        "installed": install.is_some(),
        "install": install,
        "ram_gb": host_ram_gb(),
        "wsl": vphone::wsl_ready().await,
        "windows": cfg!(target_os = "windows"),
        "phones": phones,
        "releases_url": vphone::RELEASES_URL,
    })
}

#[tauri::command]
fn vphone_add(folder: String, name: String) -> Result<vphone::Phone, String> {
    vphone::add(&folder, &name).map_err(|e| e.to_string())
}

#[tauri::command]
fn vphone_remove(id: String) -> Result<(), String> {
    vphone::remove(&id).map_err(|e| e.to_string())
}

#[tauri::command]
async fn vphone_start(id: String) -> Result<(), String> {
    vphone::start(&id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn vphone_stop() -> Result<(), String> {
    vphone::stop().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn vphone_control(action: String) -> Result<Option<String>, String> {
    vphone::control(&action).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn vphone_progress(id: String) -> Result<vphone::Progress, String> {
    vphone::progress(&id).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn vphone_log(id: String) -> String {
    vphone::log_tail(&id)
}

/// Opens the vphone-windows app itself, where new phone folders are made.
#[tauri::command]
async fn vphone_open_app() -> Result<(), String> {
    let inst = vphone::locate().ok_or("vphone-windows isn't installed.")?;
    let mut cmd = tokio::process::Command::new("cmd");
    cmd.args(["/C", &inst.launcher]);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn account_logout() -> Result<license::AccountStatus, String> {
    license::logout().await.map_err(|e| format!("{e:#}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Write any Rust panic to a file so a crash we can't watch live still
    // leaves a stack trace. Chained after the default hook (which still prints).
    {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Ok(dir) = store::config_root() {
                let bt = std::backtrace::Backtrace::force_capture();
                let line = format!("PANIC: {info}\n{bt}\n");
                let _ = std::fs::write(dir.join("panic.log"), line);
            }
            default(info);
        }));
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(tauri::generate_handler![
            profile_list,
            profile_get,
            profile_save,
            profile_delete,
            profile_list_trash,
            profile_restore,
            profile_delete_permanent,
            profile_empty_trash,
            device_id,
            profile_bind_proxy,
            profile_clone,
            profile_import,
            clipboard_write,
            clipboard_read,
            actions_list,
            actions_run,
            actions_config_path,
            profile_set_pin,
            profile_set_folder,
            folder_rename,
            folder_delete,
            host_platform,
            profile_create_from_template,
            enrich_picks_for_preset,
            fingerprint_list,
            fingerprint_get,
            fingerprint_import,
            fingerprint_delete,
            fingerprint_dir,
            read_text_file,
            process_list,
            process_kill,
            proxy_list,
            proxy_save,
            proxy_delete,
            proxy_check,
            proxy_check_udp,
            proxy_geo,
            proxy_full_test,
            proxy_history,
            proxy_last_test,
            proxy_bulk_import,
            proxy_bulk_parse,
            proxy_bulk_save,
            launch,
            settings_get,
            settings_save,
            api_info,
            api_regenerate_token,
            android::android_start,
            android::android_stop,
            android::android_status,
            android::android_validate,
            android::android_get,
            android::android_post,
            android::android_use_saved_proxy,
            android::android_inspect_start,
            android::android_inspect_stop,
            android::android_clear_proxy,
            android::android_proxy_fronts,
            android::android_delete,
            android::android_screenshot,
            android::android_config_path,
            cookies_export,
            cookies_export_to_file,
            cookies_import,
            mcp_download,
            runtime::runtime_status,
            runtime::runtime_install,
            updater::launcher_update_check,
            updater::launcher_update_install,
            account_status,
            account_login,
            account_refresh,
            account_resend_verification,
            account_logout,
            account_veilo_proxies,
            account_premium_fingerprints,
            account_fp_catalog,
            account_report_version,
            runtime::engine_builds,
            firefox_builds,
            traffic_open,
            traffic_close,
            traffic_rows,
            traffic_entry,
            traffic_body,
            traffic_clear,
            traffic_set_intercept,
            traffic_forward,
            traffic_drop,
            traffic_forward_all,
            traffic_export_har,
            vphone_status,
            vphone_add,
            vphone_remove,
            vphone_start,
            vphone_stop,
            vphone_control,
            vphone_log,
            vphone_progress,
            vphone_open_app,
            account_overview,
            account_buy_premium,
            extensions_install,
            profile_warmup,
        ])
        .setup(|app| {
            let _ = APP_HANDLE.set(app.handle().clone());

            // Win/Linux: strip native caption since macOS-only titleBarStyle:Overlay leaves it.
            #[cfg(not(target_os = "macos"))]
            {
                use tauri::Manager;
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.set_decorations(false);
                }
            }

            tauri::async_runtime::spawn(async {
                loop {
                    if let Err(e) = license::refresh().await {
                        eprintln!("[account] refresh failed: {e:#}");
                    } else {
                        sync_veilo_quietly().await;
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(license::REFRESH_EVERY_SECS))
                        .await;
                }
            });

            // Clean up temporary profiles from crashed runs.
            match profile::purge_temporary() {
                Ok(n) if n > 0 => eprintln!("[launcher] purged {n} stale temporary profile(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("[launcher] temporary purge failed: {e}"),
            }

            // Pre-fetch curated extensions (Cookie-Editor, etc.) so they're unpacked
            // and ready for the next profile launch — a launch only loads cached ones.
            tauri::async_runtime::spawn(async {
                let (ok, fail) = extensions::install_enabled().await;
                if !ok.is_empty() {
                    eprintln!("[launcher] extensions ready: {}", ok.join(", "));
                }
                for (id, e) in fail {
                    eprintln!("[launcher] extension {id} failed: {e}");
                }
            });

            // API task on the shared tokio runtime.
            match settings::ensure_secret() {
                Ok(s) if s.api_enabled => {
                    let (secret, port) = (s.api_secret.clone(), s.api_port);
                    tauri::async_runtime::spawn(async move {
                        api::serve(secret, port).await;
                    });
                }
                Ok(_) => eprintln!("[launcher] automation API disabled in settings"),
                Err(e) => eprintln!("[launcher] API secret init failed: {e}"),
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod naming_tests {
    use super::next_profile_name;

    #[test]
    fn picks_lowest_free_number() {
        let taken = vec![
            "Profile 1".to_string(),
            "profile 3".to_string(),
            "shop".to_string(),
        ];
        assert_eq!(next_profile_name(&taken), "Profile 2");
        assert_eq!(next_profile_name(&[]), "Profile 1");
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    #[test]
    fn pins_override_randomisation() {
        let mut p = serde_json::json!({
            "navigator": { "platform": "Windows" },
            "pin": { "platform_version": "10.0.0", "hardware_concurrency": 12, "device_memory": 16 }
        })
        .as_object()
        .unwrap()
        .clone();
        randomize_platform_version(&mut p);
        randomize_hardware(&mut p);
        assert_eq!(p["navigator"]["platform_version"], "10.0.0");
        assert_eq!(
            (
                p["navigator"]["hardware_concurrency"].as_u64(),
                p["navigator"]["device_memory"].as_u64()
            ),
            (Some(12), Some(16))
        );

        for _ in 0..50 {
            let mut w = serde_json::json!({ "navigator": { "platform": "Windows" }, "pin": { "os": "win11" } })
                .as_object().unwrap().clone();
            randomize_platform_version(&mut w);
            assert_ne!(w["navigator"]["platform_version"], "10.0.0");
        }
    }
}
