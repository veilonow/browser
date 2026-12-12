use crate::{
    process::{self, Tracker},
    profile, proxy, settings,
};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Launch result: OS pid plus CDP endpoint when remote-debugging is on.
pub struct LaunchOutcome {
    pub pid: u32,
    pub cdp: Option<process::CdpInfo>,
}

/// Resolve the browser executable: Settings override, then the downloaded engine.
pub fn resolve_binary() -> Result<PathBuf> {
    if let Some(p) = settings::load()?
        .browser_path
        .filter(|p| !p.trim().is_empty())
    {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Ok(pb);
        }
    }
    if let Ok(pb) = crate::runtime::binary_path() {
        if pb.exists() {
            return Ok(pb);
        }
    }
    anyhow::bail!("Browser engine not installed yet - open Settings to download it, or set the Browser path manually")
}

pub async fn launch_profile(
    profile_id: &str,
    enable_cdp: bool,
    headless: bool,
) -> Result<LaunchOutcome> {
    crate::license::ensure_can_launch()?;
    let stored = profile::load_raw(profile_id)?;
    let firefox = crate::firefox::is_firefox(&stored.config);
    anyhow::ensure!(
        !(firefox && enable_cdp),
        "Automation (CDP) works with Chromium-family profiles only, not Firefox."
    );
    let udd = profile::user_data_dir(profile_id)?;

    // Stored proxy by id, else ephemeral inline (quick profiles, not in store).
    let bound_proxy: Option<proxy::ProxyEntry> = stored
        .meta
        .proxy_id
        .as_deref()
        .and_then(|pid| proxy::get(pid).ok().flatten())
        .or_else(|| stored.meta.inline_proxy.clone());

    // Credentials and VLESS go through a local listener the engine can use; the
    // geo lookup for "auto" timezone/language goes through it too.
    let (engine_proxy, tunnel) = match bound_proxy.as_ref() {
        Some(p) => {
            let (local, t) = crate::tunnel::open(p).await?;
            (Some(local), t)
        }
        None => (None, None),
    };

    let mut raw = stored.config.clone();
    raw.remove("_meta");
    resolve_auto_fields(&mut raw, engine_proxy.as_ref()).await;
    if firefox {
        return launch_firefox(
            profile_id,
            &stored,
            &raw,
            &udd,
            engine_proxy.as_ref(),
            tunnel,
            headless,
        )
        .await;
    }

    // A profile can run on an older real engine so its browser version is genuine.
    let bin = crate::runtime::ensure_engine(crate::engine::wanted_major(&stored.config).as_deref())
        .await?;
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(crate::engine::fingerprint_args(&raw, profile_id));
    cmd.arg(format!("--user-data-dir={}", udd.display()));
    // Window title shows the profile, so several open profiles can be told apart.
    if let Some(name) = stored
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        cmd.arg(format!("--window-name={}", name.trim()));
    }
    cmd.arg("--no-first-run");
    cmd.arg("--no-default-browser-check");
    // Chromium keeps only the LAST --load-extension flag, so every unpacked
    // extension (phone/GPU spoof + curated catalog) must go in one comma-joined flag.
    let mut ext_dirs: Vec<PathBuf> = Vec::new();
    // Phones need the profile extension on every OS: it carries the device's screen,
    // touch and platform as well as its GPU.
    // Built-in device by id, or a self-describing mobile block (premium/custom phones).
    let phone = crate::mobile::device_of(&raw)
        .map(|d| d.view())
        .or_else(|| crate::mobile::view_from_cfg(&raw));
    if let Some(d) = &phone {
        cmd.args(d.launch_args());
        ext_dirs.push(crate::gpu_override::write_extension_with(
            &udd,
            &d.gpu_vendor,
            &d.gpu_renderer,
            &d.page_script(),
        )?);
        cmd.arg("--disable-features=WebGPU");
    }
    // The engine spoofs GPU strings only on Linux; elsewhere a profile extension does it,
    // and WebGPU (which would report the real adapter) is switched off.
    if phone.is_none() && !cfg!(target_os = "linux") && crate::engine::gpu_spoofing_on(&raw) {
        // A preset's own card (Mac models, premium devices) wins over the seed's pick.
        let pinned = raw
            .get("gpu")
            .and_then(|g| Some((g["vendor"].as_str()?, g["renderer"].as_str()?)));
        let (vendor, renderer) = pinned.unwrap_or_else(|| {
            crate::gpu_override::gpu_for(
                crate::engine::seed_of(&raw, profile_id),
                crate::engine::platform_of(&raw),
            )
        });
        ext_dirs.push(crate::gpu_override::write_extension(
            &udd, vendor, renderer,
        )?);
        cmd.arg("--disable-features=WebGPU");
    }
    // Curated catalog extensions (Cookie-Editor, etc.) — only ones already unpacked,
    // so a launch never blocks on the network.
    ext_dirs.extend(crate::extensions::cached_enabled_dirs());
    if !ext_dirs.is_empty() {
        let joined = ext_dirs
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(",");
        cmd.arg(format!("--load-extension={joined}"));
    }
    // Fixed OSCrypt keys so cookies.rs can read and write the cookie store.
    #[cfg(target_os = "linux")]
    cmd.arg("--password-store=basic");
    #[cfg(target_os = "macos")]
    cmd.arg("--use-mock-keychain");
    if !headless && !enable_cdp {
        cmd.arg("--hide-crash-restore-bubble");
    }

    if let Some(p) = engine_proxy.as_ref() {
        cmd.arg(format!("--proxy-server={}", p.to_proxy_server_arg()));
        // QUIC cannot ride an HTTP or SOCKS5 CONNECT tunnel; keep all traffic on TCP.
        cmd.arg("--disable-quic");
    }

    // CDP: port=0 makes Chrome pick free port and write DevToolsActivePort.
    if enable_cdp {
        let _ = std::fs::remove_file(udd.join("DevToolsActivePort"));
        cmd.arg("--remote-debugging-port=0");
        cmd.arg("--remote-allow-origins=*");
    }

    if headless {
        cmd.arg("--headless=new");
    }

    // Land interactive profiles on the Veilo profile-check page (opt-out in Settings).
    // Skipped for headless and automation (CDP) launches so it never disrupts scripts.
    if !headless
        && !enable_cdp
        && settings::load()
            .map(|s| s.open_check_on_launch)
            .unwrap_or(true)
    {
        cmd.arg("https://veilonow.io/check");
    }

    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        // 0x08000000 = CREATE_NO_WINDOW — suppress the brief console flash
        // when a Tauri GUI app spawns the engine binary.
        cmd.creation_flags(0x08000000);
    }
    let child = cmd.spawn().context("spawn browser engine")?;
    let pid = Tracker::shared().track(profile_id.to_string(), child, stored.meta.temporary, tunnel);

    profile::touch_launched(profile_id, None)?;

    let cdp = if enable_cdp {
        match read_devtools_endpoint(&udd).await {
            Some(c) => {
                eprintln!(
                    "[launcher] CDP ready for {profile_id}: {}",
                    c.web_socket_debugger_url
                );
                Tracker::shared().set_cdp(profile_id, c.clone());
                Some(c)
            }
            None => {
                eprintln!("[launcher] CDP: DevToolsActivePort not found within timeout");
                None
            }
        }
    } else {
        None
    };

    Ok(LaunchOutcome { pid, cdp })
}

async fn launch_firefox(
    profile_id: &str,
    stored: &profile::StoredProfile,
    raw: &serde_json::Map<String, serde_json::Value>,
    udd: &Path,
    proxy: Option<&proxy::ProxyEntry>,
    tunnel: Option<crate::tunnel::Tunnel>,
    headless: bool,
) -> Result<LaunchOutcome> {
    let build = crate::firefox::build(crate::engine::wanted_major(raw).as_deref());
    let exe = crate::firefox::ensure(build).await?;
    let dir = crate::firefox::profile_dir(udd);
    std::fs::create_dir_all(&dir)?;
    let lang = raw
        .get("navigator")
        .and_then(|n| n.get("language"))
        .and_then(|v| v.as_str());
    std::fs::write(dir.join("user.js"), crate::firefox::user_js(proxy, lang))?;

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.arg("-no-remote").arg("-profile").arg(&dir);
    if headless {
        cmd.arg("--headless");
    }
    for (k, v) in
        crate::firefox::config_env(&crate::firefox::camou_config(raw, profile_id, build.major))
    {
        cmd.env(k, v);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);
    let child = cmd.spawn().context("start Firefox")?;
    let pid = Tracker::shared().track(profile_id.to_string(), child, stored.meta.temporary, tunnel);
    profile::touch_launched(profile_id, None)?;
    Ok(LaunchOutcome { pid, cdp: None })
}

/// Poll `<udd>/DevToolsActivePort` for ~6s; line 1 = port, line 2 = ws path.
async fn read_devtools_endpoint(udd: &Path) -> Option<process::CdpInfo> {
    let file = udd.join("DevToolsActivePort");
    for _ in 0..60 {
        if let Ok(txt) = std::fs::read_to_string(&file) {
            let mut lines = txt.lines();
            if let (Some(port_s), Some(path)) = (lines.next(), lines.next()) {
                if let Ok(port) = port_s.trim().parse::<u16>() {
                    return Some(process::CdpInfo {
                        port,
                        http_url: format!("http://127.0.0.1:{port}"),
                        web_socket_debugger_url: format!("ws://127.0.0.1:{port}{}", path.trim()),
                    });
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

/// Resolve "auto" sentinels in profile JSON; with proxy: live → cached → country tag → host warn.
async fn resolve_auto_fields(
    cfg: &mut serde_json::Map<String, serde_json::Value>,
    proxy_opt: Option<&proxy::ProxyEntry>,
) {
    let want_tz_auto = cfg.get("timezone").and_then(|v| v.as_str()) == Some("auto");
    let want_lang_auto = cfg
        .get("navigator")
        .and_then(|n| n.get("language"))
        .and_then(|v| v.as_str())
        == Some("auto");
    let want_geo_auto = matches!(
        cfg.get("geolocation")
            .and_then(|g| g.get("mode"))
            .and_then(|v| v.as_str()),
        Some("auto")
    );

    if !(want_tz_auto || want_lang_auto || want_geo_auto) {
        return;
    }

    eprintln!(
        "[launcher] resolving auto fields (tz={} lang={} geo={} proxy={})",
        want_tz_auto,
        want_lang_auto,
        want_geo_auto,
        proxy_opt
            .map(|p| format!("{}:{}", p.host, p.port))
            .unwrap_or_else(|| "(direct)".into()),
    );

    // ---- geo source ----
    let mut source = "";
    let geo: Option<proxy::GeoInfo> = match proxy_opt {
        Some(p) => match proxy::geo_check_via(Some(p), None).await {
            Ok(g) => {
                source = "proxy-live";
                Some(g)
            }
            Err(e) => {
                eprintln!("[launcher] proxy geo failed: {e} — falling back to cached snapshot");
                if let Some(snap) = proxy::latest_test(&p.id) {
                    if !snap.country_code.is_empty() || !snap.timezone.is_empty() {
                        source = "cached-snapshot";
                        Some(proxy::GeoInfo {
                            ip: snap.ip,
                            country: snap.country,
                            country_code: snap.country_code,
                            region: snap.region,
                            city: snap.city,
                            isp: snap.isp,
                            timezone: snap.timezone,
                            latitude: snap.latitude,
                            longitude: snap.longitude,
                            provider: snap.provider,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
                .or_else(|| {
                    if !p.country.is_empty() {
                        source = "country-tag";
                        Some(proxy::GeoInfo {
                            ip: String::new(),
                            country: String::new(),
                            country_code: p.country.clone(),
                            region: String::new(),
                            city: String::new(),
                            isp: String::new(),
                            timezone: String::new(),
                            latitude: 0.0,
                            longitude: 0.0,
                            provider: String::new(),
                        })
                    } else {
                        None
                    }
                })
            }
        },
        None => match proxy::geo_check_via(None, None).await {
            Ok(g) => {
                source = "direct-live";
                Some(g)
            }
            Err(e) => {
                eprintln!("[launcher] direct geo failed: {e} — falling back to host TZ/locale");
                None
            }
        },
    };

    let host_warn = || {
        if proxy_opt.is_some() {
            eprintln!(
                "[launcher] WARNING: proxy is bound but every geo source failed; \
                 using the LAUNCHER HOST's TZ/locale.  This will leak your real \
                 timezone — re-test the proxy or set the timezone manually."
            );
        }
    };

    // ---- concrete tz/locale/lat/lng ----
    let (resolved_tz, resolved_locale, resolved_lat, resolved_lng) = match geo {
        Some(ref g) => {
            let tz = if !g.timezone.is_empty() {
                g.timezone.clone()
            } else {
                proxy::country_to_timezone(&g.country_code).to_string()
            };
            let locale = proxy::country_to_locale(&g.country_code).to_string();
            let lat = if g.latitude != 0.0 {
                Some(g.latitude)
            } else {
                None
            };
            let lng = if g.longitude != 0.0 {
                Some(g.longitude)
            } else {
                None
            };
            (tz, locale, lat, lng)
        }
        None => {
            host_warn();
            (
                host_timezone().unwrap_or_else(|| "UTC".into()),
                host_locale().unwrap_or_else(|| "en-US".into()),
                None,
                None,
            )
        }
    };

    eprintln!("[launcher] resolved tz={resolved_tz} locale={resolved_locale} (source={source})");

    if want_tz_auto {
        cfg.insert(
            "timezone".into(),
            serde_json::Value::String(resolved_tz.clone()),
        );
    }

    if want_lang_auto {
        let base = resolved_locale
            .split('-')
            .next()
            .unwrap_or(&resolved_locale)
            .to_string();
        let accept = if resolved_locale == "en-US" {
            "en-US,en;q=0.9".to_string()
        } else {
            format!("{resolved_locale},{base};q=0.9,en-US;q=0.8,en;q=0.7")
        };
        let languages = if resolved_locale == "en-US" {
            vec![
                serde_json::Value::String("en-US".into()),
                serde_json::Value::String("en".into()),
            ]
        } else {
            vec![
                serde_json::Value::String(resolved_locale.clone()),
                serde_json::Value::String(base),
                serde_json::Value::String("en-US".into()),
                serde_json::Value::String("en".into()),
            ]
        };
        if let Some(nav) = cfg.get_mut("navigator").and_then(|v| v.as_object_mut()) {
            nav.insert(
                "language".into(),
                serde_json::Value::String(resolved_locale.clone()),
            );
            nav.insert("accept_language".into(), serde_json::Value::String(accept));
            nav.insert("languages".into(), serde_json::Value::Array(languages));
        }
        // Always overwrite icu_locale so it matches resolved navigator.language.
        cfg.insert(
            "icu_locale".into(),
            serde_json::Value::String(resolved_locale),
        );
    }

    if want_geo_auto {
        if let (Some(lat), Some(lng)) = (resolved_lat, resolved_lng) {
            cfg.insert(
                "geolocation".into(),
                serde_json::json!({
                    "mode": "manual",
                    "latitude": lat,
                    "longitude": lng,
                    "accuracy": 50.0,
                }),
            );
        } else {
            cfg.remove("geolocation");
        }
    }
}

/// Read host TZ from /etc/localtime symlink, fall back to $TZ.
fn host_timezone() -> Option<String> {
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let path = target.to_string_lossy().into_owned();
        for prefix in ["/usr/share/zoneinfo/", "/var/db/timezone/zoneinfo/"] {
            if let Some(tz) = path.strip_prefix(prefix) {
                return Some(tz.to_string());
            }
        }
    }
    std::env::var("TZ").ok().filter(|s| !s.is_empty())
}

/// Extract BCP-47 locale from $LANG/$LC_ALL ("en_US.UTF-8" → "en-US").
fn host_locale() -> Option<String> {
    for var in ["LANG", "LC_ALL", "LC_MESSAGES"] {
        if let Ok(v) = std::env::var(var) {
            let stripped = v.split('.').next().unwrap_or("").replace('_', "-");
            if stripped.contains('-') {
                return Some(stripped);
            }
        }
    }
    None
}
