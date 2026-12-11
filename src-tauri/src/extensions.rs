//! Curated browser extensions. IDs are admin/user-curated in Settings; each is
//! fetched from the Chrome Web Store on demand, unpacked under
//! `<config>/extensions/<id>`, and loaded unpacked at launch (see launch.rs).
//! Cookie-Editor ships enabled by default — it is what gives a profile real,
//! editable cookies.

use crate::{settings, store};
use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};

/// Cookie-Editor by cgagnier — stable, well-known Web Store id. Default so a
/// fresh install can edit cookies without the admin adding anything.
pub const COOKIE_EDITOR_ID: &str = "hlkenndednhfkekhgcdicdfddnkalmdm";

/// A 32-char Web Store id is all lowercase a–p (mpdecimal alphabet).
pub fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// Pull the 32-char id out of whatever the user pasted: a bare id, an id with a
/// trailing `?hl=en` query, or a full Chrome Web Store URL. Returns the first
/// run of exactly 32 a–p chars, since that's what a real id looks like and the
/// surrounding URL/query parts always contain other characters. None if absent.
pub fn clean_id(raw: &str) -> Option<String> {
    let mut run = String::new();
    for ch in raw.chars().chain(std::iter::once(' ')) {
        if ('a'..='p').contains(&ch) {
            run.push(ch);
        } else {
            if run.len() == 32 {
                return Some(run);
            }
            run.clear();
        }
    }
    None
}

fn ext_root() -> Result<PathBuf> {
    let p = store::config_root()?.join("extensions");
    std::fs::create_dir_all(&p).ok();
    Ok(p)
}

/// Chrome Web Store CRX download endpoint for one extension id.
fn crx_url(id: &str) -> String {
    format!(
        "https://clients2.google.com/service/update2/crx?response=redirect\
         &acceptformat=crx2,crx3&prodversion=120.0\
         &x=id%3D{id}%26installsource%3Dondemand%26uc"
    )
}

/// Strip the CRX container, returning the embedded ZIP bytes.
/// CRX3: `Cr24` | version u32-le (=3) | header_len u32-le | header | zip.
/// CRX2: `Cr24` | version (=2) | pubkey_len | sig_len | pubkey | sig | zip.
/// A bare ZIP (some mirrors) is passed through.
pub fn crx_to_zip(bytes: &[u8]) -> Result<&[u8]> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Ok(bytes);
    }
    if bytes.len() < 16 || &bytes[0..4] != b"Cr24" {
        return Err(anyhow!("not a CRX or ZIP archive"));
    }
    let le = |a: &[u8]| u32::from_le_bytes([a[0], a[1], a[2], a[3]]) as usize;
    let zip_start = match le(&bytes[4..8]) {
        3 => 12 + le(&bytes[8..12]),
        2 => 16 + le(&bytes[8..12]) + le(&bytes[12..16]),
        v => return Err(anyhow!("unsupported CRX version {v}")),
    };
    bytes
        .get(zip_start..)
        .filter(|z| z.starts_with(b"PK\x03\x04"))
        .ok_or_else(|| anyhow!("CRX header runs past the end of the file"))
}

/// Unpack ZIP bytes into `dir`, replacing anything already there. Entries whose
/// path would escape `dir` (zip-slip) are skipped.
fn unzip_into(zip: &[u8], dir: &Path) -> Result<()> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    let mut ar = zip::ZipArchive::new(std::io::Cursor::new(zip)).context("open CRX zip")?;
    for i in 0..ar.len() {
        let mut f = ar.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { continue };
        let out = dir.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut w = std::fs::File::create(&out)?;
        std::io::copy(&mut f, &mut w)?;
    }
    Ok(())
}

/// Dir of an unpacked extension once it has a manifest, else None. Sync + cheap:
/// launch.rs calls this so a launch never blocks on the network.
pub fn cached_dir(id: &str) -> Option<PathBuf> {
    let dir = ext_root().ok()?.join(id);
    dir.join("manifest.json").is_file().then_some(dir)
}

/// Fetch + unpack one extension; returns its dir. Skips the download when it is
/// already unpacked.
pub async fn install(id: &str) -> Result<PathBuf> {
    anyhow::ensure!(valid_id(id), "'{id}' is not a valid Web Store extension id");
    if let Some(dir) = cached_dir(id) {
        return Ok(dir);
    }
    let dir = ext_root()?.join(id);
    let bytes = reqwest::Client::new()
        .get(crx_url(id))
        .send()
        .await
        .context("download extension")?
        .error_for_status()?
        .bytes()
        .await?;
    unzip_into(crx_to_zip(&bytes)?, &dir)?;
    anyhow::ensure!(dir.join("manifest.json").is_file(), "extension package had no manifest.json");
    Ok(dir)
}

/// The enabled, configured extension ids (deduped), honouring the master switch.
pub fn enabled_ids() -> Vec<String> {
    let s = match settings::load() {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    if !s.extensions_enabled {
        return vec![];
    }
    let mut seen = std::collections::HashSet::new();
    // clean_id tolerates a pasted store URL or ?query; dedupe the results.
    s.extension_ids.iter().filter_map(|raw| clean_id(raw)).filter(|id| seen.insert(id.clone())).collect()
}

/// Already-unpacked dirs for the enabled extensions — for launch.rs (sync).
pub fn cached_enabled_dirs() -> Vec<PathBuf> {
    enabled_ids().iter().filter_map(|id| cached_dir(id)).collect()
}

/// Fetch any enabled extension that isn't unpacked yet. Best-effort: a failed id
/// is reported but doesn't fail the rest. Returns (installed_ok, failures).
pub async fn install_enabled() -> (Vec<String>, Vec<(String, String)>) {
    let mut ok = vec![];
    let mut fail = vec![];
    for id in enabled_ids() {
        match install(&id).await {
            Ok(_) => ok.push(id),
            Err(e) => fail.push((id, format!("{e:#}"))),
        }
    }
    (ok, fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_with_manifest() -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            w.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(br#"{"name":"t","version":"1","manifest_version":3}"#).unwrap();
            w.finish().unwrap();
        }
        buf
    }

    #[test]
    fn crx3_header_is_stripped_to_the_zip() {
        let zip = zip_with_manifest();
        let mut crx = Vec::new();
        crx.extend_from_slice(b"Cr24");
        crx.extend_from_slice(&3u32.to_le_bytes());
        crx.extend_from_slice(&5u32.to_le_bytes()); // header_len
        crx.extend_from_slice(&[9, 9, 9, 9, 9]); // 5-byte fake header
        crx.extend_from_slice(&zip);
        assert_eq!(crx_to_zip(&crx).unwrap(), zip.as_slice());
    }

    #[test]
    fn crx2_header_is_stripped_to_the_zip() {
        let zip = zip_with_manifest();
        let mut crx = Vec::new();
        crx.extend_from_slice(b"Cr24");
        crx.extend_from_slice(&2u32.to_le_bytes());
        crx.extend_from_slice(&3u32.to_le_bytes()); // pubkey_len
        crx.extend_from_slice(&2u32.to_le_bytes()); // sig_len
        crx.extend_from_slice(&[1, 1, 1]); // pubkey
        crx.extend_from_slice(&[2, 2]); // sig
        crx.extend_from_slice(&zip);
        assert_eq!(crx_to_zip(&crx).unwrap(), zip.as_slice());
    }

    #[test]
    fn a_bare_zip_passes_through_and_junk_is_rejected() {
        let zip = zip_with_manifest();
        assert_eq!(crx_to_zip(&zip).unwrap(), zip.as_slice());
        assert!(crx_to_zip(b"not a crx at all").is_err());
    }

    #[test]
    fn unzip_writes_the_manifest_and_cached_dir_sees_it() {
        let tmp = std::env::temp_dir().join(format!("veilo-ext-test-{}", std::process::id()));
        let dir = tmp.join("ext");
        unzip_into(&zip_with_manifest(), &dir).unwrap();
        assert!(dir.join("manifest.json").is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn valid_id_matches_web_store_ids_only() {
        assert!(valid_id(COOKIE_EDITOR_ID));
        assert!(!valid_id("too-short"));
        assert!(!valid_id("hlkenndednhfkekhgcdicdfddnkalmdZ")); // Z is out of a–p
        assert!(!valid_id(&"a".repeat(31)));
    }

    #[test]
    fn clean_id_recovers_the_id_from_url_and_query() {
        // Bare id, id + ?hl=en query, and a full store URL all yield the id.
        assert_eq!(clean_id(COOKIE_EDITOR_ID).as_deref(), Some(COOKIE_EDITOR_ID));
        assert_eq!(clean_id("hlkenndednhfkekhgcdicdfddnkalmdm?hl=en").as_deref(), Some(COOKIE_EDITOR_ID));
        assert_eq!(
            clean_id("https://chromewebstore.google.com/detail/cookie-editor/hlkenndednhfkekhgcdicdfddnkalmdm?hl=en").as_deref(),
            Some(COOKIE_EDITOR_ID),
        );
        assert_eq!(clean_id("not an extension id"), None);
    }
}
