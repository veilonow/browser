//! Format-proof machine identity for trial-abuse prevention.
//!
//! The account's `device_id` (license.rs) is a random UUID on disk, so a reinstall
//! wipes it. This module instead reads hardware identifiers that survive an OS
//! reformat — the SMBIOS/motherboard UUID, the baseboard and physical-disk serials,
//! and the CPU id — salts and hashes each one on its own, and returns the set.
//!
//! The shop stores that set per trial and blocks a new trial when **two or more**
//! of the hashes match a machine that already used one. Matching on two signals,
//! not one, keeps a single swapped drive (or a board that ships a junk serial) from
//! either falsely clearing or falsely blocking a real customer.
//!
//! This stops casual trial-farming. It does not defeat a determined user who runs a
//! VM or spoofs SMBIOS — nothing short of a payment method does.

use serde::Serialize;
use sha2::{Digest, Sha256};

/// Bumped if the hashing scheme ever changes, so old and new hashes never collide.
const SCHEME: &str = "veilo-mid-1";

/// What gets sent to the shop alongside the account credentials.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct MachineId {
    /// Per-signal salted hashes, sorted and de-duplicated. Junk signals are dropped,
    /// so a machine that yields nothing usable sends an empty set (the shop then
    /// falls back to email-only gating for it).
    pub signals: Vec<String>,
    /// One hash over the whole sorted set: a fast exact-match key and a log handle.
    pub composite: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Trim, upper-case and collapse inner whitespace so trivial formatting
/// differences (" 00-ABC " vs "00-abc") hash to the same value.
fn norm(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

/// Values firmware vendors ship as placeholders — shared across many machines, so
/// never a basis for identity. Compared after `norm`.
fn is_junk(value: &str) -> bool {
    let v = norm(value);
    if v.len() < 4 {
        return true;
    }
    // All one character (0000…, FFFF…, ----…) carries no identity.
    if v.chars().all(|c| c == v.chars().next().unwrap()) {
        return true;
    }
    const PLACEHOLDERS: &[&str] = &[
        "03000200-0400-0500-0006-000700080009", // the ubiquitous default SMBIOS UUID
        "00000000-0000-0000-0000-000000000000",
        "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF",
        "TO BE FILLED BY O.E.M.",
        "DEFAULT STRING",
        "SYSTEM SERIAL NUMBER",
        "BASE BOARD SERIAL NUMBER",
        "NONE",
        "NA",
        "N/A",
        "NOT APPLICABLE",
        "NOT SPECIFIED",
        "UNKNOWN",
        "0",
        "SERIAL",
    ];
    PLACEHOLDERS.contains(&v.as_str())
}

/// sha256("veilo-mid-1|<label>|<NORM VALUE>"), hex. The label is baked in so the
/// disk serial and a motherboard serial that happen to share a value never collide.
fn hash_signal(label: &str, value: &str) -> String {
    let mut h = Sha256::new();
    h.update(SCHEME.as_bytes());
    h.update(b"|");
    h.update(label.as_bytes());
    h.update(b"|");
    h.update(norm(value).as_bytes());
    hex(&h.finalize())
}

/// Build a `MachineId` from raw `(label, value)` readings, dropping junk and dups.
fn build(raw: &[(&str, String)]) -> MachineId {
    let mut signals: Vec<String> = raw
        .iter()
        .filter(|(_, v)| !is_junk(v))
        .map(|(label, v)| hash_signal(label, v))
        .collect();
    signals.sort();
    signals.dedup();

    let mut h = Sha256::new();
    h.update(SCHEME.as_bytes());
    for s in &signals {
        h.update(b"|");
        h.update(s.as_bytes());
    }
    let composite = hex(&h.finalize());

    MachineId { signals, composite }
}

/// Collect this computer's hardware identity. Never fails: an unreadable signal is
/// simply absent, and a machine that yields none returns an empty set.
pub fn collect() -> MachineId {
    build(&read_platform())
}

#[cfg(windows)]
fn read_platform() -> Vec<(&'static str, String)> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // One PowerShell pass; each line is "label=value", missing values left blank.
    let script = r#"
$ErrorActionPreference='SilentlyContinue'
$u=(Get-CimInstance Win32_ComputerSystemProduct).UUID
$b=(Get-CimInstance Win32_BaseBoard).SerialNumber
$d=(Get-CimInstance Win32_DiskDrive | Sort-Object DeviceID | Select-Object -First 1).SerialNumber
$c=(Get-CimInstance Win32_Processor | Select-Object -First 1).ProcessorId
"smbios_uuid=$u"; "board_serial=$b"; "disk_serial=$d"; "cpu_id=$c"
"#;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => parse_kv(&String::from_utf8_lossy(&o.stdout)),
        Err(_) => Vec::new(),
    }
}

#[cfg(target_os = "macos")]
fn read_platform() -> Vec<(&'static str, String)> {
    let mut raw = Vec::new();
    // IOPlatformUUID and the board serial both survive a reinstall.
    if let Ok(o) = std::process::Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
    {
        let text = String::from_utf8_lossy(&o.stdout);
        if let Some(v) = ioreg_value(&text, "IOPlatformUUID") {
            raw.push(("smbios_uuid", v));
        }
        if let Some(v) = ioreg_value(&text, "IOPlatformSerialNumber") {
            raw.push(("board_serial", v));
        }
    }
    raw
}

#[cfg(all(unix, not(target_os = "macos")))]
fn read_platform() -> Vec<(&'static str, String)> {
    // DMI exposes the firmware values as files. product_uuid is root-only on many
    // kernels; when unreadable it is simply skipped.
    let dmi = |name: &str| std::fs::read_to_string(format!("/sys/class/dmi/id/{name}")).ok();
    let mut raw = Vec::new();
    if let Some(v) = dmi("product_uuid") {
        raw.push(("smbios_uuid", v.trim().to_string()));
    }
    if let Some(v) = dmi("board_serial") {
        raw.push(("board_serial", v.trim().to_string()));
    }
    if let Some(v) = dmi("product_serial") {
        raw.push(("product_serial", v.trim().to_string()));
    }
    // First physical disk's serial, if the kernel exposes it.
    if let Ok(entries) = std::fs::read_dir("/sys/block") {
        let mut disks: Vec<String> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("sd") || n.starts_with("nvme") || n.starts_with("vd"))
            .collect();
        disks.sort();
        if let Some(first) = disks.first() {
            if let Some(v) = std::fs::read_to_string(format!("/sys/block/{first}/device/serial")).ok()
            {
                raw.push(("disk_serial", v.trim().to_string()));
            }
        }
    }
    raw
}

/// Parse "label=value" lines into the known signal labels.
#[cfg(any(windows, test))]
fn parse_kv(text: &str) -> Vec<(&'static str, String)> {
    const LABELS: &[&str] = &["smbios_uuid", "board_serial", "disk_serial", "cpu_id"];
    let mut raw = Vec::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if let Some(&label) = LABELS.iter().find(|&&l| l == k) {
                raw.push((label, v.trim().to_string()));
            }
        }
    }
    raw
}

/// Pull `"<key>" = "<value>"` out of ioreg's output.
#[cfg(any(target_os = "macos", test))]
fn ioreg_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let line = text.lines().find(|l| l.contains(&needle))?;
    let after = line.split_once('=')?.1.trim();
    Some(after.trim_matches('"').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junk_is_rejected() {
        for j in [
            "",
            "   ",
            "0000",
            "FFFFFFFF",
            "--------",
            "To be filled by O.E.M.",
            "default string",
            "None",
            "System Serial Number",
            "03000200-0400-0500-0006-000700080009",
            "00000000-0000-0000-0000-000000000000",
        ] {
            assert!(is_junk(j), "{j:?} should be junk");
        }
    }

    #[test]
    fn real_values_are_kept() {
        for v in [
            "4C4C4544-0037-5110-8048-C3C04F503933",
            "WD-WX11A80B1234",
            "BTHC1234567",
            "PF2ABCDE",
        ] {
            assert!(!is_junk(v), "{v:?} should be kept");
        }
    }

    #[test]
    fn formatting_differences_hash_the_same() {
        assert_eq!(
            hash_signal("disk_serial", " wx11-abc "),
            hash_signal("disk_serial", "WX11-ABC")
        );
    }

    #[test]
    fn same_value_different_label_differs() {
        assert_ne!(
            hash_signal("disk_serial", "ABC123"),
            hash_signal("board_serial", "ABC123")
        );
    }

    #[test]
    fn build_drops_junk_sorts_and_dedups() {
        let raw = vec![
            ("smbios_uuid", "4C4C4544-0037-5110-8048-C3C04F503933".into()),
            ("board_serial", "L1HF9CM00Z9".into()),
            ("disk_serial", "0000".into()),       // junk, dropped
            ("cpu_id", "BFEBFBFF000906EA".into()),
        ];
        let m = build(&raw);
        assert_eq!(m.signals.len(), 3);
        let mut sorted = m.signals.clone();
        sorted.sort();
        assert_eq!(m.signals, sorted);
        assert!(!m.composite.is_empty());
    }

    #[test]
    fn two_shared_signals_intersect() {
        // Same board + cpu, different disk/uuid: the shop would count 2 matches.
        let a = build(&[
            ("smbios_uuid", "AAAA1111-0000-0000-0000-000000000001".into()),
            ("board_serial", "SHARED-BOARD".into()),
            ("cpu_id", "SHARED-CPU".into()),
        ]);
        let b = build(&[
            ("smbios_uuid", "BBBB2222-0000-0000-0000-000000000002".into()),
            ("board_serial", "SHARED-BOARD".into()),
            ("cpu_id", "SHARED-CPU".into()),
        ]);
        let shared = a.signals.iter().filter(|s| b.signals.contains(s)).count();
        assert_eq!(shared, 2);
        assert_ne!(a.composite, b.composite);
    }

    #[test]
    fn parse_kv_keeps_known_labels() {
        let raw = parse_kv("smbios_uuid=ABC\nboard_serial=DEF\nnonsense=x\ndisk_serial=\n");
        assert_eq!(raw.len(), 3); // disk_serial kept (blank -> junk later), nonsense dropped
    }

    #[test]
    fn ioreg_value_extracts() {
        let text = r#"  "IOPlatformUUID" = "ABCD-1234"  "#;
        assert_eq!(ioreg_value(text, "IOPlatformUUID"), Some("ABCD-1234".into()));
    }
}
