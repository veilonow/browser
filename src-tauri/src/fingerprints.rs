// Fingerprint library: built-in device presets plus any JSON the user imports into
// `$CONFIG/veilo-browser/fingerprints/<id>.json`. The engine derives the detailed
// fingerprint (GPU, canvas, fonts, UA) from the profile seed and these coarse fields.

use crate::store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;

/// One row in the library UI; also what the profile editor uses to
/// populate the GPU select.  `payload` is the verbatim FingerprintConfig
/// (without the `_meta` envelope launcher profiles use).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub id: String,
    pub label: String,
    pub platform: String,
    pub chrome: String,
    pub gpu: String,
    pub tag_color: String,
    /// True for the bundled starter set — UI marks them so the user
    /// knows they can re-seed by deleting/reimporting.
    #[serde(default)]
    pub builtin: bool,
    /// ISO date (YYYY-MM-DD) a generated/premium preset went on sale; "" for
    /// built-ins and user imports. Shown in the UI as "on sale since".
    #[serde(default)]
    pub listed_at: String,
    /// Full FingerprintConfig JSON.  Stored inline so the frontend can
    /// preview it and the profile editor can read derived fields
    /// (screen, platform, webgl) without a second round-trip.
    pub payload: Value,
}

fn safe_id(id: &str) -> Result<String> {
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        anyhow::bail!("invalid fingerprint id");
    }
    Ok(id.to_string())
}

fn path_for(id: &str) -> Result<PathBuf> {
    let id = safe_id(id)?;
    Ok(store::fingerprints_dir()?.join(format!("{id}.json")))
}

/// Mac models: (id matching lib.rs mac_hw_configs, display name, Apple chip).
const MAC_MODELS: &[(&str, &str, &str)] = &[
    ("mac-m1-air13", "MacBook Air 13 (M1)", "Apple M1"),
    ("mac-m1-mbp13", "MacBook Pro 13 (M1)", "Apple M1"),
    ("mac-m1-imac24", "iMac 24 (M1)", "Apple M1"),
    (
        "mac-m1-pro-mbp14",
        "MacBook Pro 14 (M1 Pro)",
        "Apple M1 Pro",
    ),
    ("mac-m2-air13", "MacBook Air 13 (M2)", "Apple M2"),
    ("mac-m2-air15", "MacBook Air 15 (M2)", "Apple M2"),
    (
        "mac-m2-pro-mbp14",
        "MacBook Pro 14 (M2 Pro)",
        "Apple M2 Pro",
    ),
    (
        "mac-m2-pro-mbp16",
        "MacBook Pro 16 (M2 Pro)",
        "Apple M2 Pro",
    ),
    ("mac-m3-air13", "MacBook Air 13 (M3)", "Apple M3"),
    ("mac-m3-air15", "MacBook Air 15 (M3)", "Apple M3"),
    ("mac-m3-imac24", "iMac 24 (M3)", "Apple M3"),
    (
        "mac-m3-pro-mbp14",
        "MacBook Pro 14 (M3 Pro)",
        "Apple M3 Pro",
    ),
    (
        "mac-m3-max-mbp16",
        "MacBook Pro 16 (M3 Max)",
        "Apple M3 Max",
    ),
    ("mac-m4-air13", "MacBook Air 13 (M4)", "Apple M4"),
    ("mac-m4-mbp14", "MacBook Pro 14 (M4)", "Apple M4"),
    ("mac-m4-imac24", "iMac 24 (M4)", "Apple M4"),
    (
        "mac-m4-pro-mbp14",
        "MacBook Pro 14 (M4 Pro)",
        "Apple M4 Pro",
    ),
    (
        "mac-m4-pro-mbp16",
        "MacBook Pro 16 (M4 Pro)",
        "Apple M4 Pro",
    ),
];

const BRANDS: &[&str] = &["Chrome", "Edge", "Opera", "Vivaldi"];

/// The free library. Ids of the original four presets are kept so old profiles resolve.
/// `pin` fixes what enrich_new_config would otherwise randomize; `gpu` is the card the
/// profile reports on Windows/macOS hosts (gpu_override.rs).
fn builtin_entries() -> Vec<LibraryEntry> {
    let mut out = Vec::new();
    let mut push = |id: String,
                    label: String,
                    platform: &str,
                    brand: &str,
                    gpu: String,
                    extra: Value| {
        let mut payload = serde_json::json!({
            "name": label,
            "navigator": { "platform": platform, "hardware_concurrency": 8, "device_memory": 8 },
            "client_hints": { "brand": brand },
        });
        if let (Some(p), Some(e)) = (payload.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                p.insert(k.clone(), v.clone());
            }
        }
        out.push(LibraryEntry {
            id,
            label,
            platform: platform.to_string(),
            chrome: brand.to_string(),
            gpu,
            tag_color: tag_color_for(platform),
            builtin: true,
            listed_at: String::new(),
            payload,
        });
    };
    for brand in BRANDS {
        let b = brand.to_lowercase();
        let id11 = if matches!(*brand, "Chrome" | "Edge") {
            format!("win-{b}")
        } else {
            format!("win11-{b}")
        };
        push(
            id11,
            format!("Windows 11 · {brand}"),
            "Windows",
            brand,
            "Picked per profile".into(),
            serde_json::json!({ "pin": { "os": "win11" } }),
        );
        push(
            format!("win10-{b}"),
            format!("Windows 10 · {brand}"),
            "Windows",
            brand,
            "Picked per profile".into(),
            serde_json::json!({ "pin": { "platform_version": "10.0.0" } }),
        );
    }
    for (id, name, chip) in MAC_MODELS {
        let renderer = format!("ANGLE (Apple, ANGLE Metal Renderer: {chip}, Unspecified Version)");
        let extra = serde_json::json!({
            "pin": { "model": id },
            "gpu": { "vendor": "Google Inc. (Apple)", "renderer": renderer },
        });
        // The original macOS preset id stays on its model.
        let first = if *id == "mac-m3-pro-mbp14" {
            id.to_string()
        } else {
            format!("{id}-chrome")
        };
        push(
            first,
            format!("{name} · Chrome"),
            "macOS",
            "Chrome",
            chip.to_string(),
            extra.clone(),
        );
        if id.contains("air") || id.contains("pro-mbp14") {
            push(
                format!("{id}-edge"),
                format!("{name} · Edge"),
                "macOS",
                "Edge",
                chip.to_string(),
                extra,
            );
        }
    }
    for brand in ["Chrome", "Opera", "Vivaldi"] {
        push(
            format!("linux-{}", brand.to_lowercase()),
            format!("Linux · {brand}"),
            "Linux",
            brand,
            "Picked per profile".into(),
            serde_json::json!({}),
        );
    }
    for d in crate::mobile::DEVICES {
        out.push(LibraryEntry {
            id: format!("mobile-{}", d.id),
            label: format!(
                "{} · {}",
                d.label,
                if d.os == "iOS" { "Safari" } else { "Chrome" }
            ),
            platform: d.os.to_string(),
            chrome: if d.os == "iOS" {
                "Safari".into()
            } else {
                "Chrome".into()
            },
            gpu: d.gpu_renderer.to_string(),
            tag_color: tag_color_for(d.os),
            builtin: true,
            listed_at: String::new(),
            payload: d.preset_payload(),
        });
    }
    out
}

/// Read-only built-in ids (delete refuses these unless a user file shadows one).
fn is_builtin(id: &str) -> bool {
    builtin_entries().iter().any(|e| e.id == id)
}

fn tag_color_for(platform: &str) -> String {
    match platform {
        "macOS" => "#6b5bff".into(),
        "Windows" => "#5dade2".into(),
        "Linux" => "#4ade80".into(),
        "iOS" => "#f472b6".into(),
        "Android" => "#34d399".into(),
        _ => "#a78bfa".into(),
    }
}

pub fn list_all() -> Result<Vec<LibraryEntry>> {
    // Pure filesystem read.  Everything in
    //   $CONFIG/veilo-launcher/fingerprints/*.json
    // becomes a library entry, no matter how it got there — UI
    // imports, drag-and-drop, or the user dumping files in by hand.
    // No bundled set, no compile-time tables, no "builtin" concept.
    let dir = store::fingerprints_dir()?;
    let mut out = builtin_entries();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let body = fs::read_to_string(entry.path())?;
        if let Ok(e) = serde_json::from_str::<LibraryEntry>(&body) {
            out.push(e);
        } else if let Ok(payload) = serde_json::from_str::<Value>(&body) {
            // Bare FingerprintConfig (no LibraryEntry wrapper) — wrap on
            // the fly so user-imported files that came straight from
            // older exports still show up.
            let id = entry
                .path()
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("imported")
                .to_string();
            out.push(wrap_payload(&id, &payload));
        }
    }
    // A user file with a built-in id replaces the preset.
    let mut seen = std::collections::HashSet::new();
    out.reverse();
    out.retain(|e| seen.insert(e.id.clone()));
    out.sort_by(|a, b| a.label.cmp(&b.label));
    Ok(out)
}

/// Pull a label / platform / chrome / GPU description out of a raw
/// FingerprintConfig.  Used both at import time and when listing
/// bare-JSON files in the library dir.
fn wrap_payload(id: &str, p: &Value) -> LibraryEntry {
    let label = p
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(id)
        .to_string();
    let platform = p
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let chrome = p
        .get("client_hints")
        .and_then(|c| c.get("brand_version"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let gpu = p
        .get("webgl")
        .and_then(|w| w.get("renderer"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    LibraryEntry {
        id: id.to_string(),
        label,
        platform: platform.clone(),
        chrome,
        gpu,
        tag_color: tag_color_for(&platform),
        builtin: false,
        listed_at: String::new(),
        payload: p.clone(),
    }
}

/// Writes a ready-made entry (premium fingerprints from veilonow.io) under its own id.
pub fn save_entry(e: &LibraryEntry) -> Result<bool> {
    let path = path_for(&e.id)?;
    let existed = path.exists();
    fs::write(&path, serde_json::to_vec_pretty(e)?)?;
    Ok(!existed)
}

pub fn get(id: &str) -> Result<Option<LibraryEntry>> {
    Ok(list_all()?.into_iter().find(|e| e.id == id))
}

/// Import a raw FingerprintConfig JSON.  Accepts the user's text and
/// returns the saved entry.  If `id` is empty a slug is derived from
/// `payload.name` (or a UUID if no name).
pub fn import(json_text: &str, id_hint: Option<String>) -> Result<LibraryEntry> {
    let payload: Value =
        serde_json::from_str(json_text).context("not a valid JSON FingerprintConfig")?;
    let raw_id = id_hint.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
        payload
            .get("name")
            .and_then(|v| v.as_str())
            .map(slugify)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    });
    let id = ensure_unique_id(&raw_id)?;
    let entry = wrap_payload(&id, &payload);
    let path = path_for(&id)?;
    fs::write(path, serde_json::to_string_pretty(&entry)?)?;
    Ok(entry)
}

fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if c == ' ' || c == '_' || c == '-' || c == '.' {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        uuid::Uuid::new_v4().to_string()
    } else {
        trimmed
    }
}

fn ensure_unique_id(base: &str) -> Result<String> {
    let dir = store::fingerprints_dir()?;
    if !dir.join(format!("{base}.json")).exists() {
        return Ok(base.into());
    }
    for n in 2..1000 {
        let cand = format!("{base}-{n}");
        if !dir.join(format!("{cand}.json")).exists() {
            return Ok(cand);
        }
    }
    Ok(format!("{base}-{}", uuid::Uuid::new_v4()))
}

pub fn delete(id: &str) -> Result<()> {
    if is_builtin(id) && !path_for(id)?.exists() {
        anyhow::bail!("built-in presets cannot be deleted");
    }
    let path = path_for(id)?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_keeps_old_ids_and_has_unique_ids() {
        let all = builtin_entries();
        let ids: std::collections::HashSet<_> = all.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids.len(), all.len(), "duplicate preset id");
        for old in ["win-chrome", "win-edge", "mac-m3-pro-mbp14", "linux-chrome"] {
            assert!(
                ids.contains(old),
                "{old} must keep resolving for existing profiles"
            );
        }
        assert!(all.len() >= 30, "only {} presets", all.len());
    }
}
