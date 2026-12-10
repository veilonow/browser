//! Engine runtime: downloads the pinned fingerprint-chromium release from GitHub,
//! verifies its SHA-256 and unpacks it. Emits `runtime:progress` / `runtime:done`.

use crate::engine::{self, EngineArchive, ENGINE_VERSION};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tauri::{Emitter, Window};
use tokio::io::AsyncWriteExt;

/// Runtime dir under the platform data dir; kept outside the launcher bundle.
pub fn runtime_dir() -> Result<PathBuf> {
    let base = dirs::data_dir().context("platform data dir not available")?;
    Ok(base.join(crate::store::APP_DIR).join("runtime"))
}

fn engine_root() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("engine"))
}

/// Path to the browser executable inside the unpacked engine.
pub fn binary_path() -> Result<PathBuf> {
    let a = engine::host_archive().context("no engine build for this platform")?;
    Ok(engine_root()?.join(a.top_dir).join(a.exe))
}

#[derive(Serialize, Deserialize, Default)]
struct Manifest {
    engine_version: Option<String>,
}

fn manifest_path() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("manifest.json"))
}

fn load_manifest() -> Manifest {
    manifest_path()
        .ok()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

#[derive(Serialize, Clone, Debug)]
pub struct RuntimeStatus {
    /// False where no engine build exists for this OS; launches then need a manual path.
    pub supported: bool,
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub installed_version: Option<String>,
    pub engine_version: String,
    pub update_available: bool,
}

#[tauri::command]
pub async fn runtime_status() -> Result<RuntimeStatus, String> {
    let supported = engine::host_archive().is_some();
    let path = binary_path().ok().filter(|p| p.exists());
    let installed_version = load_manifest().engine_version;
    let installed = path.is_some();
    Ok(RuntimeStatus {
        supported,
        installed,
        update_available: installed && installed_version.as_deref() != Some(ENGINE_VERSION),
        binary_path: path,
        installed_version,
        engine_version: ENGINE_VERSION.to_string(),
    })
}

#[tauri::command]
pub async fn runtime_install(window: Window, force: bool) -> Result<RuntimeStatus, String> {
    install(&window, force).await.map_err(|e| format!("{e:#}"))?;
    let _ = window.emit("runtime:done", ());
    runtime_status().await
}

async fn install(window: &Window, force: bool) -> Result<()> {
    let archive = engine::host_archive().context("No browser engine build for this platform")?;
    let status = runtime_status().await.map_err(anyhow::Error::msg)?;
    if status.installed && !status.update_available && !force {
        return Ok(());
    }
    let root = engine_root()?;
    fs::create_dir_all(&root)?;
    let tmp = runtime_dir()?.join(format!("{}.part", archive.file));
    download_verified(window, &archive, &tmp).await?;

    progress(window, "extract", 1, 1);
    // Unpack beside the live copy, then swap, so a failed update leaves the old engine usable.
    let staging = runtime_dir()?.join("engine.staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let (zip, dest, file) = (tmp.clone(), staging.clone(), archive.file);
    tokio::task::spawn_blocking(move || extract(&zip, &dest, file)).await??;
    let _ = fs::remove_file(&tmp);
    if !staging.join(archive.top_dir).join(archive.exe).exists() {
        anyhow::bail!("engine archive did not contain {}/{}", archive.top_dir, archive.exe);
    }
    let _ = fs::remove_dir_all(&root);
    fs::rename(&staging, &root).context("move engine into place")?;
    #[cfg(unix)]
    fix_unix_exec_bits(&root);

    fs::write(
        manifest_path()?,
        serde_json::to_string_pretty(&Manifest {
            engine_version: Some(ENGINE_VERSION.to_string()),
        })?,
    )?;
    Ok(())
}

fn progress(window: &Window, phase: &str, received: u64, total: u64) {
    let percent = if total > 0 { received * 100 / total } else { 0 };
    let _ = window.emit(
        "runtime:progress",
        serde_json::json!({
            "label": format!("Browser engine {ENGINE_VERSION}"),
            "phase": phase,
            "received": received,
            "total": total,
            "percent": percent,
        }),
    );
}

async fn download_verified(window: &Window, archive: &EngineArchive, dest: &Path) -> Result<()> {
    let url = engine::download_url(archive);
    let mut resp = reqwest::Client::builder()
        .user_agent("veilo-browser")
        .build()?
        .get(&url)
        .send()
        .await?
        .error_for_status()
        .with_context(|| format!("download {url}"))?;
    let total = resp.content_length().unwrap_or(0);
    let mut out = tokio::fs::File::create(dest).await?;
    let mut hasher = Sha256::new();
    let (mut received, mut last_pct) = (0u64, u64::MAX);
    while let Some(chunk) = resp.chunk().await? {
        hasher.update(&chunk);
        out.write_all(&chunk).await?;
        received += chunk.len() as u64;
        let pct = if total > 0 { received * 100 / total } else { 0 };
        if pct != last_pct {
            last_pct = pct;
            progress(window, "download", received, total);
        }
    }
    out.flush().await?;
    drop(out);
    let digest = hex(&hasher.finalize());
    if digest != archive.sha256 {
        let _ = fs::remove_file(dest);
        anyhow::bail!(
            "engine download failed verification (sha256 {digest}, expected {})",
            archive.sha256
        );
    }
    Ok(())
}

/// Path to an engine build's browser, downloading and unpacking it the first time a
/// profile needs it. The default engine is the one Settings installs.
pub async fn ensure_engine(major: Option<&str>) -> Result<PathBuf> {
    let builds = engine::builds();
    let Some(build) = major.and_then(|m| builds.iter().find(|b| b.major == m)) else {
        return crate::launch::resolve_binary();
    };
    if build.version == ENGINE_VERSION {
        return crate::launch::resolve_binary();
    }
    let root = runtime_dir()?.join("engines").join(build.version);
    let exe = root.join(build.archive.top_dir).join(build.archive.exe);
    if exe.exists() {
        return Ok(exe);
    }
    let label = format!("Browser engine {} (first use)", build.major);
    let tmp = runtime_dir()?.join(format!("{}.part", build.archive.file));
    fs::create_dir_all(runtime_dir()?)?;
    let url = engine::download_url_for(build.version, &build.archive);
    let mut resp = reqwest::Client::builder().user_agent("veilo-browser").build()?.get(&url).send().await?
        .error_for_status().with_context(|| format!("download {url}"))?;
    let total = resp.content_length().unwrap_or(0);
    let mut out = tokio::fs::File::create(&tmp).await?;
    let mut hasher = Sha256::new();
    let (mut received, mut last_pct) = (0u64, u64::MAX);
    while let Some(chunk) = resp.chunk().await? {
        hasher.update(&chunk);
        out.write_all(&chunk).await?;
        received += chunk.len() as u64;
        let pct = if total > 0 { received * 100 / total } else { 0 };
        if pct != last_pct {
            last_pct = pct;
            emit_engine_progress(&label, "download", received, total);
        }
    }
    out.flush().await?;
    drop(out);
    let digest = hex(&hasher.finalize());
    if digest != build.archive.sha256 {
        let _ = fs::remove_file(&tmp);
        anyhow::bail!("engine {} download failed verification (sha256 {digest})", build.version);
    }
    emit_engine_progress(&label, "extract", 1, 1);
    let staging = root.with_extension("staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let (zip, dest, file) = (tmp.clone(), staging.clone(), build.archive.file);
    tokio::task::spawn_blocking(move || extract(&zip, &dest, file)).await??;
    let _ = fs::remove_file(&tmp);
    anyhow::ensure!(staging.join(build.archive.top_dir).join(build.archive.exe).exists(),
        "engine archive did not contain {}/{}", build.archive.top_dir, build.archive.exe);
    let _ = fs::remove_dir_all(&root);
    fs::rename(&staging, &root).context("move engine into place")?;
    #[cfg(unix)]
    fix_unix_exec_bits(&root);
    emit_engine_progress(&label, "done", 1, 1);
    Ok(exe)
}

fn emit_engine_progress(label: &str, phase: &str, received: u64, total: u64) {
    if let Some(app) = crate::app_handle() {
        let percent = if total > 0 { received * 100 / total } else { 0 };
        let _ = app.emit("engine:progress", serde_json::json!({
            "label": label, "phase": phase, "received": received, "total": total, "percent": percent,
        }));
    }
}

/// Engines a profile can choose, with whether each is already on this PC.
#[tauri::command]
pub fn engine_builds() -> Vec<serde_json::Value> {
    engine::builds()
        .iter()
        .map(|b| {
            let installed = if b.version == ENGINE_VERSION {
                binary_path().map(|p| p.exists()).unwrap_or(false)
            } else {
                runtime_dir().map(|r| r.join("engines").join(b.version).join(b.archive.top_dir).join(b.archive.exe).exists()).unwrap_or(false)
            };
            serde_json::json!({ "major": b.major, "version": b.version, "default": b.version == ENGINE_VERSION, "installed": installed })
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn extract(archive: &Path, dest: &Path, file: &str) -> Result<()> {
    if file.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(fs::File::open(archive)?)?;
        zip.extract(dest)?;
        return Ok(());
    }
    // tar.xz (Linux): the system tar keeps symlinks and exec bits.
    let status = std::process::Command::new("tar")
        .arg("-xJf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .status()
        .context("run tar to unpack the engine")?;
    if !status.success() {
        anyhow::bail!("tar failed to unpack {}", archive.display());
    }
    Ok(())
}

/// First-4-bytes magic check; matches ELF + every Mach-O flavour.
#[cfg(unix)]
fn fix_unix_exec_bits(root: &Path) {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    const MAGIC: &[[u8; 4]] = &[
        [0x7f, b'E', b'L', b'F'], // ELF
        [0xfe, 0xed, 0xfa, 0xcf],
        [0xcf, 0xfa, 0xed, 0xfe], // Mach-O 64 BE/LE
        [0xfe, 0xed, 0xfa, 0xce],
        [0xce, 0xfa, 0xed, 0xfe], // Mach-O 32 BE/LE
        [0xca, 0xfe, 0xba, 0xbe],
        [0xbe, 0xba, 0xfe, 0xca], // Mach-O universal
    ];
    fn walk(dir: &Path, magic: &[[u8; 4]]) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for ent in entries.flatten() {
            let p = ent.path();
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                walk(&p, magic);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let mut head = [0u8; 4];
            let Ok(mut f) = fs::File::open(&p) else {
                continue;
            };
            if f.read_exact(&mut head).is_err() {
                continue;
            }
            if !magic.iter().any(|m| *m == head) {
                continue;
            }
            if let Ok(meta) = fs::metadata(&p) {
                let mut perm = meta.permissions();
                perm.set_mode(perm.mode() | 0o111);
                let _ = fs::set_permissions(&p, perm);
            }
        }
    }
    walk(root, MAGIC);
}
