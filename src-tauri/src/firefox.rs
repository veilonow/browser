//! Firefox profiles on Camoufox (MPL-2.0, github.com/daijro/camoufox), a Firefox build that
//! takes its fingerprint from CAMOU_CONFIG_n environment variables. Builds download on a
//! profile's first start, SHA-256 checked like the Chromium engines.

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

pub struct FirefoxBuild {
    pub major: &'static str,
    pub tag: &'static str,
    pub sha256: &'static str,
}

/// Windows builds, newest first. Digests taken from the GitHub release files (Dec 2026).
pub const BUILDS: &[FirefoxBuild] = &[
    FirefoxBuild { major: "152", tag: "152.0.4-beta.29", sha256: "b9ccdc298330e96f807999fe22aa212e9847fc9e210bc36b2e965b6cce03b25b" },
    FirefoxBuild { major: "135", tag: "135.0.1-beta.24", sha256: "7b8dd86d9d26fa71e7d8809e311d16223dc74bff2c7feb2a7e7f8b7e8ccdf206" },
    FirefoxBuild { major: "134", tag: "134.0.2-beta.20", sha256: "45ba56e13e2254c31d913a43c5f0f66b33f0b0be6fdd7481e2fda3a4d079161e" },
    FirefoxBuild { major: "133", tag: "133.0-beta.19", sha256: "0dac924ac14276d9155666c8c0e4119fe8851a0dd7a2811ba7b9af208e0659ff" },
    FirefoxBuild { major: "132", tag: "132.0.2-beta.17", sha256: "17720cfc3605fdb03422b4a4d1220e5a7fca5f4108f9d77884b40b422bc3eb34" },
];

pub fn supported() -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86_64"))
}

pub fn build(major: Option<&str>) -> &'static FirefoxBuild {
    major.and_then(|m| BUILDS.iter().find(|b| b.major == m)).unwrap_or(&BUILDS[0])
}

/// True when a stored profile is a Firefox profile.
pub fn is_firefox(cfg: &Map<String, Value>) -> bool {
    cfg.get("browser").and_then(|b| b.get("family")).and_then(Value::as_str) == Some("firefox")
}

fn dir_for(b: &FirefoxBuild) -> Result<PathBuf> {
    Ok(crate::runtime::runtime_dir()?.join("firefox").join(b.tag))
}

pub fn installed(b: &FirefoxBuild) -> bool {
    dir_for(b).map(|d| d.join("camoufox.exe").exists()).unwrap_or(false)
}

/// Path to camoufox.exe for a build, downloading and unpacking it the first time.
pub async fn ensure(b: &FirefoxBuild) -> Result<PathBuf> {
    anyhow::ensure!(supported(), "Firefox profiles run on Windows only for now.");
    let root = dir_for(b)?;
    let exe = root.join("camoufox.exe");
    if exe.exists() {
        return Ok(exe);
    }
    let label = format!("Firefox {} (first use)", b.major);
    let file = format!("camoufox-{}-win.x86_64.zip", b.tag);
    let url = format!("https://github.com/daijro/camoufox/releases/download/v{}/{file}", b.tag);
    let runtime = crate::runtime::runtime_dir()?;
    std::fs::create_dir_all(&runtime)?;
    let tmp = runtime.join(format!("{file}.part"));
    let mut resp = reqwest::Client::builder().user_agent("veilo-browser").build()?.get(&url).send().await?
        .error_for_status().with_context(|| format!("download {url}"))?;
    let total = resp.content_length().unwrap_or(0);
    let mut out = tokio::fs::File::create(&tmp).await?;
    let mut hasher = Sha256::new();
    let (mut received, mut last) = (0u64, u64::MAX);
    while let Some(chunk) = resp.chunk().await? {
        hasher.update(&chunk);
        out.write_all(&chunk).await?;
        received += chunk.len() as u64;
        let pct = (received * 100).checked_div(total).unwrap_or(0);
        if pct != last {
            last = pct;
            progress(&label, "download", pct);
        }
    }
    out.flush().await?;
    drop(out);
    let digest: String = hasher.finalize().iter().map(|x| format!("{x:02x}")).collect();
    if digest != b.sha256 {
        let _ = std::fs::remove_file(&tmp);
        anyhow::bail!("Firefox {} download failed verification (sha256 {digest})", b.tag);
    }
    progress(&label, "extract", 100);
    let staging = root.with_extension("staging");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let (zip, dest) = (tmp.clone(), staging.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        zip::ZipArchive::new(std::fs::File::open(&zip)?)?.extract(&dest)?;
        Ok(())
    })
    .await??;
    let _ = std::fs::remove_file(&tmp);
    anyhow::ensure!(staging.join("camoufox.exe").exists(), "the Firefox archive has no camoufox.exe");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::rename(&staging, &root).context("move Firefox into place")?;
    progress(&label, "done", 100);
    Ok(exe)
}

fn progress(label: &str, phase: &str, percent: u64) {
    if let Some(app) = crate::app_handle() {
        use tauri::Emitter;
        let _ = app.emit("engine:progress", json!({ "label": label, "phase": phase, "percent": percent }));
    }
}

/// What Firefox on the profile's system says about itself.
fn identity(platform: &str, major: &str) -> (String, &'static str, &'static str) {
    match platform {
        "macOS" | "MacIntel" => (
            format!("Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:{major}.0) Gecko/20100101 Firefox/{major}.0"),
            "MacIntel",
            "Intel Mac OS X 10.15",
        ),
        "Linux" | "Linux x86_64" => (
            format!("Mozilla/5.0 (X11; Linux x86_64; rv:{major}.0) Gecko/20100101 Firefox/{major}.0"),
            "Linux x86_64",
            "Linux x86_64",
        ),
        _ => (
            format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:{major}.0) Gecko/20100101 Firefox/{major}.0"),
            "Win32",
            "Windows NT 10.0; Win64; x64",
        ),
    }
}

/// Firefox prints ANGLE renderers without Chrome's PCI id and shader-model suffix.
fn firefox_renderer(chrome_renderer: &str) -> String {
    let mut r = chrome_renderer.to_string();
    if let Some(i) = r.find(" (0x") {
        if let Some(j) = r[i..].find(')') {
            r.replace_range(i..i + j + 1, "");
        }
    }
    r.replace(", D3D11)", ")")
}

/// CAMOU_CONFIG for a stored profile whose "auto" fields are already resolved.
pub fn camou_config(cfg: &Map<String, Value>, profile_id: &str, major: &str) -> Value {
    let nav = cfg.get("navigator").and_then(Value::as_object);
    let platform = nav.and_then(|n| n.get("platform")).and_then(Value::as_str).unwrap_or("Windows");
    let (ua, plat, oscpu) = identity(platform, major);
    let mut c = json!({
        "navigator.userAgent": ua,
        "navigator.appVersion": "5.0 (Windows)",
        "navigator.platform": plat,
        "navigator.oscpu": oscpu,
        "headers.User-Agent": ua,
    });
    if plat == "MacIntel" {
        c["navigator.appVersion"] = json!("5.0 (Macintosh)");
    } else if plat.starts_with("Linux") {
        c["navigator.appVersion"] = json!("5.0 (X11)");
    }
    if let Some(n) = nav.and_then(|n| n.get("hardware_concurrency")).and_then(Value::as_u64).filter(|n| *n > 0) {
        c["navigator.hardwareConcurrency"] = json!(n);
    }
    if let Some(tz) = cfg.get("timezone").and_then(Value::as_str).filter(|t| !t.is_empty() && *t != "auto") {
        c["timezone"] = json!(tz);
    }
    if let Some(lang) = nav.and_then(|n| n.get("language")).and_then(Value::as_str).filter(|l| !l.is_empty() && *l != "auto") {
        let mut parts = lang.splitn(2, '-');
        c["locale:language"] = json!(parts.next().unwrap_or("en"));
        if let Some(region) = parts.next() {
            c["locale:region"] = json!(region.to_uppercase());
        }
        c["headers.Accept-Language"] = json!(format!("{lang},{};q=0.5", lang.split('-').next().unwrap_or("en")));
    }
    let pinned = cfg.get("gpu").and_then(|g| Some((g["vendor"].as_str()?, g["renderer"].as_str()?)));
    let (vendor, renderer) = pinned.unwrap_or_else(|| {
        crate::gpu_override::gpu_for(crate::engine::seed_of(cfg, profile_id), crate::engine::platform_of(cfg))
    });
    c["webGl:vendor"] = json!(vendor);
    c["webGl:renderer"] = json!(firefox_renderer(renderer));
    c
}

/// CAMOU_CONFIG split as Camoufox reads it; Windows caps an environment value at 2047 chars.
pub fn config_env(config: &Value) -> Vec<(String, String)> {
    let s = config.to_string();
    let chars: Vec<char> = s.chars().collect();
    chars.chunks(2047).enumerate().map(|(i, c)| (format!("CAMOU_CONFIG_{}", i + 1), c.iter().collect())).collect()
}

/// user.js for the Firefox profile: its proxy, WebRTC kept inside it, and no first-run noise.
pub fn user_js(proxy: Option<&crate::proxy::ProxyEntry>, lang: Option<&str>) -> String {
    let mut prefs: Vec<(String, String)> = vec![
        ("browser.shell.checkDefaultBrowser".into(), "false".into()),
        ("browser.aboutwelcome.enabled".into(), "false".into()),
        ("datareporting.policy.dataSubmissionEnabled".into(), "false".into()),
        ("media.peerconnection.ice.default_address_only".into(), "true".into()),
        ("media.peerconnection.ice.no_host".into(), "true".into()),
        ("media.peerconnection.ice.proxy_only_if_behind_proxy".into(), "true".into()),
        ("network.http.http3.enable".into(), "false".into()),
    ];
    match proxy {
        Some(p) => {
            let host = serde_json::to_string(&p.host).unwrap_or_default();
            prefs.push(("network.proxy.type".into(), "1".into()));
            if p.kind == crate::proxy::ProxyKind::Socks5 {
                prefs.push(("network.proxy.socks".into(), host));
                prefs.push(("network.proxy.socks_port".into(), p.port.to_string()));
                prefs.push(("network.proxy.socks_version".into(), "5".into()));
                prefs.push(("network.proxy.socks_remote_dns".into(), "true".into()));
            } else {
                for k in ["http", "ssl"] {
                    prefs.push((format!("network.proxy.{k}"), host.clone()));
                    prefs.push((format!("network.proxy.{k}_port"), p.port.to_string()));
                }
            }
            prefs.push(("network.proxy.no_proxies_on".into(), "\"\"".into()));
        }
        None => prefs.push(("network.proxy.type".into(), "0".into())),
    }
    if let Some(l) = lang.filter(|l| !l.is_empty() && *l != "auto") {
        prefs.push(("intl.accept_languages".into(), serde_json::to_string(l).unwrap_or_default()));
    }
    prefs.iter().map(|(k, v)| format!("user_pref(\"{k}\", {v});\n")).collect()
}

/// Profile folder Firefox uses, inside the profile's own data folder.
pub fn profile_dir(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join("firefox")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_profile_reports_firefox_on_windows_with_its_settings() {
        let cfg = json!({
            "navigator": { "platform": "Windows", "hardware_concurrency": 12, "language": "es-ES" },
            "timezone": "Europe/Madrid",
            "gpu": { "vendor": "Google Inc. (NVIDIA)", "renderer": "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 (0x00002504) Direct3D11 vs_5_0 ps_5_0, D3D11)" },
        });
        let c = camou_config(cfg.as_object().unwrap(), "p1", "135");
        assert_eq!(c["navigator.userAgent"], "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:135.0) Gecko/20100101 Firefox/135.0");
        assert_eq!(c["navigator.platform"], "Win32");
        assert_eq!(c["navigator.hardwareConcurrency"], 12);
        assert_eq!(c["timezone"], "Europe/Madrid");
        assert_eq!(c["locale:language"], "es");
        assert_eq!(c["locale:region"], "ES");
        assert_eq!(c["webGl:renderer"], "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0)");
    }

    #[test]
    fn long_config_is_split_into_numbered_chunks_that_rejoin() {
        let big = json!({ "x": "a".repeat(5000) });
        let env = config_env(&big);
        assert_eq!(env.len(), 3);
        assert_eq!(env[0].0, "CAMOU_CONFIG_1");
        assert_eq!(env.iter().map(|(_, v)| v.as_str()).collect::<String>(), big.to_string());
    }

    #[test]
    fn socks_proxy_and_webrtc_go_into_user_js() {
        let p = crate::tunnel::local_socks(([127, 0, 0, 1], 41000).into());
        let js = user_js(Some(&p), Some("de-DE"));
        assert!(js.contains("user_pref(\"network.proxy.socks\", \"127.0.0.1\");"));
        assert!(js.contains("user_pref(\"network.proxy.socks_port\", 41000);"));
        assert!(js.contains("user_pref(\"network.proxy.socks_remote_dns\", true);"));
        assert!(js.contains("user_pref(\"media.peerconnection.ice.no_host\", true);"));
        assert!(js.contains("user_pref(\"intl.accept_languages\", \"de-DE\");"));
    }
}
