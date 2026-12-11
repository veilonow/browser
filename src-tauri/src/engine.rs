//! Browser engine: fingerprint-chromium (BSD-3-Clause, github.com/adryfish/fingerprint-chromium).
//! Pins the release we download and turns a stored profile into its command-line switches.

use serde_json::{Map, Value};

/// Upstream release tag; bump together with the archive digests below.
/// Not 150.0.7871.186: its renderer crashes on canvas/WebGL pixel readback whenever
/// --fingerprint is set (adryfish/fingerprint-chromium#94, #104).
pub const ENGINE_VERSION: &str = "148.0.7778.215";

pub struct EngineArchive {
    pub file: &'static str,
    pub sha256: &'static str,
    /// Directory the archive unpacks into, holding the browser executable.
    pub top_dir: &'static str,
    pub exe: &'static str,
}

/// Archive for this host; None where upstream publishes no build for this version.
pub fn host_archive() -> Option<EngineArchive> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Some(EngineArchive {
        file: "ungoogled-chromium_148.0.7778.215-1.1_windows_x64.zip",
        sha256: "9ef3f471b7a6641b4224532522b29141ce3746e27d55788d88e2fd951f362579",
        top_dir: "ungoogled-chromium_148.0.7778.215-1.1_windows_x64",
        exe: "chrome.exe",
    });
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some(EngineArchive {
        file: "ungoogled-chromium-148.0.7778.215-1-x86_64_linux.tar.xz",
        sha256: "70d239830332e5820aa34dfcb284161cac0429eee25da642830afe04bda717f4",
        top_dir: "ungoogled-chromium-148.0.7778.215-1-x86_64_linux",
        exe: "chrome",
    });
    #[allow(unreachable_code)]
    None
}

pub fn download_url(archive: &EngineArchive) -> String {
    download_url_for(ENGINE_VERSION, archive)
}

pub fn download_url_for(version: &str, archive: &EngineArchive) -> String {
    format!("https://github.com/adryfish/fingerprint-chromium/releases/download/{version}/{}", archive.file)
}

/// A real engine build a profile can run on, so its browser version is genuine, not just a label.
pub struct EngineBuild {
    pub major: &'static str,
    pub version: &'static str,
    pub archive: EngineArchive,
}

#[cfg_attr(not(all(target_os = "windows", target_arch = "x86_64")), allow(unused_macros))]
macro_rules! older {
    ($major:literal, $ver:literal, $sha:literal) => {
        EngineBuild {
            major: $major,
            version: $ver,
            archive: EngineArchive {
                file: concat!("ungoogled-chromium_", $ver, "-1.1_windows_x64.zip"),
                sha256: $sha,
                top_dir: concat!("ungoogled-chromium_", $ver, "-1.1_windows_x64"),
                exe: "chrome.exe",
            },
        }
    };
}

/// Every engine this host can run: the pinned default first, then older Windows builds.
/// Older digests come from the GitHub release downloads (Dec 2026); 150 is left out because
/// it crashes on canvas readback (#94).
pub fn builds() -> Vec<EngineBuild> {
    let mut out = Vec::new();
    if let Some(a) = host_archive() {
        out.push(EngineBuild { major: ENGINE_VERSION.split('.').next().unwrap_or(""), version: ENGINE_VERSION, archive: a });
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    out.extend([
        older!("144", "144.0.7559.132", "ab409667ca7ec3d67a060f1ffea8bd3a450b71ed54d17b361024986e7edd0996"),
        older!("142", "142.0.7444.175", "c99406fe2822cd6b7281b8eb54469bb59b2f1ec13e8d4d0f1f16e871fa25e7ab"),
        older!("139", "139.0.7258.154", "d3991ba80f165936c3a01f2bfbfcbe5d6134fc0c5f2ef317ff3aedfa6b20d7c2"),
        older!("138", "138.0.7204.183", "4979a5fad4bbf936096eb7b192486c55de85bd248410fc84f12b18fe82d54ce3"),
    ]);
    out
}

/// The engine major a stored profile asked for (None = the default engine).
pub fn wanted_major(cfg: &Map<String, Value>) -> Option<String> {
    str_at(cfg, &["browser", "engine"]).map(str::to_string)
}

/// Stable 32-bit seed per profile (FNV-1a), so a profile keeps its fingerprint across launches.
pub fn profile_seed(profile_id: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in profile_id.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn str_at<'a>(cfg: &'a Map<String, Value>, path: &[&str]) -> Option<&'a str> {
    let mut cur = cfg.get(path[0])?;
    for key in &path[1..] {
        cur = cur.get(key)?;
    }
    cur.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn engine_platform(platform: &str) -> Option<&'static str> {
    match platform {
        "Windows" | "Win32" | "Win64" => Some("windows"),
        "macOS" | "MacIntel" => Some("macos"),
        "Linux" | "Linux x86_64" => Some("linux"),
        // Android Chrome is Linux underneath; mobile.rs supplies the phone's UA and screen.
        "Android" => Some("linux"),
        _ => None,
    }
}

/// "de-DE,de;q=0.9,en;q=0.7" -> "de-DE,de,en": the engine takes a plain list.
fn plain_language_list(accept: &str) -> String {
    accept
        .split(',')
        .map(|part| part.split(';').next().unwrap_or("").trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

/// Spoofing the engine applies unless the profile switched that noise to "real".
const SPOOF_SWITCHES: &[(&str, &str)] = &[
    ("fonts", "font"),
    ("audio", "audio"),
    ("canvas", "canvas"),
    ("client_rects", "clientrects"),
    ("webgl", "gpu"),
];

/// The seed a profile runs with: its stored engine seed, else derived from its id.
pub fn seed_of(cfg: &Map<String, Value>, profile_id: &str) -> u32 {
    cfg.get("engine")
        .and_then(|e| e.get("seed"))
        .and_then(Value::as_u64)
        .and_then(|s| u32::try_from(s).ok())
        .unwrap_or_else(|| profile_seed(profile_id))
}

/// "windows" / "macos" / "linux" for the profile's navigator.platform.
pub fn platform_of(cfg: &Map<String, Value>) -> Option<&'static str> {
    str_at(cfg, &["navigator", "platform"]).and_then(engine_platform)
}

/// True unless the profile switched the WebGL noise to "real".
pub fn gpu_spoofing_on(cfg: &Map<String, Value>) -> bool {
    cfg.get("noise").and_then(|n| n.get("webgl")).and_then(|n| n.get("enabled")).and_then(Value::as_bool) != Some(false)
}

/// Fingerprint switches for a stored profile whose "auto" fields are already resolved.
pub fn fingerprint_args(cfg: &Map<String, Value>, profile_id: &str) -> Vec<String> {
    let seed = seed_of(cfg, profile_id);
    let mut args = vec![format!("--fingerprint={seed}")];

    // Advanced: a custom User-Agent override. When set, we keep Sec-CH-UA's major
    // version in step with the UA string so the two don't contradict each other.
    let custom_ua = (cfg
        .get("navigator")
        .and_then(|n| n.get("ua_override"))
        .and_then(Value::as_bool)
        == Some(true))
    .then(|| str_at(cfg, &["navigator", "user_agent"]))
    .flatten();

    if let Some(p) = platform_of(cfg) {
        args.push(format!("--fingerprint-platform={p}"));
    }
    if let Some(v) = str_at(cfg, &["navigator", "platform_version"]) {
        args.push(format!("--fingerprint-platform-version={v}"));
    }
    if let Some(b) = str_at(cfg, &["client_hints", "brand"]) {
        args.push(format!("--fingerprint-brand={b}"));
        let brand_version = custom_ua
            .and_then(chrome_major)
            .or_else(|| str_at(cfg, &["client_hints", "brand_version"]).map(str::to_owned));
        if let Some(v) = brand_version {
            args.push(format!("--fingerprint-brand-version={v}"));
        }
    }
    if let Some(n) = cfg
        .get("navigator")
        .and_then(|n| n.get("hardware_concurrency"))
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
    {
        args.push(format!("--fingerprint-hardware-concurrency={n}"));
    }

    if let Some(lang) = str_at(cfg, &["navigator", "language"]).filter(|l| *l != "auto") {
        args.push(format!("--lang={lang}"));
        let accept = str_at(cfg, &["navigator", "accept_language"])
            .map(plain_language_list)
            .unwrap_or_else(|| lang.to_string());
        args.push(format!("--accept-lang={accept}"));
    }
    if let Some(tz) = str_at(cfg, &["timezone"]).filter(|t| *t != "auto") {
        args.push(format!("--timezone={tz}"));
    }

    let disabled: Vec<&str> = SPOOF_SWITCHES
        .iter()
        .filter(|(key, _)| {
            cfg.get("noise")
                .and_then(|n| n.get(key))
                .and_then(|n| n.get("enabled"))
                .and_then(Value::as_bool)
                == Some(false)
        })
        .map(|(_, switch)| *switch)
        .collect();
    if !disabled.is_empty() {
        args.push(format!("--disable-spoofing={}", disabled.join(",")));
    }
    if let Some(ua) = custom_ua {
        args.push(format!("--user-agent={ua}"));
    }
    args
}

/// The Chrome major version in a UA string ("…Chrome/152.0.0.0…") -> "152".
fn chrome_major(ua: &str) -> Option<String> {
    let rest = ua.split("Chrome/").nth(1)?;
    let major: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!major.is_empty()).then_some(major)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_engine_is_listed_first_and_profiles_pick_by_major() {
        let b = builds();
        assert_eq!(b[0].version, ENGINE_VERSION);
        let cfg = json!({ "browser": { "engine": "142" } });
        assert_eq!(wanted_major(cfg.as_object().unwrap()).as_deref(), Some("142"));
        assert_eq!(wanted_major(json!({}).as_object().unwrap()), None);
    }

    fn cfg(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn ua_override_forces_the_string_and_keeps_client_hints_in_step() {
        let c = cfg(json!({
            "navigator": {
                "ua_override": true,
                "user_agent": "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Mobile Safari/537.36"
            },
            "client_hints": { "brand": "Chrome", "brand_version": "148.0.0.0" },
            "engine": { "seed": 1 }
        }));
        let args = fingerprint_args(&c, "p");
        assert!(args.iter().any(|a| a == "--user-agent=Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Mobile Safari/537.36"));
        // Sec-CH-UA major follows the UA (152), not the stale client_hints value (148).
        assert!(args.iter().any(|a| a == "--fingerprint-brand-version=152"));
        assert!(!args.iter().any(|a| a == "--fingerprint-brand-version=148.0.0.0"));
    }

    #[test]
    fn ua_override_off_leaves_the_engine_to_generate_the_ua() {
        let c = cfg(json!({
            "navigator": { "user_agent": "custom but ignored" },
            "client_hints": { "brand": "Chrome", "brand_version": "148.0.0.0" },
            "engine": { "seed": 1 }
        }));
        let args = fingerprint_args(&c, "p");
        assert!(!args.iter().any(|a| a.starts_with("--user-agent=")));
        assert!(args.iter().any(|a| a == "--fingerprint-brand-version=148.0.0.0"));
    }

    #[test]
    fn full_windows_profile_maps_every_supported_field() {
        let c = cfg(json!({
            "navigator": {
                "platform": "Windows", "platform_version": "15.0.0",
                "hardware_concurrency": 12, "language": "de-DE",
                "accept_language": "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7"
            },
            "client_hints": { "brand": "Edge", "brand_version": "150.0.3500.10" },
            "timezone": "Europe/Berlin",
            "engine": { "seed": 4242 },
            "noise": { "canvas": {"enabled": true}, "fonts": {"enabled": false}, "webgl": {"enabled": false} }
        }));
        assert_eq!(
            fingerprint_args(&c, "ignored"),
            vec![
                "--fingerprint=4242",
                "--fingerprint-platform=windows",
                "--fingerprint-platform-version=15.0.0",
                "--fingerprint-brand=Edge",
                "--fingerprint-brand-version=150.0.3500.10",
                "--fingerprint-hardware-concurrency=12",
                "--lang=de-DE",
                "--accept-lang=de-DE,de,en-US,en",
                "--timezone=Europe/Berlin",
                "--disable-spoofing=font,gpu",
            ]
        );
    }

    #[test]
    fn unresolved_auto_values_and_missing_noise_keep_engine_defaults() {
        let c = cfg(json!({
            "navigator": { "platform": "MacIntel", "language": "auto" },
            "timezone": "auto"
        }));
        let seed = profile_seed("profile-a");
        assert_eq!(
            fingerprint_args(&c, "profile-a"),
            vec![format!("--fingerprint={seed}"), "--fingerprint-platform=macos".to_string()]
        );
    }

    #[test]
    fn seed_is_stable_and_differs_between_profiles() {
        assert_eq!(profile_seed("abc"), profile_seed("abc"));
        assert_ne!(profile_seed("abc"), profile_seed("abd"));
        // FNV-1a reference value for "a".
        assert_eq!(profile_seed("a"), 0xe40c_292c);
    }
}
